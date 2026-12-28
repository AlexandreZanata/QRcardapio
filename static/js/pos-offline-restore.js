// Counter sale form extraction, reset, and restoration from "Vendas para resolver".
import { fieldValue, loadQueue, makeKey, sanitizeFields } from "./pos-queue.js";

export const RELOAD_KEY_PREFIX = "qrc:pos:reload:";

export function extractFormPairs(form) {
  const pairs = [];
  for (const el of Array.from(form.elements || [])) {
    if (!el.name || el.disabled) continue;
    if ((el.type === "checkbox" || el.type === "radio") && !el.checked) continue;
    pairs.push([el.name, el.value]);
  }
  return pairs;
}

export function extractAllowedFields(form) {
  return sanitizeFields(extractFormPairs(form));
}

export function resetSaleFormKeepingDrawer(form, showSaleError, hideRestoreNotice) {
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
  hideRestoreNotice?.();
}

/**
 * Gives the open form a new key when the sale it holds was discarded, keeping everything typed.
 * The server never accepts the discarded key again. Returns the new key, or "" for another sale.
 */
export function renewFormKey(form, state, discardedKey) {
  const keyInput = form?.querySelector?.("input[name='idempotency_key']");
  if (!keyInput || keyInput.value.trim() !== discardedKey) return "";
  const newKey = makeKey();
  keyInput.value = newKey;
  if (state.priceChange?.idempotencyKey === discardedKey) {
    state.priceChange = { ...state.priceChange, idempotencyKey: newKey };
  }
  return newKey;
}

/**
 * Restores a queued sale into the counter form keeping the idempotency key and emptying tender fields.
 * Must run after `pos.js`'s DOMContentLoaded recalc and `i18n.js` so halves populate properly.
 */
export function applyEntryToForm(form, item, { showSaleError, showRestoreNotice } = {}) {
  const keyInput = form.querySelector("input[name='idempotency_key']");
  if (keyInput) keyInput.value = item.idempotencyKey;
  const sessionSel = form.querySelector("select[name='cash_session_id']");
  const wantedSession = fieldValue(item.entry.fields, "cash_session_id");
  if (sessionSel && wantedSession) sessionSel.value = wantedSession;

  const lines = [];
  for (const [k, v] of item.entry.fields) {
    if (k === "product_id") {
      lines.push({ product_id: v, half: "", qty: "1", addons: [], dk: "none", dv: "" });
    } else if (lines.length > 0) {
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
  let missingProduct = false;
  let missingHalf = false;

  if (linesWrap && addBtn) {
    while (linesWrap.querySelectorAll("[data-pos-line]").length < nonEmpty.length) {
      addBtn.click();
    }
    const rows = linesWrap.querySelectorAll("[data-pos-line]");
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
      if (halfSel && line.half) {
        halfSel.value = line.half;
        if (halfSel.value !== line.half) missingHalf = true;
      }
      const addonSet = new Set(line.addons);
      for (const box of row.querySelectorAll("[name='addon']")) {
        box.checked = addonSet.has(box.value);
      }
    });
  }

  // Restore order-level discount and complete_now choice before recalculating totals.
  const ordKindSel = form.querySelector("[data-pos-order-disc-kind]");
  const ordKind = fieldValue(item.entry.fields, "order_discount_kind");
  if (ordKindSel && ordKind) ordKindSel.value = ordKind;
  const ordValInput = form.querySelector("[data-pos-order-disc-val]");
  const ordVal = fieldValue(item.entry.fields, "order_discount_value");
  if (ordValInput) ordValInput.value = ordVal;
  const modeSel = form.querySelector("select[name='complete_now']");
  const completeNow = fieldValue(item.entry.fields, "complete_now");
  if (modeSel && completeNow) modeSel.value = completeNow;

  // Tenders MUST stay empty when re-registering with the current price.
  for (const sel of ["[data-pos-cash-amt]", "[data-pos-cash-given]", "[data-pos-pix-amt]", "[data-pos-card-amt]"]) {
    const input = form.querySelector(sel);
    if (input) input.value = "";
  }
  form.dispatchEvent(new Event("input", { bubbles: true }));

  if (missingProduct) showSaleError?.("pos.offline.product_missing");
  else if (missingHalf) showSaleError?.("pos.offline.half_missing");
  showRestoreNotice?.();

  // Scroll to the form and focus the first payment field so the cashier sees the restored sale immediately.
  form.scrollIntoView?.({ block: "start" });
  const focusTarget = form.querySelector("[data-pos-cash-amt]") || form.querySelector("[data-pos-pix-amt]");
  focusTarget?.focus?.();
}

export function restoreFromSessionPointer(form, sessionStore, storage, estId, callbacks) {
  if (!form || !sessionStore) return null;
  try {
    const pointer = sessionStore.getItem(RELOAD_KEY_PREFIX + estId);
    if (!pointer) return null;
    sessionStore.removeItem(RELOAD_KEY_PREFIX + estId);
    const loaded = loadQueue(storage, estId);
    const found = loaded.entries.find((i) => i.storageKey === pointer);
    if (!found) return null;
    applyEntryToForm(form, found, callbacks);
    return found;
  } catch {
    return null;
  }
}
