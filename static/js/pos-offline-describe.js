// Pure readable descriptions and current-price lookup for queued QR POS sales.
import { applyDiscount, parseStrictOptionalAmount } from "./pos-money.js";
import { combineHalfPrice } from "./storefront-cart.js";

function splitProductValue(raw) {
  const idx = (raw || "").indexOf(":");
  if (idx === -1) return { productId: raw || "", variationId: null };
  return { productId: raw.slice(0, idx), variationId: raw.slice(idx + 1) || null };
}

function parseEntryLines(fields) {
  const lines = [];
  for (const [k, v] of fields) {
    if (k === "product_id") {
      lines.push({ product_id: v, half: "", qty: 1, addons: [], dk: "none", dv: "" });
    } else if (lines.length > 0) {
      const cur = lines[lines.length - 1];
      if (k === "half_product_id") cur.half = v;
      else if (k === "quantity") cur.qty = Math.max(1, Math.trunc(Number(v) || 1));
      else if (k === "addon") cur.addons.push(v);
      else if (k === "line_discount_kind") cur.dk = v;
      else if (k === "line_discount_value") cur.dv = v;
    }
  }
  return lines.filter((l) => l.product_id);
}

/** Clock time of the sale, with the day when it is not today in the time zone of the establishment. */
function formatSoldTime(iso, locale, zone, now) {
  if (!iso) return "";
  const timeZone = zone || "America/Sao_Paulo";
  try {
    const soldAt = new Date(iso);
    const day = new Intl.DateTimeFormat("en-CA", { timeZone, dateStyle: "short" });
    const date = day.format(soldAt) === day.format(now) ? {} : { day: "2-digit", month: "short" };
    return new Intl.DateTimeFormat(locale || "pt-BR", {
      timeZone,
      ...date,
      hour: "2-digit",
      minute: "2-digit",
    }).format(soldAt);
  } catch {
    return iso;
  }
}

/** Builds a lookup map from `#pos-catalog-data` and DOM add-on inputs for readable queue summaries. */
export function buildCatalogLookup(catalog, form) {
  const products = new Map();
  for (const cat of catalog?.categories || []) {
    for (const prod of cat.products || []) {
      products.set(prod.id, prod);
    }
  }
  const addons = new Map();
  if (form?.querySelectorAll) {
    for (const input of form.querySelectorAll("[name='addon']")) {
      if (!input.value || addons.has(input.value)) continue;
      addons.set(input.value, Math.max(0, Math.trunc(Number(input.dataset?.posPrice) || 0)));
    }
  }
  return {
    products,
    addons,
    halfRule: catalog?.half_and_half_pricing || "highest",
  };
}

function resolveProduct(lookup, raw) {
  const { productId, variationId } = splitProductValue(raw);
  const prod = lookup?.products?.get(productId);
  if (!prod) return null;
  if (variationId) {
    const variation = (prod.variations || []).find((v) => v.id === variationId);
    if (!variation) return null;
    return { name: `${prod.name} (${variation.name})`, price: variation.price_centavos };
  }
  return { name: prod.name, price: prod.price_centavos };
}

/** Produces readable items, time, payment summary, and current catalog total (when known) for a queued sale. */
export function describeSaleEntry(item, lookup, { t, fmt, locale, timeZone, now = new Date() }) {
  const fields = item.entry.fields || [];
  const rawLines = parseEntryLines(fields);
  const itemLabels = [];
  let canPrice = rawLines.length > 0;
  let subtotal = 0;
  let lineDisc = 0;

  for (const line of rawLines) {
    const first = resolveProduct(lookup, line.product_id);
    let label = first ? first.name : t("pos.offline.unknown_item");
    let unitPrice = first ? first.price : null;
    if (!first) canPrice = false;

    if (line.half) {
      const second = resolveProduct(lookup, line.half);
      label = `${label} / ${second ? second.name : t("pos.offline.unknown_item")}`;
      if (first && second) {
        unitPrice = combineHalfPrice(lookup.halfRule, first.price, second.price);
      } else {
        canPrice = false;
      }
    }
    for (const addonId of line.addons) {
      if (lookup?.addons?.has(addonId) && unitPrice !== null) {
        unitPrice += lookup.addons.get(addonId);
      } else {
        canPrice = false;
      }
    }
    if (canPrice && unitPrice !== null) {
      const gross = unitPrice * line.qty;
      subtotal += gross;
      lineDisc += applyDiscount(gross, line.dk, line.dv);
    }
    itemLabels.push(`${line.qty}x ${label}`);
  }

  let currentTotal = null;
  if (canPrice) {
    let ordKind = "none";
    let ordVal = "";
    for (const [k, v] of fields) {
      if (k === "order_discount_kind") ordKind = v;
      else if (k === "order_discount_value") ordVal = v;
    }
    const afterLines = Math.max(0, subtotal - lineDisc);
    currentTotal = Math.max(0, afterLines - applyDiscount(afterLines, ordKind, ordVal));
  }

  const tenderParts = [];
  for (const [field, key] of [
    ["cash_amount", "pos.method.cash"],
    ["pix_amount", "pos.method.pix"],
    ["card_amount", "pos.method.card"],
  ]) {
    const pair = fields.find(([k]) => k === field);
    const raw = (pair?.[1] || "").trim();
    const amount = parseStrictOptionalAmount(raw);
    if (amount === 0) continue;
    tenderParts.push(`${t(key)} ${amount === null ? raw : fmt(amount)}`);
  }

  return {
    items: itemLabels,
    soldTime: formatSoldTime(item.entry.sold_at, locale, timeZone, now),
    paidText: tenderParts.join(" · "),
    currentTotal,
    oldTotalText: fmt(item.entry.total),
    newTotalText: currentTotal !== null ? fmt(currentTotal) : "",
  };
}
