// Browser tests for QR POS offline queue, validation, allow-list storage, and answer matrix.
// Usage: node pos_offline.mjs <static/js>
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const load = (name) => import(pathToFileURL(join(process.argv[2], name)).href);

const queue = await load("pos-queue.js");
const money = await load("pos-money.js");
const { validateSaleForm } = await load("pos-offline-validate.js");
const { initOfflinePos } = await load("pos-offline.js");

class MemStorage {
  constructor() { this.map = new Map(); this.failSet = false; }
  get length() { return this.map.size; }
  key(i) { return Array.from(this.map.keys())[i] ?? null; }
  getItem(k) { return this.map.has(k) ? this.map.get(k) : null; }
  setItem(k, v) {
    if (this.failSet) throw new Error("quota");
    this.map.set(k, String(v));
  }
  removeItem(k) { this.map.delete(k); }
}

// 1. Strict money parser matches server rules.
assert.equal(money.parseStrictAmount("12,50"), 1250);
assert.equal(money.parseStrictAmount("R$ 1.250,00"), 125000);
assert.equal(money.parseStrictAmount("1.250"), null);
assert.equal(money.parseStrictAmount("1,234"), null);
assert.equal(money.parseStrictAmount("-5"), null);
assert.equal(money.parseStrictPercent("12,5%"), 1250);
assert.equal(money.parseStrictPercent("100,01"), null);

// 2. Allow-list sanitization keeps halves & add-ons in document order and drops secrets/names.
const cleaned = queue.sanitizeFields([
  ["_csrf", "secret-csrf"],
  ["approver_email", "boss@example.test"],
  ["approver_password", "pw123"],
  ["discount_reason", "cliente vip"],
  ["cash_session_id", "s1"],
  ["product_id", "pizza1:g"],
  ["half_product_id", "pizza2:g"],
  ["quantity", "1"],
  ["addon", "borda"],
  ["cash_amount", "40"],
]);
assert.deepEqual(cleaned, [
  ["cash_session_id", "s1"],
  ["product_id", "pizza1:g"],
  ["half_product_id", "pizza2:g"],
  ["quantity", "1"],
  ["addon", "borda"],
  ["cash_amount", "40"],
]);

// 3. Unknown version & corrupt JSON are counted and preserved without deletion.
const mem = new MemStorage();
mem.setItem("qrc:pos:2:est1:op1:future", JSON.stringify({ v: 2 }));
mem.setItem("qrc:pos:1:est1:op1:broken", "{not-json");
mem.setItem("qrc:pos:1:est2:op2:other-unit", JSON.stringify({
  v: 1, n: 1, fields: [["cash_session_id", "sx"]], total: 500, sold_at: "2026-12-28T01:00:00Z", state: "waiting",
}));
const loaded = queue.loadQueue(mem, "est1");
assert.equal(loaded.unknownCount, 2);
assert.equal(loaded.entries.length, 0);
assert.equal(mem.getItem("qrc:pos:2:est1:op1:future") !== null, true);
assert.equal(mem.getItem("qrc:pos:1:est1:op1:broken") !== null, true);

// 4. Limit of 200 sales and storage write error refusal.
const limMem = new MemStorage();
for (let i = 1; i <= 200; i += 1) {
  const res = queue.saveSale(limMem, "est1", "op1", `k-${i}`, {
    n: i, fields: [["cash_session_id", "s1"]], total: 100, sold_at: "2026-12-28T01:00:00Z", state: "waiting",
  });
  assert.equal(res.ok, true);
}
assert.deepEqual(
  queue.saveSale(limMem, "est1", "op1", "k-201", {
    n: 201, fields: [["cash_session_id", "s1"]], total: 100, sold_at: "2026-12-28T01:00:00Z", state: "waiting",
  }),
  { ok: false, reason: "limit" },
);
const failMem = new MemStorage();
failMem.failSet = true;
assert.deepEqual(
  queue.saveSale(failMem, "est1", "op1", "k-202", {
    n: 1, fields: [["cash_session_id", "s1"]], total: 100, sold_at: "2026-12-28T01:00:00Z", state: "waiting",
  }),
  { ok: false, reason: "storage" },
);

// 5. Strict offline validation refuses bad discounts, 100%, wrong sum, bad text, missing required add-on.
function fakeSaleForm({ price = 1000, qty = "1", discKind = "none", discVal = "", cash = "10", minAddon = 0, checkedAddon = 0 } = {}) {
  const group = {
    hidden: false,
    dataset: { minSelect: String(minAddon), maxSelect: "2" },
    querySelectorAll: () => Array.from({ length: checkedAddon }, () => ({ dataset: { posPrice: "0" } })),
  };
  const prodSel = { value: "p1", selectedOptions: [{ dataset: { posPrice: String(price) } }] };
  const row = {
    querySelector: (s) => ({
      "[data-pos-product]": prodSel,
      "[data-pos-qty]": { value: qty },
      "[data-pos-line-disc-kind]": { value: discKind },
      "[data-pos-line-disc-val]": { value: discVal },
      "[data-pos-half]": null,
      "[data-pos-half-wrap]": null,
    }[s] || null),
    querySelectorAll: (s) => (s === "[data-pos-group]" ? [group] : []),
  };
  return {
    querySelector: (s) => ({
      "select[name='cash_session_id']": { value: "s1" },
      "[data-pos-order-disc-kind]": { value: "none" },
      "[data-pos-order-disc-val]": { value: "" },
      "[data-pos-cash-amt]": { value: cash },
      "[data-pos-cash-given]": { value: "" },
      "[data-pos-pix-amt]": { value: "" },
      "[data-pos-card-amt]": { value: "" },
    }[s] || null),
    querySelectorAll: (s) => (s === "[data-pos-line]" ? [row] : []),
  };
}

const baseCfg = { operatorId: "op1", thresholdBps: 1000, isOnline: false, canSelfApprove: true };
assert.equal(validateSaleForm(fakeSaleForm({ discKind: "percent", discVal: "15", cash: "8,50" }), baseCfg).errorKey, "pos.offline.discount_blocked");
assert.equal(validateSaleForm(fakeSaleForm({ discKind: "percent", discVal: "100", cash: "0" }), baseCfg).errorKey, "pos.offline.discount_blocked");
assert.equal(validateSaleForm(fakeSaleForm({ discKind: "fixed", discVal: "11,00", cash: "0" }), baseCfg).errorKey, "pos.error.discount_exceeds_total");
assert.equal(validateSaleForm(fakeSaleForm({ cash: "1,234" }), baseCfg).errorKey, "pos.error.invalid_amount");
assert.equal(validateSaleForm(fakeSaleForm({ cash: "9,99" }), baseCfg).errorKey, "pos.error.tender_mismatch");
assert.equal(validateSaleForm(fakeSaleForm({ minAddon: 1, checkedAddon: 0 }), baseCfg).errorKey, "pos.error.invalid_addons");
assert.equal(validateSaleForm(fakeSaleForm({ minAddon: 1, checkedAddon: 1 }), baseCfg).ok, true);

// 6. Ordered flush, answer table handling, other operators & unit isolation, sent receipts list.
class FakeEl {
  constructor() {
    this.dataset = {};
    this.textContent = "";
    this.hidden = false;
    this.disabled = false;
    this.value = "";
    this.children = [];
    this.listeners = {};
  }
  addEventListener(t, fn) { (this.listeners[t] ||= []).push(fn); }
  replaceChildren(...nodes) { this.children = [...nodes]; }
  append(...nodes) { this.children.push(...nodes); }
  querySelector() { return null; }
  querySelectorAll() { return []; }
}

const sentHeading = new FakeEl();
const sentList = new FakeEl();
const sentBanner = new FakeEl();
const sessionEnded = new FakeEl();
const banner = new FakeEl();
const bannerText = new FakeEl();
const queueWrap = {
  querySelector: (s) => ({
    "[data-pos-offline-banner]": banner,
    "[data-pos-offline-text]": bannerText,
    "[data-pos-sent-banner]": sentBanner,
    "[data-pos-sent-heading]": sentHeading,
    "[data-pos-sent-list]": sentList,
    "[data-pos-session-ended]": sessionEnded,
  }[s] || null),
};
globalThis.document = {
  createElement: () => new FakeEl(),
  querySelector: (s) => (s === "[data-pos-queue-wrap]" ? queueWrap : null),
  querySelectorAll: () => [],
  getElementById: () => null,
  addEventListener() {},
};
globalThis.window = { addEventListener() {}, dispatchEvent() {} };
globalThis.CustomEvent = class { constructor(type, init = {}) { this.type = type; this.detail = init.detail; } };
Object.defineProperty(globalThis, "navigator", { value: { onLine: true }, configurable: true });

const st = new MemStorage();
// Two sales for op1 (ordered k1 then k2), one refused sale (k-bad), one for op2 (must NOT send).
queue.saveSale(st, "est1", "op1", "k-1", {
  n: 1, fields: [["cash_session_id", "s1"], ["product_id", "p1"], ["quantity", "1"], ["cash_amount", "10"]], total: 1000, sold_at: "2026-12-28T01:00:00Z", offline: true, state: "waiting",
});
queue.saveSale(st, "est1", "op1", "k-bad", {
  n: 2, fields: [["cash_session_id", "s1"], ["product_id", "p1"], ["quantity", "1"], ["cash_amount", "10"]], total: 1000, sold_at: "2026-12-28T01:01:00Z", offline: true, state: "waiting",
});
queue.saveSale(st, "est1", "op1", "k-2", {
  n: 3, fields: [["cash_session_id", "s1"], ["product_id", "p1"], ["quantity", "1"], ["cash_amount", "10"]], total: 1000, sold_at: "2026-12-28T01:02:00Z", offline: true, state: "waiting",
});
queue.saveSale(st, "est1", "op2", "k-other-op", {
  n: 4, fields: [["cash_session_id", "s1"]], total: 1000, sold_at: "2026-12-28T01:03:00Z", offline: true, state: "waiting",
});
queue.saveSale(st, "est2", "op1", "k-other-est", {
  n: 1, fields: [["cash_session_id", "s2"]], total: 1000, sold_at: "2026-12-28T01:04:00Z", offline: true, state: "waiting",
});

const sentOrder = [];
let ctxCalls = 0;
let csrfFailOnce = true;
const ctrl = initOfflinePos({
  meta: { establishment_id: "est1", operator_id: "op1", operator_code: "OP1", token: "old", open_sessions: [] },
  storage: st,
  sessionStorage: new MemStorage(),
  initialOnline: true,
  t: (k) => k,
  fmt: (c) => `R$ ${c}`,
  fetch: async (url, init) => {
    if (url === "/dashboard/pos/sales/context") {
      ctxCalls += 1;
      return {
        ok: true, status: 200, type: "basic",
        json: async () => ({
          token: `fresh-${ctxCalls}`, establishment_id: "est1",
          operator_id: "op1", operator_code: "OP1", locked: false, open_sessions: [],
        }),
      };
    }
    const p = new URLSearchParams(init.body);
    const key = p.get("idempotency_key");
    sentOrder.push(key);
    if (key === "k-1" && csrfFailOnce) {
      csrfFailOnce = false;
      return { ok: false, status: 403, type: "basic", json: async () => ({ key: "error.invalid_csrf" }) };
    }
    if (key === "k-bad") {
      return { ok: false, status: 422, type: "basic", json: async () => ({ key: "pos.error.tender_mismatch" }) };
    }
    return {
      ok: true, status: 200, type: "basic",
      json: async () => ({ outcome: "registered", receipt_id: `rec-${key}`, receipt_number: 1, order_number: 1, total_centavos: 1000 }),
    };
  },
});
// Wait for initial flush promise chain to settle.
await new Promise((r) => setTimeout(r, 20));
await ctrl.flushQueue();
assert.deepEqual(sentOrder, ["k-1", "k-1", "k-bad", "k-2"]);
const after = queue.loadQueue(st, "est1").entries;
assert.equal(after.some((i) => i.idempotencyKey === "k-1"), false);
assert.equal(after.some((i) => i.idempotencyKey === "k-2"), false);
assert.equal(after.find((i) => i.idempotencyKey === "k-bad")?.entry.state, "attention");
assert.equal(after.some((i) => i.idempotencyKey === "k-other-op"), true);
assert.equal(queue.loadQueue(st, "est2").entries.length, 1);
assert.equal(sentList.children.length, 2);

// 429 and opaqueredirect stop flush and keep waiting entries.
const st2 = new MemStorage();
queue.saveSale(st2, "est1", "op1", "k-429", {
  n: 1, fields: [["cash_session_id", "s1"]], total: 500, sold_at: "2026-12-28T02:00:00Z", offline: true, state: "waiting",
});
let calls429 = 0;
initOfflinePos({
  meta: { establishment_id: "est1", operator_id: "op1", operator_code: "OP1", token: "t", open_sessions: [] },
  storage: st2,
  sessionStorage: new MemStorage(),
  initialOnline: true,
  t: (k) => k,
  fmt: String,
  fetch: async (url) => {
    if (url.endsWith("/context")) {
      return { ok: true, status: 200, type: "basic", json: async () => ({ token: "t", establishment_id: "est1", operator_id: "op1", operator_code: "OP1", locked: false, open_sessions: [] }) };
    }
    calls429 += 1;
    return { ok: false, status: 429, type: "basic", json: async () => ({}) };
  },
});
await new Promise((r) => setTimeout(r, 20));
assert.equal(calls429, 1);
assert.equal(queue.loadQueue(st2, "est1").entries[0].entry.state, "waiting");

// Discarded response removes entry.
const st3 = new MemStorage();
queue.saveSale(st3, "est1", "op1", "k-disc", {
  n: 1, fields: [["cash_session_id", "s1"]], total: 500, sold_at: "2026-12-28T02:00:00Z", offline: true, state: "waiting",
});
initOfflinePos({
  meta: { establishment_id: "est1", operator_id: "op1", operator_code: "OP1", token: "t", open_sessions: [] },
  storage: st3,
  sessionStorage: new MemStorage(),
  initialOnline: true,
  t: (k) => k,
  fmt: String,
  fetch: async (url) => {
    if (url.endsWith("/context")) {
      return { ok: true, status: 200, type: "basic", json: async () => ({ token: "t", establishment_id: "est1", operator_id: "op1", operator_code: "OP1", locked: false, open_sessions: [] }) };
    }
    return { ok: false, status: 409, type: "basic", json: async () => ({ key: "pos.error.sale_discarded" }) };
  },
});
await new Promise((r) => setTimeout(r, 20));
assert.equal(queue.loadQueue(st3, "est1").entries.length, 0);

// Note: `setTimeout` retry from 429 test would keep Node alive unless we exit cleanly.
process.exit(0);
