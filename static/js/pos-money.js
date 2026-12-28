// Integer-centavo amount and discount parsers matching src/domain/pos/amounts.rs.

export const MAX_TYPED_CENTAVOS = 99999999;

/** Lenient parser for live previews: returns 0 for text the server would refuse. */
export function parseHundredths(raw) {
  const parsed = parseStrictAmount(String(raw ?? "").replace(/\s*%$/, ""));
  return parsed === null ? 0 : parsed;
}

/** Strict reais parser (`12`, `12,50`, `1.250,00`, `R$ 19,90`). Returns null when invalid or blank. */
export function parseStrictAmount(raw) {
  const cleaned = String(raw ?? "")
    .trim()
    .replace(/^[Rr]\$/, "")
    .trim();
  if (!cleaned || cleaned.startsWith("-")) return null;
  if (!/^[0-9.,]+$/.test(cleaned)) return null;

  const lastComma = cleaned.lastIndexOf(",");
  const lastDot = cleaned.lastIndexOf(".");
  let decimalPos = -1;

  if (lastComma !== -1 && lastDot !== -1) {
    const sep = Math.max(lastComma, lastDot);
    if (cleaned.length - sep - 1 > 2) return null;
    decimalPos = sep;
  } else if (lastComma !== -1) {
    const fracLen = cleaned.length - lastComma - 1;
    const count = cleaned.split(",").length - 1;
    if (count === 1 && fracLen >= 1 && fracLen <= 2) decimalPos = lastComma;
    else return null;
  } else if (lastDot !== -1) {
    const fracLen = cleaned.length - lastDot - 1;
    const count = cleaned.split(".").length - 1;
    if (count === 1 && fracLen >= 1 && fracLen <= 2) decimalPos = lastDot;
    else return null;
  }

  const intRaw = decimalPos === -1 ? cleaned : cleaned.slice(0, decimalPos);
  const fracRaw = decimalPos === -1 ? "" : cleaned.slice(decimalPos + 1);
  const intDigits = intRaw.replace(/[.,]/g, "");
  if (!intDigits || !/^\d+$/.test(intDigits) || fracRaw.length > 2 || !/^\d*$/.test(fracRaw)) {
    return null;
  }

  const whole = Number(intDigits);
  const cents = fracRaw.length === 0 ? 0 : Number(fracRaw.padEnd(2, "0"));
  if (!Number.isSafeInteger(whole) || !Number.isSafeInteger(cents)) return null;
  const total = whole * 100 + cents;
  if (!Number.isSafeInteger(total) || total > MAX_TYPED_CENTAVOS) return null;
  return total;
}

/** Blank counts as 0; invalid non-blank text returns null. */
export function parseStrictOptionalAmount(raw) {
  if (!String(raw ?? "").trim()) return 0;
  return parseStrictAmount(raw);
}

/** Strict percentage parser (`10`, `12,5`, `12,5%`) to basis points (0..=10000). */
export function parseStrictPercent(raw) {
  const trimmed = String(raw ?? "").trim().replace(/%+$/, "").trim();
  if (!trimmed) return null;
  const bps = parseStrictAmount(trimmed);
  if (bps === null || bps > 10000) return null;
  return bps;
}

/** Lenient discount calculation for live totals preview (clamps to base / 100%). */
export function applyDiscount(base, kind, val) {
  const n = parseHundredths(val);
  if (kind === "fixed") return Math.min(base, n);
  if (kind === "percent") {
    const bps = Math.min(10000, n);
    return Math.floor((base * bps + 5000) / 10000);
  }
  return 0;
}

/** Strict discount validation matching server rules. */
export function validateDiscount(base, kind, val) {
  const k = String(kind ?? "none").trim();
  const raw = String(val ?? "").trim();
  if (!k || k === "none") return { ok: true, amount: 0 };
  if (k === "fixed") {
    const amount = parseStrictOptionalAmount(raw);
    if (amount === null) return { ok: false, errorKey: "pos.error.invalid_discount" };
    if (amount > base) return { ok: false, errorKey: "pos.error.discount_exceeds_total" };
    return { ok: true, amount };
  }
  if (k === "percent") {
    if (!raw) return { ok: true, amount: 0 };
    const bps = parseStrictPercent(raw);
    if (bps === null) return { ok: false, errorKey: "pos.error.invalid_discount" };
    return { ok: true, amount: Math.floor((base * bps + 5000) / 10000) };
  }
  return { ok: false, errorKey: "pos.error.invalid_discount" };
}
