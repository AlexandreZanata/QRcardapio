import { combineHalfPrice, validHalfCandidates } from "./storefront-cart.js";

const form = document.querySelector("[data-tables-staff-order-form]");
const catalogEl = document.getElementById("tables-staff-catalog");
if (form && catalogEl) {
  const catalog = JSON.parse(catalogEl.textContent || "{}");
  const productSelect = form.querySelector("[data-table-staff-product]");
  const qtyInput = form.querySelector("[data-table-staff-qty]");
  const halfWrap = form.querySelector("[data-table-staff-half-wrap]");
  const halfSelect = form.querySelector("[data-table-staff-half]");
  const addonsBox = form.querySelector("[data-table-staff-addons]");
  const totalOut = form.querySelector("[data-table-staff-total]");
  const wholeLabel = form.getAttribute("data-whole-label") || "Inteira";
  const locale = catalog.locale || "pt-BR";
  const halfRule = catalog.half_and_half_pricing || "highest";

  const money = (centavos) => {
    const safe = Math.max(0, Math.trunc(Number(centavos) || 0));
    const whole = Math.floor(safe / 100);
    const frac = String(safe % 100).padStart(2, "0");
    if (locale === "en") return `R$ ${whole}.${frac}`;
    return `R$ ${whole},${frac}`;
  };

  const productIndex = new Map();
  for (const cat of catalog.categories || []) {
    for (const prod of cat.products || []) {
      productIndex.set(prod.id, { product: prod, categoryProducts: cat.products || [] });
    }
  }

  const splitVal = (raw) => {
    const idx = (raw || "").indexOf(":");
    if (idx === -1) return { productId: raw || "", variationId: null };
    return { productId: raw.slice(0, idx), variationId: raw.slice(idx + 1) || null };
  };

  let lastProductVal = "";
  const syncHalfOptions = (entry, selectedVar) => {
    if (!halfWrap || !halfSelect) return;
    const prev = halfSelect.value;
    const firstWhole = selectedVar ? selectedVar.price_centavos : entry.product.price_centavos;
    const candidates = validHalfCandidates(entry.product, selectedVar, entry.categoryProducts);
    halfSelect.replaceChildren();
    const wholeOpt = document.createElement("option");
    wholeOpt.value = "";
    wholeOpt.textContent = `${wholeLabel} · ${money(firstWhole)}`;
    halfSelect.append(wholeOpt);
    for (const c of candidates) {
      const secondWhole = c.variation ? c.variation.price_centavos : c.product.price_centavos;
      const combined = combineHalfPrice(halfRule, firstWhole, secondWhole);
      const opt = document.createElement("option");
      opt.value = c.variation ? `${c.product.id}:${c.variation.id}` : c.product.id;
      opt.dataset.combinedPrice = String(combined);
      opt.textContent = `${c.product.name} · ${money(combined)}`;
      halfSelect.append(opt);
    }
    const stillValid = Array.from(halfSelect.options).some((o) => o.value === prev);
    halfSelect.value = stillValid ? prev : "";
    halfWrap.hidden = candidates.length === 0;
  };

  const syncAddons = (selectedOpt) => {
    if (!addonsBox) return;
    const groups = new Set((selectedOpt?.dataset?.addonGroups || "").split(" ").filter(Boolean));
    addonsBox.hidden = groups.size === 0;
    if (groups.size > 0 && !addonsBox.dataset.shown) {
      addonsBox.open = true;
      addonsBox.dataset.shown = "1";
    } else if (groups.size === 0) {
      delete addonsBox.dataset.shown;
    }
    for (const fs of addonsBox.querySelectorAll("[data-table-addon-group]")) {
      const show = groups.has(fs.dataset.tableAddonGroup);
      fs.hidden = !show;
      if (!show) {
        for (const input of fs.querySelectorAll("input")) {
          if (input.type === "checkbox") input.checked = false;
          else if (input.type === "number") input.value = "0";
        }
      }
    }
  };

  const update = () => {
    if (!productSelect) return;
    const opt = productSelect.selectedOptions?.[0];
    const currentVal = productSelect.value;
    const { productId, variationId } = splitVal(currentVal);
    const entry = productIndex.get(productId);
    const selectedVar = entry && variationId
      ? (entry.product.variations || []).find((v) => v.id === variationId) || null
      : null;

    if (currentVal !== lastProductVal) {
      lastProductVal = currentVal;
      syncAddons(opt);
      if (entry) syncHalfOptions(entry, selectedVar);
    }

    let unitBase = Number(opt?.dataset?.priceCentavos) || 0;
    const halfOpt = halfSelect && !halfWrap?.hidden ? halfSelect.selectedOptions?.[0] : null;
    if (halfOpt && halfOpt.value && halfOpt.dataset.combinedPrice) {
      unitBase = Number(halfOpt.dataset.combinedPrice) || unitBase;
    }
    let addonSum = 0;
    if (addonsBox) {
      for (const input of addonsBox.querySelectorAll("input")) {
        const fs = input.closest("[data-table-addon-group]");
        if (fs?.hidden) continue;
        const price = Number(input.dataset.priceCentavos) || 0;
        if (input.type === "checkbox" && input.checked) addonSum += price;
        if (input.type === "number") {
          const q = Math.max(0, Math.trunc(Number(input.value) || 0));
          addonSum += price * q;
        }
      }
    }
    const qty = Math.max(1, Math.trunc(Number(qtyInput?.value) || 1));
    if (totalOut) {
      totalOut.hidden = false;
      totalOut.textContent = money((unitBase + addonSum) * qty);
    }
  };

  form.addEventListener("input", update);
  form.addEventListener("change", update);
  update();
}
