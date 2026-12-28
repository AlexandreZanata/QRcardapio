// Offline-capable counter sales submission, ordered retry queue, and resolution screen.
import { validateSaleForm } from "./pos-offline-validate.js";
import { captureProvisional, renderProvisional } from "./pos-provisional.js";
import {
  fieldValue,
  loadQueue,
  makeKey,
  nextSeq,
  removeSale,
  sanitizeFields,
  saveSale,
} from "./pos-queue.js";
import { updatePosTokens } from "./pos-operator.js";

const RELOAD_KEY_PREFIX = "qrc:pos:reload:";
const BACKOFF_STEPS_MS = [5000, 10000, 20000, 40000, 60000];
const REQUEST_TIMEOUT_MS = 12000;

function extractAllowedFields(form) {
  const pairs = [];
  for (const el of Array.from(form.elements || [])) {
    if (!el.name || el.disabled) continue;
    if ((el.type === "checkbox" || el.type === "radio") && !el.checked) continue;
    pairs.push([el.name, el.value]);
  }
  return sanitizeFields(pairs);
}

function makeAbortFetch(fetchFn, url, init) {
  if (typeof AbortController === "undefined") return fetchFn(url, init);
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), REQUEST_TIMEOUT_MS);
  return fetchFn(url, { ...init, signal: ctrl.signal }).finally(() => clearTimeout(timer));
}

function replaceArgs(text, args) {
  if (!args) return text;
  return text.replace(/\{([a-zA-Z0-9_]+)\}/g, (_, k) =>
    Object.prototype.hasOwnProperty.call(args, k) ? String(args[k]) : `{${k}}`,
  );
}

export function initOfflinePos(options = {}) {
  const queueWrap = document.querySelector("[data-pos-queue-wrap]");
  const metaEl = document.getElementById("pos-terminal-data");
  if (!queueWrap && !metaEl) return null;

  const meta = options.meta || (metaEl ? JSON.parse(metaEl.textContent || "{}") : {});
  const estId = meta.establishment_id || "";
  if (!estId) return null;

  const form = document.querySelector("[data-pos-sale-form]");
  const storage = options.storage !== undefined ? options.storage : safeLocalStorage();
  const sessionStore = options.sessionStorage !== undefined ? options.sessionStorage : safeSessionStorage();
  const fetchFn = options.fetch || ((...args) => fetch(...args));
  const navigate = options.navigate || ((url) => { window.location.href = url; });
  const t = options.t || ((key, args) => {
    const raw = window.QRI18n?.t?.(key) || "";
    return raw ? replaceArgs(raw, args) : "";
  });
  const fmt = options.fmt || ((centavos) =>
    window.QRI18n?.formatPriceCentavos?.(centavos, window.QRI18n.getActiveLocale()) || String(centavos));

  let isOnline = options.initialOnline !== undefined ? options.initialOnline : navigator.onLine !== false;
  let token = meta.token || "";
  let operatorId = meta.operator_id || "";
  let operatorCode = meta.operator_code || "";
  let openSessions = Array.isArray(meta.open_sessions) ? meta.open_sessions : [];
  let backoffIdx = 0;
  let retryTimer = null;
  let flushing = false;
  let sessionEnded = false;
  let unitChanged = false;
  const inFlightKeys = new Set();
  const sentReceipts = [];
  let activeDiscardItem = null;

  const banner = queueWrap?.querySelector("[data-pos-offline-banner]");
  const bannerText = queueWrap?.querySelector("[data-pos-offline-text]");
  const retryBtn = queueWrap?.querySelector("[data-pos-flush-now]");
  const sessionEndedBox = queueWrap?.querySelector("[data-pos-session-ended]");
  const unitChangedBox = queueWrap?.querySelector("[data-pos-unit-changed]");
  const unknownBox = queueWrap?.querySelector("[data-pos-unknown-banner]");
  const unknownText = queueWrap?.querySelector("[data-pos-unknown-text]");
  const otherBanner = queueWrap?.querySelector("[data-pos-other-ops-banner]");
  const otherText = queueWrap?.querySelector("[data-pos-other-ops-text]");
  const otherCard = queueWrap?.querySelector("[data-pos-other-ops-card]");
  const otherList = queueWrap?.querySelector("[data-pos-other-ops-list]");
  const sentBanner = queueWrap?.querySelector("[data-pos-sent-banner]");
  const sentHeading = queueWrap?.querySelector("[data-pos-sent-heading]");
  const sentList = queueWrap?.querySelector("[data-pos-sent-list]");
  const blockedNotice = queueWrap?.querySelector("[data-pos-blocked-notice]");
  const attentionCard = queueWrap?.querySelector("[data-pos-attention-card]");
  const attentionList = queueWrap?.querySelector("[data-pos-attention-list]");
  const saleErr = form?.querySelector("[data-pos-sale-error]");
  const mismatchBox = form?.querySelector("[data-pos-mismatch-box]");
  const mismatchLink = form?.querySelector("[data-pos-mismatch-receipt]");
  const newSaleBtn = form?.querySelector("[data-pos-new-sale]");
  const provisionalBox = document.querySelector("[data-pos-provisional-box]");
  const discardDialog = document.getElementById("pos-discard-dialog");
  const discardForm = discardDialog?.querySelector("[data-pos-discard-form]");
  const discardErr = discardDialog?.querySelector("[data-pos-discard-error]");

  const showSaleError = (key, extraReceiptId = null, rawMessage = null) => {
    if (!saleErr) return;
    if (key) {
      saleErr.dataset.i18n = key;
      saleErr.textContent = rawMessage || t(key) || key;
      saleErr.hidden = false;
    } else if (rawMessage) {
      delete saleErr.dataset.i18n;
      saleErr.textContent = rawMessage;
      saleErr.hidden = false;
    } else {
      saleErr.textContent = "";
      saleErr.hidden = true;
    }
    if (mismatchBox && mismatchLink) {
      if (extraReceiptId) {
        mismatchLink.href = `/dashboard/pos/receipts/${encodeURIComponent(extraReceiptId)}`;
        mismatchBox.hidden = false;
      } else {
        mismatchBox.hidden = true;
      }
    }
  };

  const resetSaleFormKeepingDrawer = () => {
    if (!form) return;
    const sessionSel = form.querySelector("select[name='cash_session_id']");
    const keptSession = sessionSel?.value || "";
    const linesWrap = form.querySelector("[data-pos-lines]");
    if (linesWrap) {
      const rows = Array.from(linesWrap.querySelectorAll("[data-pos-line]"));
      for (let i = 2; i < rows.length; i += 1) rows[i].remove();
    }
    form.reset?.();
    if (sessionSel && keptSession) sessionSel.value = keptSession;
    const keyInput = form.querySelector("input[name='idempotency_key']");
    if (keyInput) keyInput.value = makeKey();
    for (const row of form.querySelectorAll("[data-pos-line]")) {
      delete row.dataset.posLastProduct;
    }
    form.dispatchEvent(new Event("input", { bubbles: true }));
    showSaleError("");
  };

  const setOnlineState = (online) => {
    isOnline = online;
    window.dispatchEvent(new CustomEvent("pos:network-state", { detail: { online } }));
    for (const el of document.querySelectorAll("[data-pos-online-only]")) {
      el.disabled = !online;
    }
    if (blockedNotice) blockedNotice.hidden = online;
  };

  const scheduleRetry = () => {
    if (retryTimer) clearTimeout(retryTimer);
    const delay = BACKOFF_STEPS_MS[Math.min(backoffIdx, BACKOFF_STEPS_MS.length - 1)];
    backoffIdx = Math.min(backoffIdx + 1, BACKOFF_STEPS_MS.length - 1);
    retryTimer = setTimeout(() => {
      flushQueue();
    }, delay);
  };

  const renderSentReceipts = () => {
    if (!sentBanner || !sentHeading || !sentList) return;
    if (sentReceipts.length === 0) {
      sentBanner.hidden = true;
      return;
    }
    const key = sentReceipts.length === 1 ? "pos.offline.sent_one" : "pos.offline.sent_many";
    sentHeading.dataset.i18n = key;
    sentHeading.dataset.i18nArgs = JSON.stringify({ count: sentReceipts.length });
    sentHeading.textContent = t(key, { count: sentReceipts.length }) ||
      `${sentReceipts.length} venda(s) enviada(s)`;
    sentList.replaceChildren();
    for (const r of sentReceipts) {
      const a = document.createElement("a");
      a.className = "btn btn-secondary btn-sm pos-touch";
      a.href = `/dashboard/pos/receipts/${encodeURIComponent(r.receipt_id)}`;
      a.textContent = `#${r.receipt_number} · ${fmt(r.total_centavos)}`;
      sentList.append(a);
    }
    sentBanner.hidden = false;
  };

  const operatorLabel = (opId) => meta.operator_codes?.[opId] || opId;

  const openDiscardDialog = (item) => {
    activeDiscardItem = item;
    if (discardErr) discardErr.hidden = true;
    discardForm?.reset?.();
    if (discardDialog) {
      if (typeof discardDialog.showModal === "function" && !discardDialog.open) {
        discardDialog.showModal();
      } else {
        discardDialog.setAttribute("open", "");
      }
    }
  };

  const reloadIntoForm = (item) => {
    if (sessionStore) {
      try {
        sessionStore.setItem(RELOAD_KEY_PREFIX + estId, item.storageKey);
      } catch {
        // Fall through to navigation.
      }
    }
    navigate("/dashboard/pos");
  };

  const renderQueue = () => {
    const { entries, unknownCount } = loadQueue(storage, estId);
    const ownWaiting = entries.filter(
      (i) => i.entry.state === "waiting" && i.operatorId === operatorId,
    );
    const otherEntries = entries.filter(
      (i) => i.operatorId !== operatorId && i.entry.state !== "discarding",
    );
    const attention = entries.filter((i) => i.entry.state === "attention" && i.operatorId === operatorId);

    if (banner && bannerText) {
      const waitingTotal = entries.filter((i) => i.entry.state === "waiting").length;
      if (!isOnline || waitingTotal > 0) {
        const key = !isOnline
          ? (waitingTotal === 0
              ? "pos.offline.banner_no_sales"
              : waitingTotal === 1
                ? "pos.offline.banner_one"
                : "pos.offline.banner_many")
          : (waitingTotal === 1 ? "pos.offline.waiting_one" : "pos.offline.waiting_many");
        bannerText.dataset.i18n = key;
        bannerText.dataset.i18nArgs = JSON.stringify({ count: waitingTotal });
        bannerText.textContent = t(key, { count: waitingTotal }) ||
          `Sem internet: ${waitingTotal} venda(s) aguardando envio`;
        banner.hidden = false;
        if (retryBtn) retryBtn.hidden = waitingTotal === 0;
      } else {
        banner.hidden = true;
      }
    }

    if (unknownBox && unknownText) {
      if (unknownCount > 0) {
        const key = unknownCount === 1 ? "pos.offline.unknown_one" : "pos.offline.unknown_many";
        unknownText.dataset.i18n = key;
        unknownText.dataset.i18nArgs = JSON.stringify({ count: unknownCount });
        unknownText.textContent = t(key, { count: unknownCount }) ||
          `${unknownCount} registro(s) desconhecido(s) no navegador foram preservados.`;
        unknownBox.hidden = false;
      } else {
        unknownBox.hidden = true;
      }
    }

    if (otherBanner && otherText) {
      if (otherEntries.length > 0) {
        const names = [...new Set(otherEntries.map((i) => operatorLabel(i.operatorId)))].join(", ");
        const key = otherEntries.length === 1 ? "pos.offline.other_one" : "pos.offline.other_many";
        otherText.dataset.i18n = key;
        otherText.dataset.i18nArgs = JSON.stringify({ count: otherEntries.length, name: names });
        otherText.textContent = t(key, { count: otherEntries.length, name: names }) ||
          `${otherEntries.length} venda(s) aguardando PIN de: ${names}`;
        otherBanner.hidden = false;
      } else {
        otherBanner.hidden = true;
      }
    }

    if (otherCard && otherList) {
      if (meta.can_manage && otherEntries.length > 0) {
        otherList.replaceChildren();
        for (const item of otherEntries) {
          otherList.append(buildQueueItem(item, true));
        }
        otherCard.hidden = false;
      } else {
        otherCard.hidden = true;
      }
    }

    if (attentionCard && attentionList) {
      if (attention.length > 0) {
        attentionList.replaceChildren();
        for (const item of attention) {
          attentionList.append(buildQueueItem(item, false));
        }
        attentionCard.hidden = false;
      } else {
        attentionCard.hidden = true;
      }
    }

    if (sessionEndedBox) sessionEndedBox.hidden = !sessionEnded;
    if (unitChangedBox) unitChangedBox.hidden = !unitChanged;
    renderSentReceipts();
    return { entries, ownWaiting };
  };

  const buildQueueItem = (item, isOtherOperator) => {
    const card = document.createElement("article");
    card.className = "pos-queue-item";
    const head = document.createElement("div");
    head.className = "pos-sale-top";
    const strong = document.createElement("strong");
    strong.textContent = isOtherOperator
      ? `${operatorLabel(item.operatorId)} — ${fmt(item.entry.total)}`
      : fmt(item.entry.total);
    head.append(strong);
    card.append(head);

    if (item.entry.error) {
      const reason = document.createElement("p");
      reason.className = "field-hint";
      reason.textContent = t(item.entry.error) || item.entry.error;
      card.append(reason);
    }

    const actions = document.createElement("div");
    actions.className = "pos-queue-actions";

    if (item.entry.error === "pos.error.idempotency_mismatch") {
      if (item.entry.receipt_id) {
        const link = document.createElement("a");
        link.className = "btn btn-secondary btn-sm pos-touch";
        link.href = `/dashboard/pos/receipts/${encodeURIComponent(item.entry.receipt_id)}`;
        link.textContent = t("pos.action.receipt") || "Ver comprovante";
        actions.append(link);
      }
      const dropBtn = document.createElement("button");
      dropBtn.type = "button";
      dropBtn.className = "btn btn-secondary btn-sm pos-touch";
      dropBtn.textContent = t("pos.offline.remove_from_list") || "Remover da lista";
      dropBtn.addEventListener("click", () => {
        removeSale(storage, item.storageKey);
        renderQueue();
      });
      actions.append(dropBtn);
      card.append(actions);
      return card;
    }

    if (item.entry.error === "pos.error.session_not_open" && openSessions.length > 0) {
      const select = document.createElement("select");
      select.className = "dashboard-control pos-touch";
      for (const s of openSessions) {
        const opt = document.createElement("option");
        opt.value = s.id;
        opt.textContent = s.label;
        select.append(opt);
      }
      const moveBtn = document.createElement("button");
      moveBtn.type = "button";
      moveBtn.className = "btn btn-secondary btn-sm pos-touch";
      moveBtn.textContent = t("pos.offline.send_other_drawer") || "Enviar para outro caixa";
      moveBtn.addEventListener("click", () => {
        const updatedFields = item.entry.fields.map(([k, v]) =>
          k === "cash_session_id" ? [k, select.value] : [k, v],
        );
        saveSale(storage, estId, item.operatorId, item.idempotencyKey, {
          ...item.entry,
          fields: updatedFields,
          state: "waiting",
          error: null,
        });
        renderQueue();
        flushQueue();
      });
      actions.append(select, moveBtn);
    }

    const reregBtn = document.createElement("button");
    reregBtn.type = "button";
    reregBtn.className = "btn btn-secondary btn-sm pos-touch";
    reregBtn.textContent = isOtherOperator
      ? (t("pos.offline.open_in_form") || "Abrir no formulário")
      : (t("pos.offline.reregister") || "Registrar de novo");
    reregBtn.addEventListener("click", () => reloadIntoForm(item));
    actions.append(reregBtn);

    const discBtn = document.createElement("button");
    discBtn.type = "button";
    discBtn.className = "btn btn-secondary btn-sm pos-touch";
    discBtn.textContent = t("pos.offline.discard_button") || "Descartar";
    discBtn.addEventListener("click", () => openDiscardDialog(item));
    actions.append(discBtn);

    card.append(actions);
    return card;
  };

  const buildPostBody = (fields, idempotencyKey, extra = {}) => {
    const body = new URLSearchParams();
    body.append("_csrf", token);
    body.append("idempotency_key", idempotencyKey);
    if (operatorId) body.append("operator_id", operatorId);
    for (const [k, v] of fields) body.append(k, v);
    for (const [k, v] of Object.entries(extra)) {
      if (v !== undefined && v !== null && v !== "") body.append(k, String(v));
    }
    return body.toString();
  };

  const fetchContext = async () => {
    let res;
    try {
      res = await makeAbortFetch(fetchFn, "/dashboard/pos/sales/context", {
        headers: { Accept: "application/json" },
        cache: "no-store",
        redirect: "manual",
      });
    } catch {
      return { kind: "network" };
    }
    if (res.type === "opaqueredirect" || res.status === 0) return { kind: "session_ended" };
    if (res.status >= 500 || res.status === 429) return { kind: "retry" };
    if (!res.ok) return { kind: "retry" };
    let data;
    try {
      data = await res.json();
    } catch {
      return { kind: "retry" };
    }
    if (data.establishment_id !== estId) return { kind: "unit_changed" };
    token = data.token || token;
    updatePosTokens(token);
    if (data.locked) return { kind: "locked", token };
    operatorId = data.operator_id || "";
    operatorCode = data.operator_code || "";
    openSessions = Array.isArray(data.open_sessions) ? data.open_sessions : [];
    return { kind: "ok", data };
  };

  const sendOne = async (item, { live = false, csrfRetried = false } = {}) => {
    const extra = {};
    if (live) extra.open_receipt = "1";
    if (item.entry.offline) extra.sold_at = item.entry.sold_at;
    let res;
    try {
      res = await makeAbortFetch(fetchFn, "/dashboard/pos/sales", {
        method: "POST",
        headers: {
          Accept: "application/json",
          "Content-Type": "application/x-www-form-urlencoded",
        },
        body: buildPostBody(item.entry.fields, item.idempotencyKey, extra),
        redirect: "manual",
      });
    } catch {
      return { kind: "network" };
    }
    if (res.type === "opaqueredirect" || res.status === 0) return { kind: "session_ended" };
    if (res.status === 429 || res.status >= 500) return { kind: "retry" };
    let data;
    try {
      data = await res.json();
    } catch {
      return { kind: "retry" };
    }
    if (res.ok && data?.outcome === "registered") return { kind: "registered", data };
    const key = data?.key || "";
    if (res.status === 403 && key === "error.invalid_csrf") {
      if (!csrfRetried) {
        const ctx = await fetchContext();
        if (ctx.kind === "ok") return sendOne(item, { live, csrfRetried: true });
      }
      return { kind: "retry" };
    }
    if (
      (res.status === 409 && (key === "pos.error.operator_changed" || key === "pos.error.pin_required")) ||
      (res.status === 422 && key === "pos.error.operator_required")
    ) {
      return { kind: "pin", key };
    }
    if (res.status === 409 && key === "pos.error.sale_discarded") {
      return { kind: "discarded" };
    }
    if (res.status === 403 && !key.startsWith("pos.error.")) {
      return { kind: "stop_forbidden", key, message: data?.message };
    }
    return {
      kind: "refused",
      key,
      message: data?.message,
      receiptId: data?.receipt_id || null,
    };
  };

  const runFlush = async () => {
    if (flushing) return;
    flushing = true;
    try {
      const ctx = await fetchContext();
      if (ctx.kind === "network" || ctx.kind === "retry") {
        setOnlineState(false);
        renderQueue();
        scheduleRetry();
        return;
      }
      if (ctx.kind === "session_ended") {
        sessionEnded = true;
        renderQueue();
        return;
      }
      if (ctx.kind === "unit_changed") {
        unitChanged = true;
        renderQueue();
        return;
      }
      if (ctx.kind === "locked") {
        setOnlineState(true);
        window.dispatchEvent(new CustomEvent("pos:open-pin", { detail: { key: "pos.error.pin_required", token: ctx.token } }));
        renderQueue();
        return;
      }
      sessionEnded = false;
      unitChanged = false;
      setOnlineState(true);
      backoffIdx = 0;

      // Flush pending discards first.
      const loaded = loadQueue(storage, estId);
      for (const item of loaded.entries.filter((i) => i.entry.state === "discarding")) {
        const res = await sendDiscard(item);
        if (res.stop) {
          if (res.retry) scheduleRetry();
          return;
        }
      }

      const queue = loadQueue(storage, estId).entries.filter(
        (i) => i.entry.state === "waiting" && i.operatorId === operatorId,
      );
      for (const item of queue) {
        if (inFlightKeys.has(item.idempotencyKey)) continue;
        inFlightKeys.add(item.idempotencyKey);
        const outcome = await sendOne(item, { live: false });
        inFlightKeys.delete(item.idempotencyKey);

        if (outcome.kind === "registered") {
          removeSale(storage, item.storageKey);
          sentReceipts.push(outcome.data);
          continue;
        }
        if (outcome.kind === "discarded") {
          removeSale(storage, item.storageKey);
          continue;
        }
        if (outcome.kind === "refused") {
          saveSale(storage, estId, item.operatorId, item.idempotencyKey, {
            ...item.entry,
            state: "attention",
            error: outcome.key || "pos.error.tender_mismatch",
            receipt_id: outcome.receiptId || null,
          });
          continue;
        }
        if (outcome.kind === "network" || outcome.kind === "retry") {
          setOnlineState(false);
          scheduleRetry();
          break;
        }
        if (outcome.kind === "session_ended") {
          sessionEnded = true;
          break;
        }
        if (outcome.kind === "pin") {
          window.dispatchEvent(new CustomEvent("pos:open-pin", { detail: { key: outcome.key } }));
          break;
        }
        if (outcome.kind === "stop_forbidden") {
          showSaleError(outcome.key, null, outcome.message);
          break;
        }
      }
      renderQueue();
    } finally {
      flushing = false;
    }
  };

  const flushQueue = async () => {
    if (typeof navigator !== "undefined" && navigator.locks?.request) {
      return navigator.locks.request(`qrc-pos-flush-${estId}`, { ifAvailable: true }, (lock) => {
        if (!lock) return;
        return runFlush();
      });
    }
    return runFlush();
  };

  const sendDiscard = async (item) => {
    const body = new URLSearchParams();
    body.set("_csrf", token);
    body.set("idempotency_key", item.idempotencyKey);
    body.set("operator_id", item.operatorId);
    body.set("cash_session_id", fieldValue(item.entry.fields, "cash_session_id"));
    body.set("total_centavos", String(item.entry.total));
    body.set("reason", item.entry.discard_reason || "other");
    body.set("sold_at", item.entry.sold_at || "");
    let res;
    try {
      res = await makeAbortFetch(fetchFn, "/dashboard/pos/sales/discard", {
        method: "POST",
        headers: {
          Accept: "application/json",
          "Content-Type": "application/x-www-form-urlencoded",
        },
        body: body.toString(),
        redirect: "manual",
      });
    } catch {
      setOnlineState(false);
      return { stop: true, retry: true };
    }
    if (res.type === "opaqueredirect" || res.status === 0) {
      sessionEnded = true;
      return { stop: true, retry: false };
    }
    if (res.status === 429 || res.status >= 500) return { stop: true, retry: true };
    let data;
    try {
      data = await res.json();
    } catch {
      return { stop: true, retry: true };
    }
    if (res.ok && data?.outcome === "registered") {
      removeSale(storage, item.storageKey);
      sentReceipts.push(data);
      return { stop: false };
    }
    if (res.ok && data?.outcome === "discarded") {
      removeSale(storage, item.storageKey);
      return { stop: false };
    }
    return { stop: true, retry: false, message: data?.message || t(data?.key || "") };
  };

  if (discardForm) {
    discardForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (!activeDiscardItem) return;
      const reason = discardForm.querySelector("input[name='reason']:checked")?.value || "";
      if (!reason) return;
      const updated = {
        ...activeDiscardItem.entry,
        state: "discarding",
        discard_reason: reason,
      };
      saveSale(storage, estId, activeDiscardItem.operatorId, activeDiscardItem.idempotencyKey, updated);
      const item = { ...activeDiscardItem, entry: updated };
      if (typeof discardDialog?.close === "function" && discardDialog.open) discardDialog.close();
      else discardDialog?.removeAttribute?.("open");
      activeDiscardItem = null;
      const outcome = await sendDiscard(item);
      if (outcome.stop && outcome.retry) scheduleRetry();
      renderQueue();
    });
  }
  discardDialog?.querySelector("[data-pos-discard-cancel]")?.addEventListener("click", () => {
    activeDiscardItem = null;
    if (typeof discardDialog.close === "function" && discardDialog.open) discardDialog.close();
    else discardDialog.removeAttribute?.("open");
  });

  if (newSaleBtn) {
    newSaleBtn.addEventListener("click", () => resetSaleFormKeepingDrawer());
  }
  retryBtn?.addEventListener("click", () => flushQueue());

  // Restore a sale selected from "Vendas para resolver" (keeps key, empties tender fields).
  if (form && sessionStore) {
    try {
      const pointer = sessionStore.getItem(RELOAD_KEY_PREFIX + estId);
      if (pointer) {
        sessionStore.removeItem(RELOAD_KEY_PREFIX + estId);
        const loaded = loadQueue(storage, estId);
        const found = loaded.entries.find((i) => i.storageKey === pointer);
        if (found) applyEntryToForm(form, found, showSaleError);
      }
    } catch {
      // Ignore storage access errors.
    }
  }

  // Handle sale submission directly on the form (runs before app.js document listeners).
  if (form) {
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      showSaleError("");
      const keyInput = form.querySelector("input[name='idempotency_key']");
      const idempotencyKey = keyInput?.value?.trim() || makeKey();
      if (keyInput) keyInput.value = idempotencyKey;
      if (inFlightKeys.has(idempotencyKey)) return;

      const approverEmail = form.querySelector("[name='approver_email']")?.value?.trim() || "";
      const approverPw = form.querySelector("[name='approver_password']")?.value || "";
      const discountReason = form.querySelector("[name='discount_reason']")?.value?.trim() || "";
      const thresholdBps = Number(form.dataset?.posDiscountBps || meta.discount_threshold_bps || 0);
      const checked = validateSaleForm(form, {
        operatorId,
        thresholdBps,
        isOnline,
        canSelfApprove: Boolean(meta.can_self_approve),
      });
      if (!checked.ok) {
        showSaleError(checked.errorKey);
        return;
      }

      const directOnly = Boolean(
        approverEmail || approverPw || discountReason || (checked.needsApproval && meta.can_self_approve),
      );
      if (directOnly) {
        if (!isOnline) {
          showSaleError("pos.offline.needs_internet");
          return;
        }
        const pairs = [];
        for (const el of Array.from(form.elements || [])) {
          if (!el.name || el.disabled) continue;
          if ((el.type === "checkbox" || el.type === "radio") && !el.checked) continue;
          pairs.push([el.name, el.value]);
        }
        inFlightKeys.add(idempotencyKey);
        const res = await sendDirect(pairs, idempotencyKey);
        inFlightKeys.delete(idempotencyKey);
        if (res.kind === "registered") {
          resetSaleFormKeepingDrawer();
          navigate(`/dashboard/pos/receipts/${encodeURIComponent(res.data.receipt_id)}`);
        } else if (res.kind === "network" || res.kind === "retry") {
          setOnlineState(false);
          showSaleError("pos.offline.needs_internet");
          scheduleRetry();
        } else if (res.kind === "pin") {
          window.dispatchEvent(new CustomEvent("pos:open-pin", { detail: { key: res.key } }));
        } else if (res.kind === "refused") {
          showSaleError(res.key, res.receiptId, res.message);
        }
        return;
      }

      const soldAt = new Date().toISOString();
      const provisional = captureProvisional(form, {
        storeName: meta.store_name || document.querySelector(".dashboard-context span")?.textContent || "",
        operatorCode,
        soldAt,
        timeZone: meta.time_zone,
        totalCentavos: checked.totalCentavos,
        changeCentavos: checked.changeCentavos,
      });
      const fields = extractAllowedFields(form);
      const current = loadQueue(storage, estId);
      const entry = {
        v: 1,
        n: nextSeq(current.entries),
        fields,
        total: checked.totalCentavos,
        sold_at: soldAt,
        offline: !isOnline,
        state: "waiting",
        error: null,
        receipt_id: null,
        discard_reason: null,
      };
      const saved = saveSale(storage, estId, operatorId, idempotencyKey, entry);
      if (!saved.ok) {
        if (!isOnline) {
          showSaleError(saved.reason === "limit" ? "pos.offline.queue_full" : "pos.offline.storage_unavailable");
          return;
        }
        // Online browser without storage: still sell directly without blocking the counter.
        inFlightKeys.add(idempotencyKey);
        const directRes = await sendOne({ storageKey: "", operatorId, idempotencyKey, entry }, { live: true });
        inFlightKeys.delete(idempotencyKey);
        if (directRes.kind === "registered") {
          resetSaleFormKeepingDrawer();
          navigate(`/dashboard/pos/receipts/${encodeURIComponent(directRes.data.receipt_id)}`);
        } else if (directRes.kind === "refused") {
          showSaleError(directRes.key, directRes.receiptId, directRes.message);
        } else {
          showSaleError("pos.offline.needs_internet");
        }
        return;
      }

      if (!isOnline) {
        resetSaleFormKeepingDrawer();
        renderProvisional(provisionalBox, provisional, { t, fmt, locale: window.QRI18n?.getActiveLocale?.() || "pt-BR" });
        renderQueue();
        scheduleRetry();
        return;
      }

      // Online: keep the form filled until the server answers.
      inFlightKeys.add(idempotencyKey);
      const outcome = await sendOne({ storageKey: saved.storageKey, operatorId, idempotencyKey, entry }, { live: true });
      inFlightKeys.delete(idempotencyKey);

      if (outcome.kind === "registered") {
        removeSale(storage, saved.storageKey);
        resetSaleFormKeepingDrawer();
        navigate(`/dashboard/pos/receipts/${encodeURIComponent(outcome.data.receipt_id)}`);
        return;
      }
      if (outcome.kind === "discarded") {
        removeSale(storage, saved.storageKey);
        resetSaleFormKeepingDrawer();
        renderQueue();
        return;
      }
      if (outcome.kind === "refused") {
        removeSale(storage, saved.storageKey);
        showSaleError(outcome.key, outcome.receiptId, outcome.message);
        renderQueue();
        return;
      }
      if (outcome.kind === "network" || outcome.kind === "retry") {
        saveSale(storage, estId, operatorId, idempotencyKey, { ...entry, offline: true });
        setOnlineState(false);
        resetSaleFormKeepingDrawer();
        renderProvisional(provisionalBox, provisional, { t, fmt, locale: window.QRI18n?.getActiveLocale?.() || "pt-BR" });
        renderQueue();
        scheduleRetry();
        return;
      }
      if (outcome.kind === "session_ended") {
        sessionEnded = true;
        resetSaleFormKeepingDrawer();
        renderQueue();
        return;
      }
      if (outcome.kind === "pin") {
        window.dispatchEvent(new CustomEvent("pos:open-pin", { detail: { key: outcome.key } }));
        renderQueue();
        return;
      }
      if (outcome.kind === "stop_forbidden") {
        showSaleError(outcome.key, null, outcome.message);
        renderQueue();
      }
    });
  }

  const sendDirect = async (pairs, idempotencyKey) => {
    const body = new URLSearchParams();
    for (const [k, v] of pairs) {
      if (k === "_csrf") continue;
      body.append(k, v);
    }
    body.set("_csrf", token);
    body.set("idempotency_key", idempotencyKey);
    if (operatorId) body.set("operator_id", operatorId);
    body.set("open_receipt", "1");
    let res;
    try {
      res = await makeAbortFetch(fetchFn, "/dashboard/pos/sales", {
        method: "POST",
        headers: {
          Accept: "application/json",
          "Content-Type": "application/x-www-form-urlencoded",
        },
        body: body.toString(),
        redirect: "manual",
      });
    } catch {
      return { kind: "network" };
    }
    if (res.status === 429 || res.status >= 500) return { kind: "retry" };
    if (res.type === "opaqueredirect" || res.status === 0) return { kind: "network" };
    let data;
    try {
      data = await res.json();
    } catch {
      return { kind: "retry" };
    }
    if (res.ok && data?.outcome === "registered") return { kind: "registered", data };
    const key = data?.key || "";
    if (
      (res.status === 409 && (key === "pos.error.operator_changed" || key === "pos.error.pin_required")) ||
      (res.status === 422 && key === "pos.error.operator_required")
    ) {
      return { kind: "pin", key };
    }
    return { kind: "refused", key, message: data?.message, receiptId: data?.receipt_id || null };
  };

  // Offline guards: block language reload, search submit, and warn on closing tab with waiting sales.
  document.addEventListener(
    "click",
    (event) => {
      if (isOnline) return;
      if (event.target?.closest?.("[data-lang-btn]")) {
        event.preventDefault();
        event.stopPropagation();
      }
    },
    true,
  );
  const searchForm = document.querySelector("[data-pos-search-form]");
  searchForm?.addEventListener("submit", (event) => {
    if (!isOnline) {
      event.preventDefault();
      showSaleError("pos.offline.blocked_actions");
    }
  });
  window.addEventListener("beforeunload", (event) => {
    const { entries } = loadQueue(storage, estId);
    if (entries.length > 0) {
      event.preventDefault();
      event.returnValue = "";
    }
  });
  window.addEventListener("offline", () => {
    setOnlineState(false);
    renderQueue();
    scheduleRetry();
  });
  window.addEventListener("online", () => {
    flushQueue();
  });
  window.addEventListener("pos:operator-unlocked", () => {
    flushQueue();
  });
  window.addEventListener("qr:langchange", renderQueue);

  setOnlineState(isOnline);
  const initial = renderQueue();
  // Only probe on startup if sales are actually waiting (no idle polling!).
  if (initial.entries.length > 0 || !isOnline) {
    flushQueue();
  }

  return { flushQueue, renderQueue, setOnlineState };
}

function applyEntryToForm(form, item, showSaleError) {
  const keyInput = form.querySelector("input[name='idempotency_key']");
  if (keyInput) keyInput.value = item.idempotencyKey;
  const sessionSel = form.querySelector("select[name='cash_session_id']");
  const wantedSession = fieldValue(item.entry.fields, "cash_session_id");
  if (sessionSel && wantedSession) sessionSel.value = wantedSession;

  const lines = [];
  for (const [k, v] of item.entry.fields) {
    if (k === "product_id") lines.push({ product_id: v, half: "", qty: "1", addons: [], dk: "none", dv: "" });
    else if (lines.length > 0) {
      const cur = lines[lines.length - 1];
      if (k === "half_product_id") cur.half = v;
      else if (k === "quantity") cur.qty = v;
      else if (k === "addon") cur.addons.push(v);
      else if (k === "line_discount_kind") cur.dk = v;
      else if (k === "line_discount_value") cur.dv = v;
    }
  }
  const nonEmpty = lines.filter((l) => l.product_id);
  const linesWrap = form.querySelector("[data-pos-lines]");
  const addBtn = form.querySelector("[data-pos-add-line]");
  if (linesWrap && addBtn) {
    while (linesWrap.querySelectorAll("[data-pos-line]").length < nonEmpty.length) {
      addBtn.click();
    }
    const rows = linesWrap.querySelectorAll("[data-pos-line]");
    let missingProduct = false;
    nonEmpty.forEach((line, idx) => {
      const row = rows[idx];
      if (!row) return;
      const prodSel = row.querySelector("[data-pos-product]");
      if (prodSel) {
        const hasOpt = Array.from(prodSel.options || []).some((o) => o.value === line.product_id);
        prodSel.value = hasOpt ? line.product_id : "";
        if (!hasOpt) missingProduct = true;
      }
      delete row.dataset.posLastProduct;
      const qty = row.querySelector("[data-pos-qty]");
      if (qty) qty.value = line.qty;
      const dk = row.querySelector("[data-pos-line-disc-kind]");
      const dv = row.querySelector("[data-pos-line-disc-val]");
      if (dk) dk.value = line.dk;
      if (dv) dv.value = line.dv;
      form.dispatchEvent(new Event("change", { bubbles: true }));
      const halfSel = row.querySelector("[data-pos-half]");
      if (halfSel && line.half) halfSel.value = line.half;
      const addonSet = new Set(line.addons);
      for (const box of row.querySelectorAll("[name='addon']")) {
        box.checked = addonSet.has(box.value);
      }
    });
    if (missingProduct) showSaleError("pos.offline.product_missing");
  }
  // Tenders MUST stay empty when re-registering with the current price.
  for (const sel of ["[data-pos-cash-amt]", "[data-pos-cash-given]", "[data-pos-pix-amt]", "[data-pos-card-amt]"]) {
    const input = form.querySelector(sel);
    if (input) input.value = "";
  }
  form.dispatchEvent(new Event("input", { bubbles: true }));
}

function safeLocalStorage() {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

function safeSessionStorage() {
  try {
    return window.sessionStorage;
  } catch {
    return null;
  }
}

if (typeof document !== "undefined" && document.querySelector("[data-pos-queue-wrap]")) {
  initOfflinePos();
}
