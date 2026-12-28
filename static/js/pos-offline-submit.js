// Counter sale form submission flow: validate, store, send, fallback, and price-change recovery.
import { findByIdempotencyKey, removeByIdempotencyKey } from "./pos-offline-context.js";
import { extractAllowedFields, extractFormPairs, renewFormKey } from "./pos-offline-restore.js";
import { sendSaleRequest } from "./pos-offline-send.js";
import { validateSaleForm } from "./pos-offline-validate.js";
import { captureProvisional, renderProvisional } from "./pos-provisional.js";
import { loadQueue, makeKey, nextSeq, removeSale, saveSale } from "./pos-queue.js";

/** Attaches the counter sale submit handler (direct-only, no-storage fallback, offline, and online). */
export function attachSaleSubmit(deps) {
  const {
    form,
    state,
    meta,
    estId,
    pageOperatorId,
    pageOperatorCode,
    storage,
    fetchFn,
    inFlightKeys,
    provisionalBox,
    t,
    fmt,
    ui,
    resetForm,
    renderQueue,
    navigateInternal,
    reloadIntoForm,
    setOnlineState,
    scheduleRetry,
    handleServerStop,
  } = deps;
  if (!form) return;

  // Remembered for this key: the page still has the old price, so the new amount never matches here.
  const showPriceChange = (idempotencyKey, msgKey, reload) => {
    state.priceChange = { idempotencyKey, msgKey, reload };
    ui.showSaleError(msgKey, { priceReloadHandler: reload });
  };

  // The server refused a discarded key: keep what was typed and let the next click register a new sale.
  const keepDiscardedSale = (idempotencyKey) => {
    removeByIdempotencyKey(storage, estId, idempotencyKey);
    renewFormKey(form, state, idempotencyKey);
    ui.showSaleError("pos.offline.sale_discarded");
    renderQueue();
  };

  const handleDirectOutcome = (idempotencyKey, outcome, { directOnly, existingEntry }) => {
    if (outcome.kind === "registered") {
      removeByIdempotencyKey(storage, estId, idempotencyKey);
      resetForm();
      navigateInternal(`/dashboard/pos/receipts/${encodeURIComponent(outcome.data.receipt_id)}`);
      return;
    }
    if (outcome.kind === "discarded") {
      keepDiscardedSale(idempotencyKey);
      return;
    }
    if (outcome.kind === "refused") {
      if (outcome.key === "pos.error.tender_mismatch") {
        const msgKey = directOnly ? "pos.offline.price_changed_direct" : "pos.offline.price_changed_reload";
        const reloadHandler = !directOnly && existingEntry
          ? () => reloadIntoForm(existingEntry)
          : () => navigateInternal("/dashboard/pos");
        showPriceChange(idempotencyKey, msgKey, reloadHandler);
      } else {
        ui.showSaleError(outcome.key, { receiptId: outcome.receiptId, rawMessage: outcome.message });
      }
      renderQueue();
      return;
    }
    if (handleServerStop(outcome, { showOnForm: true })) {
      renderQueue();
      return;
    }
    setOnlineState(false);
    ui.showSaleError("pos.offline.needs_internet");
    scheduleRetry({ onlyIfIdle: true, bumpBackoff: false });
    renderQueue();
  };

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    ui.showSaleError("");
    const keyInput = form.querySelector("input[name='idempotency_key']");
    const idempotencyKey = keyInput?.value?.trim() || makeKey();
    if (keyInput) keyInput.value = idempotencyKey;
    if (inFlightKeys.has(idempotencyKey)) return;

    const approverEmail = form.querySelector("[name='approver_email']")?.value?.trim() || "";
    const approverPw = form.querySelector("[name='approver_password']")?.value || "";
    const discountReason = form.querySelector("[name='discount_reason']")?.value?.trim() || "";
    const thresholdBps = Number(form.dataset?.posDiscountBps || meta.discount_threshold_bps || 0);
    const checked = validateSaleForm(form, {
      operatorId: pageOperatorId,
      thresholdBps,
      isOnline: state.isOnline,
      canSelfApprove: Boolean(meta.can_self_approve),
    });
    if (!checked.ok) {
      const changed = state.priceChange?.idempotencyKey === idempotencyKey ? state.priceChange : null;
      if (changed && checked.errorKey === "pos.error.tender_mismatch") {
        ui.showSaleError(changed.msgKey, { priceReloadHandler: changed.reload });
      } else {
        ui.showSaleError(checked.errorKey);
      }
      return;
    }

    const existingEntry = findByIdempotencyKey(storage, estId, idempotencyKey);
    const directOnly = Boolean(
      approverEmail || approverPw || discountReason || (checked.needsApproval && meta.can_self_approve),
    );
    if (directOnly) {
      if (!state.isOnline) {
        ui.showSaleError("pos.offline.needs_internet");
        return;
      }
      const pairs = extractFormPairs(form);
      inFlightKeys.add(idempotencyKey);
      const outcome = await sendSaleRequest({
        fetchFn, estId, pageOperatorId, state, fields: pairs,
        idempotencyKey, operatorId: pageOperatorId, extra: { open_receipt: "1" },
      });
      inFlightKeys.delete(idempotencyKey);
      handleDirectOutcome(idempotencyKey, outcome, { directOnly: true, existingEntry });
      return;
    }

    // Only a sale already made without internet keeps its first time; a refused live sale is sold now.
    const soldOffline = Boolean(existingEntry?.entry.offline);
    const soldAt = soldOffline ? existingEntry.entry.sold_at : new Date().toISOString();
    const provisional = captureProvisional(form, {
      storeName: meta.store_name || document.querySelector(".dashboard-context span")?.textContent || "",
      operatorCode: pageOperatorCode,
      soldAt,
      timeZone: meta.time_zone,
      totalCentavos: checked.totalCentavos,
      changeCentavos: checked.changeCentavos,
    });
    const fields = extractAllowedFields(form);
    const current = loadQueue(storage, estId);
    const entry = {
      v: 1,
      n: existingEntry ? existingEntry.entry.n : nextSeq(current.entries),
      fields,
      total: checked.totalCentavos,
      sold_at: soldAt,
      offline: soldOffline || !state.isOnline,
      state: "waiting",
      error: null,
      receipt_id: null,
      discard_reason: null,
    };
    const saved = saveSale(storage, estId, pageOperatorId, idempotencyKey, entry);
    if (!saved.ok) {
      if (!state.isOnline) {
        ui.showSaleError(saved.reason === "limit" ? "pos.offline.queue_full" : "pos.offline.storage_unavailable");
        return;
      }
      inFlightKeys.add(idempotencyKey);
      const extra = { open_receipt: "1", ...(entry.offline ? { sold_at: entry.sold_at } : {}) };
      const directRes = await sendSaleRequest({
        fetchFn, estId, pageOperatorId, state, fields: entry.fields,
        idempotencyKey, operatorId: pageOperatorId, extra,
      });
      inFlightKeys.delete(idempotencyKey);
      handleDirectOutcome(idempotencyKey, directRes, { directOnly: false, existingEntry });
      return;
    }

    if (!state.isOnline) {
      if (existingEntry && existingEntry.storageKey !== saved.storageKey) {
        removeSale(storage, existingEntry.storageKey);
      }
      resetForm();
      renderProvisional(provisionalBox, provisional, { t, fmt, locale: window.QRI18n?.getActiveLocale?.() || "pt-BR" });
      renderQueue();
      scheduleRetry({ onlyIfIdle: true, bumpBackoff: false });
      return;
    }

    inFlightKeys.add(idempotencyKey);
    const extra = { open_receipt: "1", ...(entry.offline ? { sold_at: entry.sold_at } : {}) };
    const outcome = await sendSaleRequest({
      fetchFn, estId, pageOperatorId, state, fields: entry.fields,
      idempotencyKey, operatorId: pageOperatorId, extra,
    });
    inFlightKeys.delete(idempotencyKey);

    if (outcome.kind === "registered") {
      removeByIdempotencyKey(storage, estId, idempotencyKey);
      resetForm();
      navigateInternal(`/dashboard/pos/receipts/${encodeURIComponent(outcome.data.receipt_id)}`);
      return;
    }
    if (outcome.kind === "discarded") {
      keepDiscardedSale(idempotencyKey);
      return;
    }
    if (outcome.kind === "refused") {
      const isPriceChange = outcome.key === "pos.error.tender_mismatch";
      if (existingEntry || isPriceChange) {
        const targetOp = existingEntry ? existingEntry.operatorId : pageOperatorId;
        if (existingEntry && existingEntry.storageKey !== saved.storageKey) {
          removeSale(storage, saved.storageKey);
        }
        const attention = saveSale(storage, estId, targetOp, idempotencyKey, {
          ...entry,
          state: "attention",
          error: outcome.key || "pos.error.tender_mismatch",
          receipt_id: outcome.receiptId || null,
        });
        const reloadItem = attention.ok
          ? { storageKey: attention.storageKey, operatorId: targetOp, idempotencyKey, entry: attention.entry }
          : (existingEntry || { storageKey: saved.storageKey, operatorId: pageOperatorId, idempotencyKey, entry });
        if (isPriceChange) {
          showPriceChange(idempotencyKey, "pos.offline.price_changed_reload", () => reloadIntoForm(reloadItem));
        } else {
          ui.showSaleError(outcome.key, { receiptId: outcome.receiptId, rawMessage: outcome.message });
        }
      } else {
        removeSale(storage, saved.storageKey);
        ui.showSaleError(outcome.key, { receiptId: outcome.receiptId, rawMessage: outcome.message });
      }
      renderQueue();
      return;
    }
    if (handleServerStop(outcome, { showOnForm: true })) {
      renderQueue();
      return;
    }
    // Network error, timeout, 5xx, or non-JSON body: mark offline, clear form, show provisional receipt.
    saveSale(storage, estId, pageOperatorId, idempotencyKey, { ...entry, offline: true });
    if (existingEntry && existingEntry.storageKey !== saved.storageKey) {
      removeSale(storage, existingEntry.storageKey);
    }
    setOnlineState(false);
    resetForm();
    renderProvisional(provisionalBox, provisional, { t, fmt, locale: window.QRI18n?.getActiveLocale?.() || "pt-BR" });
    renderQueue();
    scheduleRetry({ onlyIfIdle: true, bumpBackoff: false });
  });
}
