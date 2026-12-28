// Ordered queue flush loop and discard-answer handler for QR POS offline sales.
import { fetchPosContext, applyContextIfMatching, removeByIdempotencyKey } from "./pos-offline-context.js";
import { renewFormKey } from "./pos-offline-restore.js";
import { sendDiscardRequest, sendSaleRequest } from "./pos-offline-send.js";
import { loadQueue, makeKey, saveSale } from "./pos-queue.js";

/** Creates the discard outcome handler and ordered queue flush runner. */
export function createQueueFlusher(deps) {
  const {
    form, state, meta, estId, pageOperatorId, storage, fetchFn, inFlightKeys,
    ui, resetForm, renderQueue, navigateInternal, setOnlineState, scheduleRetry,
    openPin, handleServerStop,
  } = deps;
  let flushing = false;
  let backoffIdx = 0;

  const schedule = (opts) => {
    const step = scheduleRetry(backoffIdx, opts);
    backoffIdx = step;
  };

  /**
   * The server never accepts a discarded key again: the open form gets a new key, and a sale that was
   * registered here after the discard is kept and sent in the next round under a new key.
   */
  const settleDiscarded = (idempotencyKey) => {
    // The answer of the sale on its way settles this key.
    if (inFlightKeys.has(idempotencyKey)) return;
    const soldAgain = loadQueue(storage, estId).entries.find(
      (i) => i.idempotencyKey === idempotencyKey && i.entry.state === "waiting",
    );
    removeByIdempotencyKey(storage, estId, idempotencyKey);
    const newKey = renewFormKey(form, state, idempotencyKey) || makeKey();
    if (!soldAgain) return;
    saveSale(storage, estId, soldAgain.operatorId, newKey, soldAgain.entry);
    schedule({ onlyIfIdle: true, bumpBackoff: false });
  };

  const handleDiscardOutcome = (item, outcome) => {
    if (outcome.kind === "registered") {
      removeByIdempotencyKey(storage, estId, item.idempotencyKey);
      if (outcome.data) state.sentReceipts.push(outcome.data);
      return { stop: false, registeredReceiptId: outcome.data?.receipt_id || null };
    }
    if (outcome.kind === "discarded") {
      settleDiscarded(item.idempotencyKey);
      return { stop: false };
    }
    if (outcome.kind === "refused") {
      // Never block the sales loop on a permanent discard refusal; return the entry to attention.
      saveSale(storage, estId, item.operatorId, item.idempotencyKey, {
        ...item.entry,
        state: "attention",
        error: outcome.key || item.entry.error || "pos.error.discard_other_operator",
        discard_reason: null,
      });
      ui.setQueueError(outcome.key, outcome.message);
      return { stop: false };
    }
    if (handleServerStop(outcome)) return { stop: true };
    setOnlineState(false);
    schedule({ onlyIfIdle: false, bumpBackoff: true });
    return { stop: true };
  };

  const runFlush = async () => {
    if (flushing) return;
    flushing = true;
    try {
      const ctx = await fetchPosContext(fetchFn, { estId, pageOperatorId, pageLocked: Boolean(meta.locked) });
      if (ctx.kind === "network" || ctx.kind === "retry") {
        setOnlineState(false);
        schedule({ onlyIfIdle: false, bumpBackoff: true });
        return;
      }
      if (ctx.kind === "operator_changed") {
        setOnlineState(true);
        state.rateLimited = false;
        openPin("pos.error.operator_changed", ctx.token);
        return;
      }
      if (ctx.kind === "locked") {
        setOnlineState(true);
        state.rateLimited = false;
        openPin("pos.error.pin_required", ctx.token);
        return;
      }
      if (handleServerStop(ctx)) return;

      state.sessionEnded = false;
      state.unitChanged = false;
      state.rateLimited = false;
      setOnlineState(true);
      backoffIdx = 0;
      applyContextIfMatching(ctx, pageOperatorId, state);
      // What the server refused before is over; only errors of this round stay on the screen.
      ui.setQueueError("");
      if (state.formStopShown) ui.showSaleError("");

      const openFormKey = form?.querySelector?.("input[name='idempotency_key']")?.value?.trim() || "";
      let openFormReceiptId = null;

      const discards = loadQueue(storage, estId).entries.filter(
        (i) => i.entry.state === "discarding" && (i.operatorId === pageOperatorId || meta.can_manage),
      );
      for (const item of discards) {
        const res = await sendDiscardRequest({ fetchFn, estId, pageOperatorId, state, item });
        const handled = handleDiscardOutcome(item, res);
        if (handled.registeredReceiptId && openFormKey === item.idempotencyKey) {
          openFormReceiptId = handled.registeredReceiptId;
        }
        if (handled.stop) return;
      }

      const queue = loadQueue(storage, estId).entries.filter(
        (i) => i.entry.state === "waiting" && i.operatorId === pageOperatorId,
      );
      for (const item of queue) {
        if (inFlightKeys.has(item.idempotencyKey)) continue;
        inFlightKeys.add(item.idempotencyKey);
        const extra = item.entry.offline ? { sold_at: item.entry.sold_at } : {};
        const outcome = await sendSaleRequest({
          fetchFn, estId, pageOperatorId, state,
          fields: item.entry.fields, idempotencyKey: item.idempotencyKey,
          operatorId: item.operatorId, extra,
        });
        inFlightKeys.delete(item.idempotencyKey);

        if (outcome.kind === "registered") {
          removeByIdempotencyKey(storage, estId, item.idempotencyKey);
          state.sentReceipts.push(outcome.data);
          if (openFormKey && item.idempotencyKey === openFormKey) {
            openFormReceiptId = outcome.data.receipt_id;
          }
          continue;
        }
        if (outcome.kind === "discarded") {
          settleDiscarded(item.idempotencyKey);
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
        if (handleServerStop(outcome)) break;
        setOnlineState(false);
        schedule({ onlyIfIdle: false, bumpBackoff: true });
        break;
      }

      if (openFormReceiptId) {
        resetForm();
        navigateInternal(`/dashboard/pos/receipts/${encodeURIComponent(openFormReceiptId)}`);
      }
    } finally {
      renderQueue();
      flushing = false;
    }
  };

  const flushQueue = async () => {
    if (typeof navigator !== "undefined" && navigator.locks?.request) {
      return navigator.locks.request(`qrc-pos-flush-${estId}`, { ifAvailable: true }, (lock) => {
        if (!lock) {
          schedule({ onlyIfIdle: true, bumpBackoff: false });
          return;
        }
        return runFlush();
      });
    }
    return runFlush();
  };

  return { flushQueue, handleDiscardOutcome, schedule };
}
