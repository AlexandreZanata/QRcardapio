// QR POS counter: what the cashier can still do after a refusal, a discard or a lost connection.
// A fake server keeps the registered and the discarded keys, as the real one does.
// Usage: node pos_offline_recovery.mjs <static/js>
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { MemStorage } from "./pos_dom.mjs";
import { makeFakeEnv, settle } from "./pos_page.mjs";

const load = (name) => import(pathToFileURL(join(process.argv[2], name)).href);
const queue = await load("pos-queue.js");
const { initOfflinePos } = await load("pos-offline.js");

const answer = (status, body) => ({ ok: status < 300, status, type: "basic", json: async () => body });

function makeServer(context = {}) {
  const server = {
    context: { token: "csrf.swA", establishment_id: "est1", operator_id: "opA", locked: false, open_sessions: [], ...context },
    contextAnswer: null,
    sales: new Map(),
    discarded: new Set(),
    posts: [],
    down: false,
    loseAnswer: false,
    refuse: () => null,
  };
  const register = (key, params) => {
    if (server.discarded.has(key)) return answer(409, { key: "pos.error.sale_discarded", message: "Descartada" });
    const refusal = server.refuse(params);
    if (refusal) return refusal;
    if (!server.sales.has(key)) server.sales.set(key, params);
    const number = [...server.sales.keys()].indexOf(key) + 1;
    return answer(200, { outcome: "registered", receipt_id: `rec-${number}`, receipt_number: number, total_centavos: 1000 });
  };
  server.fetch = async (url, init) => {
    if (server.down) throw new Error("offline");
    if (url.endsWith("/context")) return server.contextAnswer || answer(200, server.context);
    const params = new URLSearchParams(init.body);
    const key = params.get("idempotency_key");
    if (url.endsWith("/discard")) {
      const refusal = server.refuseDiscard?.(params);
      if (refusal) return refusal;
      if (server.sales.has(key)) return register(key, params);
      server.discarded.add(key);
      return answer(200, { outcome: "discarded" });
    }
    server.posts.push(params);
    const res = register(key, params);
    if (server.loseAnswer) throw new Error("answer lost");
    return res;
  };
  return server;
}

/** Opens the counter as the operator of `meta`, with the sales already stored in this browser. */
async function openCounter({ server = makeServer(), meta = {}, stored = [], online = true, t = (k) => k } = {}) {
  const env = makeFakeEnv({ initialOnline: online });
  const st = new MemStorage();
  for (const [op, key, entry] of stored) queue.saveSale(st, "est1", op, key, entry);
  const navs = [];
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", by_pin: true, open_sessions: [], ...meta },
    storage: st, sessionStorage: new MemStorage(), initialOnline: online,
    t, fmt: (c) => `R$ ${c}`, navigate: (u) => navs.push(u), fetch: server.fetch,
  });
  await settle();
  const page = {
    env, st, navs, server, fields: env.fields,
    entries: () => queue.loadQueue(st, "est1").entries,
    type: (product, amount) => {
      env.fields.row1.querySelector("[data-pos-product]").value = product;
      env.fields.cashAmt.value = amount;
    },
    submit: () => env.form.emit("submit"),
    product: () => env.fields.row1.querySelector("[data-pos-product]").value,
    discard: async (list) => {
      const button = list.descendants().find((e) => e.tagName === "BUTTON" && e.textContent === "pos.offline.discard_button");
      await button.emit("click");
      env.reasons[1].checked = true;
      await env.discardForm.emit("submit");
      await settle();
    },
  };
  return page;
}

const sale = (over = {}) => ({
  n: 1, fields: [["cash_session_id", "s1"], ["product_id", "p3"], ["quantity", "1"]], total: 1000,
  sold_at: "2026-12-28T00:10:00Z", offline: true, state: "waiting", ...over,
});
const refusedSale = (over = {}) => sale({ state: "attention", error: "pos.error.session_not_open", ...over });

// 1. An unlocked page without an operator profile never reloads by itself, whatever this browser holds.
for (const entry of [sale(), refusedSale()]) {
  const page = await openCounter({
    server: makeServer({ operator_id: "", token: "csrf" }),
    meta: { operator_id: "", operator_code: "", by_pin: false, locked: false, can_manage: true, operator_codes: { opA: "ANA" } },
    stored: [["opA", "K-ANA", entry]],
  });
  globalThis.window.fire("online");
  await settle();
  assert.deepEqual(page.navs, []);
  assert.equal(page.server.posts.length, 0);
  assert.equal(page.entries().length, 1);
  // The owner resolves ANA's sale from here.
  await page.discard(page.env.otherList);
  assert.equal(page.server.discarded.has("K-ANA"), true);
  assert.equal(page.entries().length, 0);
  page.env.restoreTimers();
}
// A page rendered locked shows the counter after another tab unlocked the terminal.
{
  const page = await openCounter({
    meta: { operator_id: "", operator_code: "", locked: true },
    stored: [["opA", "K-ANA", sale()]],
  });
  assert.deepEqual(page.navs, ["/dashboard/pos"]);
  page.env.restoreTimers();
}

// 2. Discarding the sale that is open in the form gives the form a new key: the next click registers.
{
  const page = await openCounter({ stored: [["opA", "K", refusedSale()]] });
  page.fields.keyInput.value = "K";
  page.type("p3", "");
  await page.discard(page.env.attentionList);
  assert.equal(page.server.discarded.has("K"), true);
  assert.notEqual(page.fields.keyInput.value, "K");
  assert.equal(page.product(), "p3");
  page.fields.cashAmt.value = "10,00";
  await page.submit();
  assert.equal(page.server.sales.size, 1);
  assert.deepEqual(page.navs, ["/dashboard/pos/receipts/rec-1"]);
  page.env.restoreTimers();

  // Another sale in the form is not touched.
  const other = await openCounter({ stored: [["opA", "K", refusedSale()]] });
  other.fields.keyInput.value = "K-NEXT";
  await other.discard(other.env.attentionList);
  assert.equal(other.fields.keyInput.value, "K-NEXT");
  other.env.restoreTimers();
}
// The same key discarded elsewhere: the form stays filled, says so, and the next click registers.
for (const reason of ["", "vip"]) {
  const page = await openCounter();
  page.server.discarded.add("K");
  page.fields.keyInput.value = "K";
  page.type("p3", "10,00");
  page.fields.discReason.value = reason;
  await page.submit();
  assert.equal(page.fields.saleErr.textContent, "pos.offline.sale_discarded");
  assert.equal(page.fields.saleErr.hidden, false);
  assert.equal(page.product(), "p3");
  assert.equal(page.fields.cashAmt.value, "10,00");
  assert.equal(page.entries().length, 0);
  assert.deepEqual(page.navs, []);
  await page.submit();
  assert.equal(page.server.sales.size, 1);
  assert.deepEqual(page.navs, ["/dashboard/pos/receipts/rec-1"]);
  page.env.restoreTimers();
}
// The answer of the discard was lost and the sale was made again without internet: it is not dropped.
{
  const page = await openCounter();
  page.server.down = true;
  page.server.discarded.add("K");
  page.fields.keyInput.value = "K";
  page.type("p3", "10,00");
  await page.submit();
  assert.equal(page.entries()[0].idempotencyKey, "K");
  page.server.down = false;
  globalThis.window.fire("online");
  await settle();
  assert.equal(page.entries().length, 1);
  assert.notEqual(page.entries()[0].idempotencyKey, "K");
  assert.equal(page.entries()[0].entry.state, "waiting");
  globalThis.window.fire("online");
  await settle();
  assert.equal(page.server.sales.size, 1);
  assert.equal(page.entries().length, 0);
  page.env.restoreTimers();
}
// The sale in the form turns out to be registered already: its receipt opens and the form is empty.
{
  const page = await openCounter({ stored: [["opA", "K", refusedSale()]] });
  page.server.sales.set("K", new URLSearchParams());
  page.fields.keyInput.value = "K";
  page.type("p3", "");
  await page.discard(page.env.attentionList);
  assert.deepEqual(page.navs, ["/dashboard/pos/receipts/rec-1"]);
  assert.equal(page.product(), "");
  page.env.restoreTimers();
}

// 3. After a price change: the reload button does not leave the counter without internet, and typing the
// new amount keeps the way out on the screen.
const newPrice = (params) => (params.get("cash_amount") === "45,00" ? null : answer(422, { key: "pos.error.tender_mismatch", message: "Soma" }));
for (const reason of ["", "vip"]) {
  const sentence = reason ? "pos.offline.price_changed_direct" : "pos.offline.price_changed_reload";
  const page = await openCounter();
  page.server.refuse = newPrice;
  page.fields.keyInput.value = "K";
  page.type("p1", "40,00");
  page.fields.discReason.value = reason;
  await page.submit();
  assert.equal(page.fields.saleErr.textContent, sentence);
  globalThis.window.fire("offline");
  assert.equal(page.fields.priceReloadBtn.disabled, true);
  globalThis.window.fire("online");
  await settle();
  assert.equal(page.fields.priceReloadBtn.disabled, false);

  page.fields.cashAmt.value = "45,00";
  await page.submit();
  assert.equal(page.server.posts.length, 1);
  assert.equal(page.fields.saleErr.textContent, sentence);
  assert.equal(page.fields.priceBox.hidden, false);
  await page.fields.priceReloadBtn.emit("click");
  assert.deepEqual(page.navs, ["/dashboard/pos"]);

  // A wrong sum in the next sale is only a wrong sum.
  page.fields.keyInput.value = "K-NEXT";
  page.type("p3", "9,00");
  await page.submit();
  assert.equal(page.fields.saleErr.textContent, "pos.error.tender_mismatch");
  assert.equal(page.fields.priceBox.hidden, true);
  page.env.restoreTimers();
}

// 4. A live sale refused for its price and sold again without internet is an offline sale of that moment.
{
  const page = await openCounter();
  page.server.refuse = newPrice;
  page.fields.keyInput.value = "K";
  page.type("p1", "40,00");
  await page.submit();
  const refused = page.entries()[0].entry;
  assert.equal(refused.offline, false);
  queue.saveSale(page.st, "est1", "opA", "K", { ...refused, sold_at: "2026-12-28T00:10:00Z" });
  page.server.down = true;
  globalThis.window.fire("offline");
  await page.submit();
  const [again] = page.entries();
  assert.equal(again.entry.state, "waiting");
  assert.equal(again.entry.offline, true);
  assert.equal(again.entry.n, refused.n);
  assert.notEqual(again.entry.sold_at, "2026-12-28T00:10:00Z");
  page.server.down = false;
  page.server.refuse = () => null;
  globalThis.window.fire("online");
  await settle();
  assert.equal(page.server.posts.at(-1).get("sold_at"), again.entry.sold_at);
  page.env.restoreTimers();
}

// 5. What the server refused leaves the screen when it accepts again, in the list area and on the form.
{
  const suspended = answer(403, { key: "error.module_unavailable", message: "Módulo suspenso" });
  const server = makeServer();
  server.contextAnswer = suspended;
  server.refuse = () => suspended;
  const page = await openCounter({ server, stored: [["opA", "K", sale()]] });
  assert.equal(page.env.queueErr.textContent, "Módulo suspenso");
  page.fields.keyInput.value = "K-DIRECT";
  page.type("p3", "10,00");
  page.fields.discReason.value = "vip";
  await page.submit();
  assert.equal(page.fields.saleErr.textContent, "Módulo suspenso");
  page.server.contextAnswer = null;
  page.server.refuse = () => null;
  await page.env.retryBtn.emit("click");
  await settle();
  assert.equal(page.entries().length, 0);
  assert.equal(page.env.queueErr.hidden, true);
  assert.equal(page.fields.saleErr.hidden, true);
  assert.equal(page.product(), "p3");

  // An error of the current round stays.
  queue.saveSale(page.st, "est1", "opA", "K3", sale({ state: "discarding", discard_reason: "other" }));
  page.server.refuseDiscard = () => answer(422, { key: "pos.error.invalid_discard_reason", message: "Motivo inválido" });
  await page.env.retryBtn.emit("click");
  await settle();
  assert.equal(page.env.queueErr.textContent, "Motivo inválido");
  page.env.restoreTimers();
}

// 6. The PIN dialog promises to keep the cart only on a page that will not reload after the PIN.
for (const [byPin, key] of [[true, "pos.pin.dialog_operator_changed"], [false, "pos.pin.dialog_operator_changed_reload"]]) {
  const page = await openCounter({ meta: { by_pin: byPin } });
  const opened = () => page.env.events.filter((e) => e.type === "pos:open-pin").map((e) => e.detail.key);
  page.server.refuse = () => answer(409, { key: "pos.error.operator_changed", message: "Mudou" });
  page.type("p3", "10,00");
  await page.submit();
  assert.deepEqual(opened(), [key]);
  page.server.context = { ...page.server.context, operator_id: "opB" };
  globalThis.window.fire("online");
  await settle();
  assert.deepEqual(opened(), [key, key]);
  page.env.restoreTimers();
}

// 7. A refusal whose sentence the page does not know still says what to do.
{
  const page = await openCounter({
    stored: [["opA", "K", refusedSale({ error: "commerce.some_new_refusal" })]],
    t: (k) => (k === "commerce.some_new_refusal" ? "" : k),
  });
  const reasons = page.env.attentionList.descendants().filter((e) => e.tagName === "P").map((e) => e.textContent);
  assert.deepEqual(reasons, ["pos.offline.refused_other"]);
  page.env.restoreTimers();
}

// 8. The answer of a live sale is lost: the same key is sent again and the sale is registered once.
{
  const page = await openCounter();
  page.server.loseAnswer = true;
  page.fields.keyInput.value = "K-LOST";
  page.type("p3", "10,00");
  await page.submit();
  assert.equal(page.env.provisionalBox.hidden, false);
  assert.equal(page.entries()[0].idempotencyKey, "K-LOST");
  page.server.loseAnswer = false;
  globalThis.window.fire("online");
  await settle();
  assert.deepEqual(page.server.posts.map((p) => p.get("idempotency_key")), ["K-LOST", "K-LOST"]);
  assert.equal(page.server.sales.size, 1);
  assert.equal(page.entries().length, 0);
  assert.deepEqual(page.env.sentList.children.map((a) => a.href), ["/dashboard/pos/receipts/rec-1"]);
  page.env.restoreTimers();
}

process.exit(0);
