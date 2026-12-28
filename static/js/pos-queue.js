// Versioned localStorage queue for QR POS offline sales.
// Stores ONLY allow-listed field pairs, amounts, and timestamps: no names, e-mails, CSRF, or reasons.

export const QUEUE_PREFIX = "qrc:pos:";
export const QUEUE_VERSION = 1;
export const MAX_QUEUE_SALES = 200;

export const ALLOWED_FIELDS = new Set([
  "cash_session_id",
  "product_id",
  "half_product_id",
  "quantity",
  "addon",
  "line_discount_kind",
  "line_discount_value",
  "order_discount_kind",
  "order_discount_value",
  "cash_amount",
  "cash_tendered",
  "pix_amount",
  "card_amount",
  "complete_now",
]);

const VALID_STATES = new Set(["waiting", "attention", "discarding"]);
const VALID_DISCARD_REASONS = new Set(["not_paid", "registered_again", "typing_error", "other"]);

export function makeKey() {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

export function estPrefix(estId) {
  return `${QUEUE_PREFIX}${QUEUE_VERSION}:${estId}:`;
}

export function saleStorageKey(estId, operatorId, idempotencyKey) {
  return `${estPrefix(estId)}${operatorId}:${idempotencyKey}`;
}

export function sanitizeFields(pairs) {
  const out = [];
  for (const pair of pairs) {
    if (!Array.isArray(pair) || pair.length !== 2) continue;
    const name = String(pair[0]);
    if (!ALLOWED_FIELDS.has(name)) continue;
    out.push([name, String(pair[1] ?? "")]);
  }
  return out;
}

function isValidEntry(obj) {
  if (!obj || typeof obj !== "object") return false;
  if (obj.v !== QUEUE_VERSION) return false;
  if (!Number.isInteger(obj.n) || obj.n < 1) return false;
  if (!Number.isInteger(obj.total) || obj.total < 0) return false;
  if (typeof obj.sold_at !== "string" || !obj.sold_at) return false;
  if (!VALID_STATES.has(obj.state)) return false;
  if (!Array.isArray(obj.fields)) return false;
  for (const pair of obj.fields) {
    if (!Array.isArray(pair) || pair.length !== 2) return false;
    if (typeof pair[0] !== "string" || typeof pair[1] !== "string") return false;
    if (!ALLOWED_FIELDS.has(pair[0])) return false;
  }
  if (obj.discard_reason !== null && obj.discard_reason !== undefined) {
    if (!VALID_DISCARD_REASONS.has(obj.discard_reason)) return false;
  }
  return true;
}

function parseKeyMeta(storageKey, estId) {
  const prefix = estPrefix(estId);
  if (!storageKey.startsWith(prefix)) return null;
  const rest = storageKey.slice(prefix.length);
  const idx = rest.indexOf(":");
  if (idx <= 0 || idx === rest.length - 1) return null;
  return {
    operatorId: rest.slice(0, idx),
    idempotencyKey: rest.slice(idx + 1),
  };
}

/** Reads all queued entries for `estId` and counts unknown/corrupt `qrc:pos:*` keys without deleting them. */
export function loadQueue(storage, estId) {
  const entries = [];
  const unknownKeys = [];
  if (!storage) return { entries, unknownCount: 0, unknownKeys, storageAvailable: false };

  let keys;
  try {
    keys = [];
    for (let i = 0; i < storage.length; i += 1) {
      const k = storage.key(i);
      if (k && k.startsWith(QUEUE_PREFIX)) keys.push(k);
    }
  } catch {
    return { entries, unknownCount: 0, unknownKeys, storageAvailable: false };
  }

  const versionPrefix = `${QUEUE_PREFIX}${QUEUE_VERSION}:`;
  const unitPrefix = estPrefix(estId);

  for (const key of keys) {
    if (!key.startsWith(versionPrefix)) {
      unknownKeys.push(key);
      continue;
    }
    if (!key.startsWith(unitPrefix)) continue;

    const meta = parseKeyMeta(key, estId);
    if (!meta) {
      unknownKeys.push(key);
      continue;
    }
    let raw;
    try {
      raw = storage.getItem(key);
    } catch {
      return { entries, unknownCount: unknownKeys.length, unknownKeys, storageAvailable: false };
    }
    let parsed;
    try {
      parsed = JSON.parse(raw);
    } catch {
      unknownKeys.push(key);
      continue;
    }
    if (!isValidEntry(parsed)) {
      unknownKeys.push(key);
      continue;
    }
    entries.push({
      storageKey: key,
      operatorId: meta.operatorId,
      idempotencyKey: meta.idempotencyKey,
      entry: parsed,
    });
  }

  entries.sort((a, b) => a.entry.n - b.entry.n || a.entry.sold_at.localeCompare(b.entry.sold_at));
  return { entries, unknownCount: unknownKeys.length, unknownKeys, storageAvailable: true };
}

export function nextSeq(entries) {
  let max = 0;
  for (const item of entries) {
    if (item.entry.n > max) max = item.entry.n;
  }
  return max + 1;
}

export function saveSale(storage, estId, operatorId, idempotencyKey, entry) {
  if (!storage) return { ok: false, reason: "storage" };
  const targetKey = saleStorageKey(estId, operatorId, idempotencyKey);
  const current = loadQueue(storage, estId);
  if (!current.storageAvailable) return { ok: false, reason: "storage" };
  const replacing = current.entries.some((item) => item.storageKey === targetKey);
  if (!replacing && current.entries.length >= MAX_QUEUE_SALES) {
    return { ok: false, reason: "limit" };
  }
  const payload = {
    v: QUEUE_VERSION,
    n: entry.n,
    fields: sanitizeFields(entry.fields),
    total: entry.total,
    sold_at: entry.sold_at,
    offline: Boolean(entry.offline),
    state: entry.state || "waiting",
    error: entry.error || null,
    receipt_id: entry.receipt_id || null,
    discard_reason: entry.discard_reason || null,
  };
  try {
    storage.setItem(targetKey, JSON.stringify(payload));
    return { ok: true, storageKey: targetKey, entry: payload };
  } catch {
    return { ok: false, reason: "storage" };
  }
}

export function removeSale(storage, storageKey) {
  if (!storage) return;
  try {
    storage.removeItem(storageKey);
  } catch {
    // Nothing to recover if storage became unavailable.
  }
}

export function fieldValue(fields, name) {
  for (const [k, v] of fields) {
    if (k === name) return v;
  }
  return "";
}

export function entriesForSession(entries, sessionId) {
  return entries.filter((item) => fieldValue(item.entry.fields, "cash_session_id") === sessionId);
}
