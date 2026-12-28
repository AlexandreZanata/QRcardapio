// Strict client-side sale validation before writing to the offline queue or sending.
import { parseStrictAmount, parseStrictOptionalAmount, validateDiscount } from "./pos-money.js";

const MAX_LINES = 50;
const MAX_QTY = 99;

/**
 * Validates every rule the server checks when offline.
 * Returns `{ ok: true, totalCentavos, subtotalCentavos, discountCentavos, changeCentavos, needsApproval }`
 * or `{ ok: false, errorKey }`.
 */
export function validateSaleForm(form, { operatorId, thresholdBps, isOnline, canSelfApprove }) {
  if (!operatorId) return { ok: false, errorKey: "pos.error.operator_required" };
  const sessionId = form.querySelector("select[name='cash_session_id']")?.value?.trim() || "";
  if (!sessionId) return { ok: false, errorKey: "pos.error.session_not_open" };

  const rows = Array.from(form.querySelectorAll("[data-pos-line]"));
  if (rows.length > MAX_LINES) return { ok: false, errorKey: "pos.error.too_many_lines" };

  let subtotal = 0;
  let lineDiscount = 0;
  let productCount = 0;

  for (const row of rows) {
    const prodSel = row.querySelector("[data-pos-product]");
    const prodVal = prodSel?.value?.trim() || "";
    if (!prodVal) continue;
    productCount += 1;

    const qtyRaw = String(row.querySelector("[data-pos-qty]")?.value ?? "").trim();
    if (!/^\d+$/.test(qtyRaw)) return { ok: false, errorKey: "pos.error.invalid_quantity" };
    const qty = Number(qtyRaw);
    if (!Number.isInteger(qty) || qty < 1 || qty > MAX_QTY) {
      return { ok: false, errorKey: "pos.error.invalid_quantity" };
    }

    const opt = prodSel?.selectedOptions?.[0];
    let unitPrice = Math.max(0, Math.trunc(Number(opt?.dataset?.posPrice) || 0));
    const halfSel = row.querySelector("[data-pos-half]");
    const halfWrap = row.querySelector("[data-pos-half-wrap]");
    if (halfSel && halfSel.value && !halfWrap?.hidden) {
      const halfOpt = halfSel.selectedOptions?.[0];
      const combined = halfOpt?.dataset?.posCombinedPrice;
      if (combined === undefined || combined === "") {
        return { ok: false, errorKey: "pos.error.invalid_half" };
      }
      unitPrice = Math.max(0, Math.trunc(Number(combined) || 0));
    }

    // Check every visible add-on group's min and max selection limits.
    for (const group of row.querySelectorAll("[data-pos-group]")) {
      if (group.hidden) continue;
      const minSel = Math.max(0, Number(group.dataset.minSelect) || 0);
      const maxSel = Math.max(0, Number(group.dataset.maxSelect) || 999);
      let checked = 0;
      for (const box of group.querySelectorAll("[name='addon']:checked")) {
        checked += 1;
        unitPrice += Math.max(0, Math.trunc(Number(box.dataset.posPrice) || 0));
      }
      if (checked < minSel || checked > maxSel) {
        return { ok: false, errorKey: "pos.error.invalid_addons" };
      }
    }

    const gross = unitPrice * qty;
    const dKind = row.querySelector("[data-pos-line-disc-kind]")?.value || "none";
    const dVal = row.querySelector("[data-pos-line-disc-val]")?.value || "";
    const discRes = validateDiscount(gross, dKind, dVal);
    if (!discRes.ok) return discRes;

    subtotal += gross;
    lineDiscount += discRes.amount;
  }

  if (productCount === 0) return { ok: false, errorKey: "pos.error.empty_sale" };

  const afterLines = Math.max(0, subtotal - lineDiscount);
  const ordKind = form.querySelector("[data-pos-order-disc-kind]")?.value || "none";
  const ordVal = form.querySelector("[data-pos-order-disc-val]")?.value || "";
  const ordRes = validateDiscount(afterLines, ordKind, ordVal);
  if (!ordRes.ok) return ordRes;

  const totalDiscount = lineDiscount + ordRes.amount;
  const total = afterLines - ordRes.amount;
  const needsApproval =
    subtotal > 0 &&
    totalDiscount > 0 &&
    (totalDiscount >= subtotal || totalDiscount * 10000 > subtotal * Math.max(0, thresholdBps));

  // Offline discounts above threshold or 100% are blocked for EVERY role.
  if (needsApproval && (!isOnline || !canSelfApprove)) {
    const hasApprover = Boolean(
      form.querySelector("[name='approver_email']")?.value?.trim() &&
      form.querySelector("[name='approver_password']")?.value,
    );
    if (!isOnline || !hasApprover) {
      return {
        ok: false,
        errorKey: isOnline
          ? "pos.error.discount_approval_required"
          : "pos.offline.discount_blocked",
      };
    }
  }

  const cashRaw = form.querySelector("[data-pos-cash-amt]")?.value || "";
  const cashGivenRaw = form.querySelector("[data-pos-cash-given]")?.value || "";
  const pixRaw = form.querySelector("[data-pos-pix-amt]")?.value || "";
  const cardRaw = form.querySelector("[data-pos-card-amt]")?.value || "";

  const cashAmt = parseStrictOptionalAmount(cashRaw);
  const pixAmt = parseStrictOptionalAmount(pixRaw);
  const cardAmt = parseStrictOptionalAmount(cardRaw);
  if (cashAmt === null || pixAmt === null || cardAmt === null) {
    return { ok: false, errorKey: "pos.error.invalid_amount" };
  }

  let cashGiven = cashAmt;
  if (cashAmt > 0 && String(cashGivenRaw).trim() !== "") {
    const parsedGiven = parseStrictAmount(cashGivenRaw);
    if (parsedGiven === null) return { ok: false, errorKey: "pos.error.invalid_amount" };
    if (parsedGiven < cashAmt) return { ok: false, errorKey: "pos.error.insufficient_cash_tendered" };
    cashGiven = parsedGiven;
  }

  if (cashAmt + pixAmt + cardAmt !== total) {
    return { ok: false, errorKey: "pos.error.tender_mismatch" };
  }

  return {
    ok: true,
    subtotalCentavos: subtotal,
    discountCentavos: totalDiscount,
    totalCentavos: total,
    changeCentavos: Math.max(0, cashGiven - cashAmt),
    needsApproval,
  };
}
