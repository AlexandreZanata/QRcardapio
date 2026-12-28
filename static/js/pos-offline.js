// Offline-capable counter sales orchestrator (uses split modules for context, send, UI, and restore).
import { pinDialogKey, replaceArgs } from "./pos-offline-classify.js";
import { buildCatalogLookup } from "./pos-offline-describe.js";
import { createQueueFlusher } from "./pos-offline-flush.js";
import { attachOfflineGuards } from "./pos-offline-guards.js";
import { createQueueUi } from "./pos-offline-queue-ui.js";
import {
  RELOAD_KEY_PREFIX,
  resetSaleFormKeepingDrawer,
  restoreFromSessionPointer,
} from "./pos-offline-restore.js";
import { sendDiscardRequest } from "./pos-offline-send.js";
import { attachSaleSubmit } from "./pos-offline-submit.js";
import { saveSale } from "./pos-queue.js";
import { updatePosTokens } from "./pos-tokens.js";

const BACKOFF_STEPS_MS = [5000, 10000, 20000, 40000, 60000];

function readJsonEl(id) {
  const el = document.getElementById(id);
  if (!el) return null;
  try {
    return JSON.parse(el.textContent || "{}");
  } catch {
    return null;
  }
}

export function initOfflinePos(options = {}) {
  const queueWrap = document.querySelector("[data-pos-queue-wrap]");
  const meta = options.meta || readJsonEl("pos-terminal-data") || {};
  if (!queueWrap && !meta.establishment_id) return null;

  const estId = meta.establishment_id || "";
  if (!estId) return null;
  // Immutable operator id the page was rendered for. Never overwritten by context probes.
  const pageOperatorId = meta.operator_id || "";
  const pageOperatorCode = meta.operator_code || "";
  const texts = meta.texts || {};

  const form = document.querySelector("[data-pos-sale-form]");
  const storage = options.storage !== undefined ? options.storage : safeStorage("localStorage");
  const sessionStore = options.sessionStorage !== undefined ? options.sessionStorage : safeStorage("sessionStorage");
  const fetchFn = options.fetch || ((...args) => fetch(...args));
  const navigate = options.navigate || ((url) => { window.location.href = url; });
  const t = options.t || ((key, args) => {
    const raw = window.QRI18n?.t?.(key) || texts[key] || "";
    return raw ? replaceArgs(raw, args) : "";
  });
  const fmt = options.fmt || ((centavos) => {
    if (window.QRI18n?.formatPriceCentavos) {
      return window.QRI18n.formatPriceCentavos(centavos, window.QRI18n.getActiveLocale());
    }
    const n = Math.trunc(Number(centavos) || 0);
    const abs = Math.abs(n);
    return `${n < 0 ? "-" : ""}R$ ${Math.floor(abs / 100)},${String(abs % 100).padStart(2, "0")}`;
  });

  const state = {
    isOnline: options.initialOnline !== undefined ? options.initialOnline : navigator.onLine !== false,
    token: meta.token || "",
    openSessions: Array.isArray(meta.open_sessions) ? meta.open_sessions : [],
    rateLimited: false,
    sessionEnded: false,
    unitChanged: false,
    navigatingInternally: false,
    sentReceipts: [],
    priceReloadHandler: null,
    // `{ idempotencyKey, msgKey, reload }` once the server refused the price of this page.
    priceChange: null,
    // The sale form shows why the server stopped (session, unit, module, rate limit).
    formStopShown: false,
  };
  let retryTimer = null;
  let activeDiscardItem = null;
  const inFlightKeys = new Set();

  const refs = {
    queueWrap,
    form,
    banner: queueWrap?.querySelector("[data-pos-offline-banner]"),
    bannerText: queueWrap?.querySelector("[data-pos-offline-text]"),
    retryBtn: queueWrap?.querySelector("[data-pos-flush-now]"),
    sessionEndedBox: queueWrap?.querySelector("[data-pos-session-ended]"),
    unitChangedBox: queueWrap?.querySelector("[data-pos-unit-changed]"),
    unknownBox: queueWrap?.querySelector("[data-pos-unknown-banner]"),
    unknownText: queueWrap?.querySelector("[data-pos-unknown-text]"),
    otherBanner: queueWrap?.querySelector("[data-pos-other-ops-banner]"),
    otherText: queueWrap?.querySelector("[data-pos-other-ops-text]"),
    otherCard: queueWrap?.querySelector("[data-pos-other-ops-card]"),
    otherList: queueWrap?.querySelector("[data-pos-other-ops-list]"),
    sentBanner: queueWrap?.querySelector("[data-pos-sent-banner]"),
    sentHeading: queueWrap?.querySelector("[data-pos-sent-heading]"),
    sentList: queueWrap?.querySelector("[data-pos-sent-list]"),
    queueErr: queueWrap?.querySelector("[data-pos-queue-error]"),
    blockedNotice: queueWrap?.querySelector("[data-pos-blocked-notice]"),
    attentionCard: queueWrap?.querySelector("[data-pos-attention-card]"),
    attentionList: queueWrap?.querySelector("[data-pos-attention-list]"),
    saleErr: form?.querySelector("[data-pos-sale-error]"),
    restoreNotice: form?.querySelector("[data-pos-restore-notice]"),
    mismatchBox: form?.querySelector("[data-pos-mismatch-box]"),
    mismatchLink: form?.querySelector("[data-pos-mismatch-receipt]"),
    newSaleBtn: form?.querySelector("[data-pos-new-sale]"),
    priceBox: form?.querySelector("[data-pos-price-box]"),
    priceReloadBtn: form?.querySelector("[data-pos-price-reload]"),
  };
  const provisionalBox = document.querySelector("[data-pos-provisional-box]");
  const discardDialog = document.getElementById("pos-discard-dialog");
  const discardForm = discardDialog?.querySelector("[data-pos-discard-form]");
  const discardErr = discardDialog?.querySelector("[data-pos-discard-error]");
  const catalog = options.catalog || readJsonEl("pos-catalog-data") || { categories: [] };
  const lookup = buildCatalogLookup(catalog, form);

  const navigateInternal = (url) => {
    state.navigatingInternally = true;
    navigate(url);
  };
  const showRestoreNotice = () => { if (refs.restoreNotice) refs.restoreNotice.hidden = false; };
  const hideRestoreNotice = () => { if (refs.restoreNotice) refs.restoreNotice.hidden = true; };

  const reloadIntoForm = (item) => {
    if (sessionStore) {
      try {
        sessionStore.setItem(RELOAD_KEY_PREFIX + estId, item.storageKey);
      } catch {
        // Fall through to navigation.
      }
    }
    navigateInternal("/dashboard/pos");
  };

  const openDiscardDialog = (item) => {
    activeDiscardItem = item;
    if (discardErr) discardErr.hidden = true;
    discardForm?.reset?.();
    if (discardDialog) {
      if (typeof discardDialog.showModal === "function" && !discardDialog.open) discardDialog.showModal();
      else discardDialog.setAttribute("open", "");
    }
  };

  const ui = createQueueUi(refs, state, {
    t, fmt, storage, estId, meta, pageOperatorId, lookup,
    onReloadIntoForm: reloadIntoForm,
    onFlushQueue: () => flushQueue(),
  });
  const renderQueue = () => ui.renderQueue(openDiscardDialog);
  const resetForm = () => resetSaleFormKeepingDrawer(form, ui.showSaleError, hideRestoreNotice);

  const setOnlineState = (online) => {
    state.isOnline = online;
    if (online) {
      // Clear any previous blocked-actions notice once the server responds again.
      if (refs.queueErr?.dataset?.i18n === "pos.offline.blocked_actions") ui.setQueueError("");
      if (refs.saleErr?.dataset?.i18n === "pos.offline.blocked_actions") ui.showSaleError("");
    }
    window.dispatchEvent(new CustomEvent("pos:network-state", { detail: { online } }));
    for (const el of document.querySelectorAll("[data-pos-online-only]")) el.disabled = !online;
    if (queueWrap) {
      for (const el of queueWrap.querySelectorAll("[data-pos-reregister]")) el.disabled = !online;
    }
    // A reload without internet leaves the counter: there is no service worker for this page.
    if (refs.priceReloadBtn) refs.priceReloadBtn.disabled = !online;
    if (refs.blockedNotice) refs.blockedNotice.hidden = online;
  };

  const scheduleRetryAt = (backoffIdx, { onlyIfIdle = false, bumpBackoff = true } = {}) => {
    if (onlyIfIdle && retryTimer !== null) return backoffIdx;
    if (retryTimer !== null) clearTimeout(retryTimer);
    const delay = BACKOFF_STEPS_MS[Math.min(backoffIdx, BACKOFF_STEPS_MS.length - 1)];
    const nextIdx = bumpBackoff ? Math.min(backoffIdx + 1, BACKOFF_STEPS_MS.length - 1) : backoffIdx;
    retryTimer = setTimeout(() => {
      retryTimer = null;
      flushQueue();
    }, delay);
    return nextIdx;
  };

  let flusher = null;
  const scheduleRetry = (opts) => flusher?.schedule(opts);

  const openPin = (key, freshToken = "") => {
    window.dispatchEvent(new CustomEvent("pos:open-pin", {
      detail: { key: pinDialogKey(key, Boolean(meta.by_pin)), token: freshToken || undefined },
    }));
  };

  const showFormStop = (key, rawMessage = "") => {
    ui.showSaleError(key, { rawMessage });
    state.formStopShown = true;
  };

  const handleServerStop = (outcome, { showOnForm = false } = {}) => {
    if (outcome.kind === "session_ended") {
      setOnlineState(true);
      state.rateLimited = false;
      state.sessionEnded = true;
      if (showOnForm) showFormStop("pos.offline.session_ended");
      return true;
    }
    if (outcome.kind === "unit_changed") {
      setOnlineState(true);
      state.rateLimited = false;
      state.unitChanged = true;
      if (showOnForm) showFormStop("pos.offline.unit_changed");
      return true;
    }
    if (outcome.kind === "reload_required") {
      setOnlineState(true);
      navigateInternal("/dashboard/pos");
      return true;
    }
    if (outcome.kind === "pin") {
      setOnlineState(true);
      state.rateLimited = false;
      openPin(outcome.key, outcome.token);
      return true;
    }
    if (outcome.kind === "stop_forbidden") {
      setOnlineState(true);
      state.rateLimited = false;
      if (showOnForm) showFormStop(outcome.key, outcome.message);
      else ui.setQueueError(outcome.key, outcome.message);
      return true;
    }
    if (outcome.kind === "rate_limited") {
      setOnlineState(true);
      state.rateLimited = true;
      if (showOnForm) showFormStop("pos.offline.rate_limited");
      scheduleRetry({ onlyIfIdle: true, bumpBackoff: true });
      return true;
    }
    return false;
  };

  flusher = createQueueFlusher({
    form, state, meta, estId, pageOperatorId, storage, fetchFn, inFlightKeys,
    ui, resetForm, renderQueue, navigateInternal, setOnlineState,
    scheduleRetry: scheduleRetryAt, openPin, handleServerStop,
  });
  const { flushQueue, handleDiscardOutcome } = flusher;

  if (discardForm) {
    discardForm.addEventListener("submit", async (event) => {
      event.preventDefault();
      if (!activeDiscardItem) return;
      const reason = discardForm.querySelector("input[name='reason']:checked")?.value || "";
      if (!reason) return;
      const updated = { ...activeDiscardItem.entry, state: "discarding", discard_reason: reason };
      saveSale(storage, estId, activeDiscardItem.operatorId, activeDiscardItem.idempotencyKey, updated);
      const item = { ...activeDiscardItem, entry: updated };
      if (typeof discardDialog?.close === "function" && discardDialog.open) discardDialog.close();
      else discardDialog?.removeAttribute?.("open");
      activeDiscardItem = null;
      const outcome = await sendDiscardRequest({ fetchFn, estId, pageOperatorId, state, item });
      const { registeredReceiptId } = handleDiscardOutcome(item, outcome);
      const formKey = form?.querySelector("input[name='idempotency_key']")?.value;
      if (registeredReceiptId && formKey === item.idempotencyKey) {
        // The sale in the form was already registered: selling it again would record nothing.
        resetForm();
        navigateInternal(`/dashboard/pos/receipts/${encodeURIComponent(registeredReceiptId)}`);
      }
      renderQueue();
    });
  }
  discardDialog?.querySelector("[data-pos-discard-cancel]")?.addEventListener("click", () => {
    activeDiscardItem = null;
    if (typeof discardDialog.close === "function" && discardDialog.open) discardDialog.close();
    else discardDialog.removeAttribute?.("open");
  });
  refs.newSaleBtn?.addEventListener("click", resetForm);
  refs.priceReloadBtn?.addEventListener("click", () => state.priceReloadHandler?.());
  refs.retryBtn?.addEventListener("click", () => flushQueue());

  // Restore a sale selected from "Vendas para resolver" after pos.js DOMContentLoaded recalc and i18n.js.
  restoreFromSessionPointer(form, sessionStore, storage, estId, {
    showSaleError: ui.showSaleError,
    showRestoreNotice,
  });

  attachSaleSubmit({
    form, state, meta, estId, pageOperatorId, pageOperatorCode, storage, fetchFn,
    inFlightKeys, provisionalBox, t, fmt, ui, resetForm, renderQueue, navigateInternal,
    reloadIntoForm, setOnlineState, scheduleRetry, handleServerStop,
  });

  attachOfflineGuards({ form, state, storage, estId, ui });

  window.addEventListener("pos:internal-nav", () => { state.navigatingInternally = true; });
  window.addEventListener("offline", () => {
    setOnlineState(false);
    renderQueue();
    scheduleRetry({ onlyIfIdle: true, bumpBackoff: false });
  });
  window.addEventListener("online", () => flushQueue());
  window.addEventListener("pos:operator-unlocked", (event) => {
    const detail = event?.detail;
    if (detail?.token && detail.operator_id === pageOperatorId) {
      state.token = detail.token;
      updatePosTokens(state.token);
    }
    flushQueue();
  });
  window.addEventListener("storage", (event) => {
    if (!event?.key || event.key.startsWith("qrc:pos:")) renderQueue();
  });
  window.addEventListener("qr:langchange", renderQueue);

  setOnlineState(state.isOnline);
  const initial = renderQueue();
  if (initial.entries.length > 0 || !state.isOnline) flushQueue();

  return { flushQueue, renderQueue, setOnlineState };
}

function safeStorage(kind) {
  try {
    return window[kind];
  } catch {
    return null;
  }
}

if (typeof document !== "undefined" && document.querySelector("[data-pos-queue-wrap]")) {
  if (document.readyState === "complete") initOfflinePos();
  else document.addEventListener("DOMContentLoaded", () => initOfflinePos());
}
