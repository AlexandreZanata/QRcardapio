// Progressive enhancement for QR POS counter screen (100% functional without JS).
(() => {
  const form = document.querySelector("[data-pos-sale-form]");
  if (!form) return;

  const linesWrap = form.querySelector("[data-pos-lines]");
  const addBtn = form.querySelector("[data-pos-add-line]");
  const previewBox = form.querySelector("[data-pos-preview]");
  const totalOut = form.querySelector("[data-pos-total-out]");
  const changeOut = form.querySelector("[data-pos-change-out]");

  const fmt = (centavos) =>
    window.QRI18n.formatPriceCentavos(centavos, window.QRI18n.getActiveLocale());

  // Text in reais to integer centavos, as the server reads it. A percentage uses the same rule
  // and becomes basis points. Text the server would refuse counts as zero in the preview.
  const parseHundredths = (raw) => {
    const text = (raw || "").trim().replace(/^R\$\s*/i, "").replace(/\s*%$/, "");
    const match =
      /^(\d{1,3}(?:\.\d{3})+|\d+),(\d{1,2})$/.exec(text) ||
      /^(\d{1,3}(?:,\d{3})+|\d+)\.(\d{1,2})$/.exec(text) ||
      /^(\d+)()$/.exec(text);
    if (!match) return 0;
    const hundredths = Number(match[1].replace(/[.,]/g, "")) * 100 + Number(match[2].padEnd(2, "0"));
    return Number.isSafeInteger(hundredths) ? hundredths : 0;
  };

  const applyDiscount = (base, kind, val) => {
    const n = parseHundredths(val);
    if (kind === "fixed") return Math.min(base, n);
    if (kind === "percent") {
      const bps = Math.min(10000, n);
      return Math.floor((base * bps + 5000) / 10000);
    }
    return 0;
  };

  // Shows only the add-on groups of the chosen product. A hidden choice is never sent.
  const syncAddons = (row) => {
    const box = row.querySelector("[data-pos-addons]");
    if (!box) return;
    const option = row.querySelector("[data-pos-product]")?.selectedOptions?.[0];
    const groups = new Set((option?.dataset?.posGroups || "").split(" ").filter(Boolean));
    box.hidden = groups.size === 0;
    if (groups.size > 0 && !box.dataset.posShown) box.open = true;
    if (groups.size > 0) box.dataset.posShown = "1";
    else delete box.dataset.posShown;
    for (const group of box.querySelectorAll("[data-pos-group]")) {
      group.hidden = !groups.has(group.dataset.posGroup);
      if (!group.hidden) continue;
      for (const input of group.querySelectorAll("input")) input.checked = false;
    }
  };

  const recalc = () => {
    let subtotal = 0;
    let lineDisc = 0;
    for (const row of form.querySelectorAll("[data-pos-line]")) {
      syncAddons(row);
      const sel = row.querySelector("[data-pos-product]");
      const qty = Math.max(0, Math.trunc(Number(row.querySelector("[data-pos-qty]")?.value) || 0));
      const opt = sel?.selectedOptions?.[0];
      let price = Math.max(0, Math.trunc(Number(opt?.dataset?.posPrice) || 0));
      for (const addon of row.querySelectorAll("[name='addon']:checked")) {
        price += Math.max(0, Math.trunc(Number(addon.dataset.posPrice) || 0));
      }
      const gross = price * qty;
      const dKind = row.querySelector("[data-pos-line-disc-kind]")?.value || "none";
      const dVal = row.querySelector("[data-pos-line-disc-val]")?.value;
      subtotal += gross;
      lineDisc += applyDiscount(gross, dKind, dVal);
    }
    const afterLines = Math.max(0, subtotal - lineDisc);
    const ordKind = form.querySelector("[data-pos-order-disc-kind]")?.value || "none";
    const ordVal = form.querySelector("[data-pos-order-disc-val]")?.value;
    const total = Math.max(0, afterLines - applyDiscount(afterLines, ordKind, ordVal));

    const cashAmt = parseHundredths(form.querySelector("[data-pos-cash-amt]")?.value);
    const cashGivenRaw = form.querySelector("[data-pos-cash-given]")?.value?.trim() || "";
    const cashGiven = cashGivenRaw === "" ? cashAmt : parseHundredths(cashGivenRaw);
    const change = Math.max(0, cashGiven - cashAmt);

    if (previewBox && totalOut && changeOut) {
      previewBox.hidden = false;
      totalOut.textContent = fmt(total);
      changeOut.textContent = fmt(change);
    }
  };

  if (addBtn && linesWrap) {
    addBtn.addEventListener("click", () => {
      const first = linesWrap.querySelector("[data-pos-line]");
      if (!first) return;
      const clone = first.cloneNode(true);
      const sel = clone.querySelector("[data-pos-product]");
      const qty = clone.querySelector("[data-pos-qty]");
      const dv = clone.querySelector("[data-pos-line-disc-val]");
      if (sel) {
        sel.required = false;
        sel.value = "";
      }
      if (qty) {
        qty.value = "1";
      }
      if (dv) dv.value = "";
      for (const addon of clone.querySelectorAll("[name='addon']")) addon.checked = false;
      linesWrap.appendChild(clone);
      recalc();
    });
  }

  form.addEventListener("input", recalc);
  form.addEventListener("change", recalc);
  window.addEventListener("qr:langchange", recalc);
  // i18n.js runs after this module and formats the amounts.
  document.addEventListener("DOMContentLoaded", recalc);
})();
