// QR POS offline sales: queue, answers of the server, sale form and lists. `initOfflinePos` is called by
// hand here; how the scripts of the page start by themselves is in pos_page_start.mjs.
// Usage: node pos_offline.mjs <static/js>
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { FakeEl, MemStorage } from "./pos_dom.mjs";
import { makeFakeEnv, sampleCatalog, settle } from "./pos_page.mjs";

const load = (name, q = "") => import(`${pathToFileURL(join(process.argv[2], name)).href}${q}`);

const queue = await load("pos-queue.js");
const money = await load("pos-money.js");
const { validateSaleForm } = await load("pos-offline-validate.js");
const { classifyContextResponse, classifySaleResponse } = await load("pos-offline-classify.js");
const { buildCatalogLookup, describeSaleEntry } = await load("pos-offline-describe.js");
const { renderProvisional } = await load("pos-provisional.js");
const { initSessionGuard } = await load("pos-session-guard.js");
const { initOfflinePos } = await load("pos-offline.js");

// 1. Strict parser, allow-list sanitization, unknown versions, and 200-sale limit.
assert.equal(money.parseStrictAmount("12,50"), 1250);
assert.equal(money.parseStrictAmount("R$ 1.250,00"), 125000);
assert.equal(money.parseStrictAmount("1.250"), null);
assert.equal(money.parseStrictPercent("12,5%"), 1250);
assert.deepEqual(queue.sanitizeFields([
  ["_csrf", "s"], ["approver_email", "a@b"], ["approver_password", "p"], ["discount_reason", "r"],
  ["product_id", "p1"], ["half_product_id", "p2"], ["addon", "a1"],
]), [["product_id", "p1"], ["half_product_id", "p2"], ["addon", "a1"]]);

const unk = new MemStorage();
unk.setItem("qrc:pos:2:est1:op1:future", JSON.stringify({ v: 2 }));
unk.setItem("qrc:pos:1:est1:op1:broken", "{bad");
assert.equal(queue.loadQueue(unk, "est1").unknownCount, 2);
assert.ok(unk.getItem("qrc:pos:2:est1:op1:future"));
assert.ok(unk.getItem("qrc:pos:1:est1:op1:broken"));

const lim = new MemStorage();
for (let i = 1; i <= 200; i += 1) {
  assert.equal(queue.saveSale(lim, "est1", "op1", `k-${i}`, { n: i, fields: [], total: 100, sold_at: "2026-12-28T01:00:00Z", state: "waiting" }).ok, true);
}
assert.deepEqual(queue.saveSale(lim, "est1", "op1", "k-201", { n: 201, fields: [], total: 100, sold_at: "2026-12-28T01:00:00Z", state: "waiting" }), { ok: false, reason: "limit" });

// 2. Finding 20: cash received below cash amount returns insufficient_cash_tendered.
const badCash = validateSaleForm(
  {
    querySelector: (s) => ({
      "select[name='cash_session_id']": { value: "s1" },
      "[data-pos-order-disc-kind]": { value: "none" },
      "[data-pos-order-disc-val]": { value: "" },
      "[data-pos-cash-amt]": { value: "40,00" },
      "[data-pos-cash-given]": { value: "20,00" },
      "[data-pos-pix-amt]": { value: "" },
      "[data-pos-card-amt]": { value: "" },
    }[s] || null),
    querySelectorAll: (s) => (s === "[data-pos-line]" ? [{
      querySelector: (k) => ({
        "[data-pos-product]": { value: "p1", selectedOptions: [{ dataset: { posPrice: "4000" } }] },
        "[data-pos-qty]": { value: "1" },
        "[data-pos-line-disc-kind]": { value: "none" },
        "[data-pos-line-disc-val]": { value: "" },
      }[k] || null),
      querySelectorAll: () => [],
    }] : []),
  },
  { operatorId: "opA", thresholdBps: 1000, isOnline: false, canSelfApprove: true },
);
assert.equal(badCash.errorKey, "pos.error.insufficient_cash_tendered");

// 3. Classifier pure checks (Findings 1, 14, 15).
assert.equal(classifyContextResponse({ status: 429, ok: false, type: "basic" }, {}, { estId: "e1", pageOperatorId: "opA" }).kind, "rate_limited");
assert.equal(classifyContextResponse({ status: 403, ok: false, type: "basic" }, { key: "error.module_unavailable", message: "Suspenso" }, { estId: "e1", pageOperatorId: "opA" }).kind, "stop_forbidden");
assert.equal(classifyContextResponse({ status: 200, ok: true, type: "basic" }, { establishment_id: "e1", operator_id: "opB", locked: false, token: "csrf.B" }, { estId: "e1", pageOperatorId: "opA" }).kind, "operator_changed");
assert.equal(classifyContextResponse({ status: 200, ok: true, type: "basic" }, { establishment_id: "e1", operator_id: "opA", locked: false, token: "csrf.A" }, { estId: "e1", pageOperatorId: "", pageLocked: true }).kind, "reload_required");
assert.equal(classifyContextResponse({ status: 200, ok: true, type: "basic" }, { establishment_id: "e1", operator_id: "", locked: false, token: "csrf" }, { estId: "e1", pageOperatorId: "" }).kind, "ok");
assert.equal(classifySaleResponse({ status: 0, type: "opaqueredirect" }, null).kind, "session_ended");
assert.equal(classifySaleResponse({ status: 429, ok: false, type: "basic" }, {}).kind, "rate_limited");

// 4. B4 describeSaleEntry: readable items, unknown item fallback, time, payment, and old vs new price.
const desc = describeSaleEntry(
  { entry: { total: 4000, sold_at: "2026-12-28T15:30:00Z", fields: [["product_id", "p1"], ["half_product_id", "p2"], ["quantity", "2"], ["product_id", "gone"], ["quantity", "1"], ["pix_amount", "40,00"]] } },
  buildCatalogLookup(sampleCatalog, null),
  { t: (k) => ({ "pos.offline.unknown_item": "Item que saiu do cardápio", "pos.method.pix": "Pix" }[k] || k), fmt: (c) => `R$ ${(c / 100).toFixed(2).replace(".", ",")}`, locale: "pt-BR", timeZone: "America/Sao_Paulo" },
);
assert.deepEqual(desc.items, ["2x Calabresa / Portuguesa", "1x Item que saiu do cardápio"]);
assert.equal(desc.paidText, "Pix R$ 40,00");
assert.equal(desc.currentTotal, null);
const descKnown = describeSaleEntry(
  { entry: { total: 950, sold_at: "2026-12-28T15:30:00Z", fields: [["product_id", "p3"], ["quantity", "1"], ["cash_amount", "9,50"]] } },
  buildCatalogLookup(sampleCatalog, null),
  { t: (k) => ({ "pos.method.cash": "Dinheiro" }[k] || k), fmt: (c) => `R$ ${(c / 100).toFixed(2).replace(".", ",")}`, locale: "pt-BR", timeZone: "America/Sao_Paulo" },
);
assert.equal(descKnown.currentTotal, 1000);
assert.equal(descKnown.oldTotalText, "R$ 9,50");
assert.equal(descKnown.newTotalText, "R$ 10,00");
{
  const describe = (sold_at, now, amounts, timeZone = "America/Sao_Paulo") => describeSaleEntry(
    { entry: { total: 4950, sold_at, fields: [["product_id", "p1"], ["quantity", "1"], ...amounts] } },
    buildCatalogLookup(sampleCatalog, null),
    { t: (k) => k.split(".").at(-1), fmt: (c) => `R$ ${(c / 100).toFixed(2).replace(".", ",")}`, locale: "pt-BR", timeZone, now: new Date(now) },
  );
  // Typed "40" and "9.5" are shown as money, and an empty or zero field is not shown.
  const typed = describe("2026-12-28T17:05:00Z", "2026-12-28T20:00:00Z", [["cash_amount", "40"], ["pix_amount", "9.5"], ["card_amount", "0"]]);
  assert.equal(typed.paidText, "cash R$ 40,00 · pix R$ 9,50");
  assert.equal(typed.soldTime, "14:05");
  // 23:30 and 00:10 of the next day in São Paulo are the same day in UTC, and the reverse in the evening.
  assert.match(describe("2026-12-28T02:30:00Z", "2026-12-28T03:10:00Z", []).soldTime, /27.*dez.*23:30/);
  assert.equal(describe("2026-12-28T23:30:00Z", "2026-12-29T01:00:00Z", []).soldTime, "20:30");
  assert.match(describe("2026-12-28T23:30:00Z", "2026-12-29T01:00:00Z", [], "UTC").soldTime, /28.*dez.*23:30/);
}

// 5. Finding 1: context probe returning opB or locked NEVER overwrites form tokens or records under B.
{
  const env = makeFakeEnv({ initialOnline: true });
  const st = new MemStorage();
  queue.saveSale(st, "est1", "opA", "KA", { n: 1, fields: [["cash_session_id", "s1"]], total: 1000, sold_at: "2026-12-28T01:00:00Z", offline: true, state: "waiting" });
  const posts = [];
  let ctxOp = "opB";
  let ctxLocked = false;
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", by_pin: true, token: "csrf.swA", open_sessions: [] },
    storage: st, sessionStorage: new MemStorage(), initialOnline: true, t: (k) => k, fmt: String,
    fetch: async (url, init) => {
      if (url.endsWith("/context")) {
        return { ok: true, status: 200, type: "basic", json: async () => ({ token: ctxLocked ? "csrf" : (ctxOp === "opA" ? "csrf.swA2" : "csrf.swB"), establishment_id: "est1", operator_id: ctxLocked ? "" : ctxOp, operator_code: ctxOp === "opA" ? "ANA" : "BETO", locked: ctxLocked, open_sessions: [] }) };
      }
      posts.push(init.body);
      return { ok: true, status: 200, type: "basic", json: async () => ({ outcome: "registered", receipt_id: "r1" }) };
    },
  });
  await settle();
  assert.equal(posts.length, 0);
  assert.equal(env.openDrawerCsrf.value, "csrf.swA");
  assert.equal(env.fields.csrfInput.value, "csrf.swA");
  assert.equal(env.events.at(-1).detail.key, "pos.pin.dialog_operator_changed");
  assert.equal(env.openDrawerBtn.disabled, false); // Not offline!
  assert.equal(env.timers.filter((t) => t.ms !== 12000).length, 0); // No retry timer!
  // Locked context also leaves form tokens untouched.
  ctxLocked = true;
  globalThis.window.fire("online");
  await settle();
  assert.equal(env.openDrawerCsrf.value, "csrf.swA");
  assert.equal(env.events.at(-1).detail.key, "pos.error.pin_required");
  // pos:operator-unlocked updates token for matching operator before flush.
  ctxLocked = false;
  ctxOp = "opA";
  globalThis.window.dispatchEvent(new CustomEvent("pos:operator-unlocked", { detail: { operator_id: "opA", token: "csrf.swA2" } }));
  await settle();
  assert.equal(posts.length, 1);
  assert.ok(posts[0].includes("operator_id=opA"));
  assert.ok(posts[0].includes("_csrf=csrf.swA2"));
  env.restoreTimers();
}

// 6. Finding 2: 403 invalid_csrf retry checks item.operatorId against context and never resends A as B.
{
  const env = makeFakeEnv({ initialOnline: true });
  const st = new MemStorage();
  queue.saveSale(st, "est1", "opA", "KA", { n: 1, fields: [["cash_session_id", "s1"]], total: 1000, sold_at: "2026-12-28T01:00:00Z", offline: true, state: "waiting" });
  const posts = [];
  let ctxCount = 0;
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
    storage: st, sessionStorage: new MemStorage(), initialOnline: true, t: (k) => k, fmt: String,
    fetch: async (url, init) => {
      if (url.endsWith("/context")) {
        ctxCount += 1;
        return { ok: true, status: 200, type: "basic", json: async () => ({ token: ctxCount === 1 ? "csrf.swA" : "csrf2.swB", establishment_id: "est1", operator_id: ctxCount === 1 ? "opA" : "opB", locked: false, open_sessions: [] }) };
      }
      posts.push(init.body);
      return { ok: false, status: 403, type: "basic", json: async () => ({ key: "error.invalid_csrf" }) };
    },
  });
  await settle();
  assert.equal(posts.length, 1);
  assert.equal(queue.loadQueue(st, "est1").entries.length, 1);
  assert.equal(env.events.at(-1).type, "pos:open-pin");
  env.restoreTimers();

  // Defense-in-depth for F2: sendSaleRequest checks ctx.operatorId against item.operatorId directly
  // even if context matches pageOperatorId (e.g., manager sending another operator's item).
  const { sendSaleRequest } = await load("pos-offline-send.js");
  let directRetryPosts = 0;
  const f2Res = await sendSaleRequest({
    fetchFn: async (url) => {
      if (url.endsWith("/context")) {
        return { ok: true, status: 200, type: "basic", json: async () => ({ token: "csrf.M", establishment_id: "est1", operator_id: "opM", locked: false, open_sessions: [] }) };
      }
      directRetryPosts += 1;
      return { ok: false, status: 403, type: "basic", json: async () => ({ key: "error.invalid_csrf" }) };
    },
    estId: "est1",
    pageOperatorId: "opM",
    state: { token: "csrf.old", openSessions: [] },
    fields: [["cash_session_id", "s1"]],
    idempotencyKey: "KA2",
    operatorId: "opA",
  });
  assert.equal(directRetryPosts, 1);
  assert.deepEqual(f2Res, { kind: "pin", key: "pos.error.operator_changed", token: "csrf.M" });
}

// 7. Finding 3: refused discard of another operator never blocks queue; other-op discarding is counted.
{
  const env = makeFakeEnv({ initialOnline: true });
  const st = new MemStorage();
  queue.saveSale(st, "est1", "opB", "KB-disc", { n: 1, fields: [["cash_session_id", "s1"]], total: 1000, sold_at: "2026-12-28T01:00:00Z", state: "discarding", discard_reason: "other" });
  queue.saveSale(st, "est1", "opA", "KA-wait", { n: 2, fields: [["cash_session_id", "s1"]], total: 1000, sold_at: "2026-12-28T01:01:00Z", state: "waiting" });
  const called = [];
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", can_manage: false, operator_codes: { opB: "BETO" }, open_sessions: [] },
    storage: st, sessionStorage: new MemStorage(), initialOnline: true, t: (k, a) => (a ? `${k}:${a.count}:${a.name}` : k), fmt: String,
    fetch: async (url) => {
      called.push(url);
      if (url.endsWith("/context")) return { ok: true, status: 200, type: "basic", json: async () => ({ token: "csrf.swA", establishment_id: "est1", operator_id: "opA", locked: false, open_sessions: [] }) };
      if (url.endsWith("/discard")) return { ok: false, status: 403, type: "basic", json: async () => ({ key: "pos.error.discard_other_operator", message: "Negado" }) };
      return { ok: true, status: 200, type: "basic", json: async () => ({ outcome: "registered", receipt_id: "rA", receipt_number: 1, total_centavos: 1000 }) };
    },
  });
  await settle();
  assert.equal(called.includes("/dashboard/pos/sales/discard"), false);
  assert.equal(called.includes("/dashboard/pos/sales"), true);
  assert.equal(env.otherBanner.hidden, false);
  assert.equal(env.otherText.textContent, "pos.offline.other_one:1:BETO");
  env.restoreTimers();

  // Manager with permanent 403/422 on discard downgrades it to attention and still sends own sales.
  const env2 = makeFakeEnv({ initialOnline: true });
  const st2 = new MemStorage();
  queue.saveSale(st2, "est1", "opB", "KB-disc", { n: 1, fields: [["cash_session_id", "s1"]], total: 1000, sold_at: "2026-12-28T01:00:00Z", state: "discarding", discard_reason: "other" });
  queue.saveSale(st2, "est1", "opM", "KM-wait", { n: 2, fields: [["cash_session_id", "s1"]], total: 1000, sold_at: "2026-12-28T01:01:00Z", state: "waiting" });
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opM", operator_code: "MGR", token: "csrf.swM", can_manage: true, operator_codes: { opB: "BETO" }, open_sessions: [] },
    storage: st2, sessionStorage: new MemStorage(), initialOnline: true, t: (k) => k, fmt: String,
    fetch: async (url) => {
      if (url.endsWith("/context")) return { ok: true, status: 200, type: "basic", json: async () => ({ token: "csrf.swM", establishment_id: "est1", operator_id: "opM", locked: false, open_sessions: [] }) };
      if (url.endsWith("/discard")) return { ok: false, status: 422, type: "basic", json: async () => ({ key: "pos.error.invalid_discard_reason", message: "Inválido" }) };
      return { ok: true, status: 200, type: "basic", json: async () => ({ outcome: "registered", receipt_id: "rM", receipt_number: 2, total_centavos: 1000 }) };
    },
  });
  await settle();
  assert.equal(queue.loadQueue(st2, "est1").entries.find((i) => i.idempotencyKey === "KB-disc").entry.state, "attention");
  assert.equal(queue.loadQueue(st2, "est1").entries.some((i) => i.idempotencyKey === "KM-wait"), false);
  assert.equal(env2.queueErr.textContent, "Inválido");
  assert.equal(env2.queueErr.hidden, false);
  env2.restoreTimers();
}

// 8. Findings 7, 9, B2, B3: restore half-and-half WITH real pos.js loaded while QRI18n is undefined!
{
  const env = makeFakeEnv({ initialOnline: true });
  delete globalThis.window.QRI18n;
  const st = new MemStorage();
  const ss = new MemStorage();
  const saved = queue.saveSale(st, "est1", "opA", "K-HALF", {
    n: 1,
    fields: [
      ["cash_session_id", "s1"],
      ["product_id", "p1"],
      ["half_product_id", "p2"],
      ["quantity", "1"],
      ["order_discount_kind", "fixed"],
      ["order_discount_value", "5,00"],
      ["complete_now", "0"],
    ],
    total: 4500,
    sold_at: "2026-12-28T01:00:00Z",
    offline: true,
    state: "attention",
    error: "pos.error.tender_mismatch",
  });
  ss.setItem("qrc:pos:reload:est1", saved.storageKey);
  await load("pos.js", `?v=run-${Date.now()}`);
  globalThis.document.fire("DOMContentLoaded", {});
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
    storage: st, sessionStorage: ss, initialOnline: true, t: (k) => k,
    fetch: async () => ({ ok: true, status: 200, type: "basic", json: async () => ({ token: "csrf.swA", establishment_id: "est1", operator_id: "opA", locked: false, open_sessions: [] }) }),
  });
  assert.equal(env.fields.row1.querySelector("[data-pos-product]").value, "p1");
  assert.equal(env.fields.row1.querySelector("[data-pos-half]").value, "p2");
  assert.equal(env.fields.ordKind.value, "fixed");
  assert.equal(env.fields.ordVal.value, "5,00");
  assert.equal(env.fields.modeSel.value, "0");
  assert.equal(env.fields.cashAmt.value, "");
  assert.equal(env.fields.totalOut.textContent, "R$ 45,00");
  assert.equal(env.fields.restoreNotice.hidden, false);
  assert.equal(env.form.scrolled, true);
  assert.equal(env.fields.cashAmt.focused, true);
  env.restoreTimers();
}

// 9. Findings 8, 11, 16, 28: submit handler end-to-end (attention kept, direct cleanup, price change, offline double submit, no-storage fallback).
{
  const env = makeFakeEnv({ initialOnline: true });
  const st = new MemStorage();
  const navs = [];
  const origEntry = { n: 7, fields: [["cash_session_id", "s1"], ["product_id", "p3"], ["quantity", "1"]], total: 1000, sold_at: "2026-12-28T00:10:00Z", offline: true, state: "attention", error: "pos.error.session_not_open" };
  queue.saveSale(st, "est1", "opA", "K-ATT", origEntry);

  let mode = "session_not_open";
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
    storage: st, sessionStorage: new MemStorage(), initialOnline: true,
    t: (k) => k, fmt: (c) => `R$ ${c}`, navigate: (u) => navs.push(u),
    fetch: async (url) => {
      if (url.endsWith("/context")) {
        if (mode === "network") throw new Error("offline");
        return { ok: true, status: 200, type: "basic", json: async () => ({ token: "csrf.swA", establishment_id: "est1", operator_id: "opA", locked: false, open_sessions: [] }) };
      }
      if (mode === "session_not_open") return { ok: false, status: 409, type: "basic", json: async () => ({ key: "pos.error.session_not_open" }) };
      if (mode === "tender_mismatch") return { ok: false, status: 422, type: "basic", json: async () => ({ key: "pos.error.tender_mismatch" }) };
      if (mode === "rate_limited") return { ok: false, status: 429, type: "basic", json: async () => ({}) };
      if (mode === "opaqueredirect") return { status: 0, type: "opaqueredirect" };
      if (mode === "network") throw new Error("offline");
      return { ok: true, status: 200, type: "basic", json: async () => ({ outcome: "registered", receipt_id: "rec-ok", receipt_number: 1, total_centavos: 1000 }) };
    },
  });

  // Finding 8: refused sale opened from list stays attention with original n, sold_at, offline.
  env.fields.keyInput.value = "K-ATT";
  env.fields.row1.querySelector("[data-pos-product]").value = "p3";
  env.fields.cashAmt.value = "10,00";
  await env.form.emit("submit");
  const kept = queue.loadQueue(st, "est1").entries.find((i) => i.idempotencyKey === "K-ATT");
  assert.ok(kept);
  assert.equal(kept.entry.state, "attention");
  assert.equal(kept.entry.n, 7);
  assert.equal(kept.entry.sold_at, "2026-12-28T00:10:00Z");
  assert.equal(kept.entry.offline, true);

  // Finding 16: server tender_mismatch after client validation shows price-changed message and reload button.
  mode = "tender_mismatch";
  await env.form.emit("submit");
  assert.equal(env.fields.saleErr.textContent, "pos.offline.price_changed_reload");
  assert.equal(env.fields.priceBox.hidden, false);

  // Finding 14: live 429 keeps isOnline true and keeps form filled with rate_limited text.
  mode = "rate_limited";
  env.fields.keyInput.value = "K-429";
  await env.form.emit("submit");
  assert.equal(env.fields.saleErr.textContent, "pos.offline.rate_limited");
  assert.equal(env.fields.row1.querySelector("[data-pos-product]").value, "p3");
  assert.equal(env.openDrawerBtn.disabled, false);

  // Finding 11: direct sale with discount_reason removes K-ATT under another operator on registration!
  queue.saveSale(st, "est1", "opOther", "K-ATT", origEntry);
  mode = "ok";
  env.fields.keyInput.value = "K-ATT";
  env.fields.discReason.value = "vip";
  await env.form.emit("submit");
  assert.equal(queue.loadQueue(st, "est1").entries.filter((i) => i.idempotencyKey === "K-ATT").length, 0);
  assert.equal(navs.at(-1), "/dashboard/pos/receipts/rec-ok");

  // Finding 15 & B5: direct sale getting opaqueredirect shows session_ended with isOnline true (no offline banner).
  mode = "opaqueredirect";
  env.fields.keyInput.value = "K-DIR-EXP";
  env.fields.row1.querySelector("[data-pos-product]").value = "p3";
  env.fields.cashAmt.value = "10,00";
  env.fields.discReason.value = "vip";
  await env.form.emit("submit");
  assert.equal(env.sessionEnded.hidden, false);
  assert.equal(env.blockedNotice.hidden, true);
  assert.equal(env.openDrawerBtn.disabled, false);

  // Finding 28 & 17: network failure stores sale offline, provisional receipt shown, second sale inside 3s stored, retry timer NOT reset.
  env.fields.discReason.value = "";
  mode = "network";
  env.fields.keyInput.value = "K-OFF1";
  await env.form.emit("submit");
  assert.equal(env.provisionalBox.hidden, false);
  const retryTimers = () => env.timers.filter((t) => t.ms !== 12000);
  const firstTimerCount = retryTimers().length;
  const firstTimerMs = retryTimers()[0].ms;
  env.fields.row1.querySelector("[data-pos-product]").value = "p3";
  env.fields.cashAmt.value = "10,00";
  env.fields.keyInput.value = "K-OFF2";
  await env.form.emit("submit");
  assert.equal(retryTimers().length, firstTimerCount);
  assert.equal(retryTimers()[0].ms, firstTimerMs);
  assert.ok(queue.loadQueue(st, "est1").entries.some((i) => i.idempotencyKey === "K-OFF1"));
  assert.ok(queue.loadQueue(st, "est1").entries.some((i) => i.idempotencyKey === "K-OFF2"));

  // Finding 12: offline blocks same-origin links (except /login).
  const stockLink = new FakeEl("a"); stockLink.setAttribute("href", "/dashboard/pos/stock");
  const blockedEv = { target: stockLink, preventDefault() { this.defaultPrevented = true; }, stopPropagation() { this.stopped = true; } };
  globalThis.document.fire("click", blockedEv);
  assert.equal(blockedEv.defaultPrevented, true);
  const loginLink = new FakeEl("a"); loginLink.setAttribute("href", "/login");
  const loginEv = { target: loginLink, preventDefault() { this.defaultPrevented = true; }, stopPropagation() {} };
  globalThis.document.fire("click", loginEv);
  assert.equal(loginEv.defaultPrevented, undefined);

  // Finding 10: offline with waiting sales on a fresh page DOES trigger beforeunload.
  {
    const envBu = makeFakeEnv({ initialOnline: false });
    const stBu = new MemStorage();
    queue.saveSale(stBu, "est1", "opA", "K-BU", { n: 1, fields: [["cash_session_id", "s1"]], total: 500, sold_at: "2026-12-28T01:00:00Z", offline: true, state: "waiting" });
    initOfflinePos({
      meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
      storage: stBu, sessionStorage: new MemStorage(), initialOnline: false,
      t: (k) => k, fmt: String, fetch: async () => { throw new Error("offline"); },
    });
    const buOffline = globalThis.window.fire("beforeunload");
    assert.equal(buOffline.defaultPrevented, true);
    // Finding 12: non-sale form submit is blocked offline.
    const settingsForm = new FakeEl("form");
    const subEv = { target: settingsForm, preventDefault() { this.defaultPrevented = true; }, stopPropagation() {} };
    globalThis.document.fire("submit", subEv);
    assert.equal(subEv.defaultPrevented, true);
    envBu.restoreTimers();
  }
  env.restoreTimers();
}

// 9b. Findings 10 (online beforeunload), 14 (JSON 403 context), 15 (sendDirect CSRF refresh + no-storage PIN), and 21 (busy lock retry + storage event).
{
  const envOn = makeFakeEnv({ initialOnline: true });
  const stOn = new MemStorage();
  queue.saveSale(stOn, "est1", "opB", "K-WAIT-B", { n: 1, fields: [["cash_session_id", "s1"]], total: 500, sold_at: "2026-12-28T01:00:00Z", offline: true, state: "waiting" });
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
    storage: stOn, sessionStorage: new MemStorage(), initialOnline: true,
    t: (k) => k, fmt: String,
    fetch: async () => ({ ok: true, status: 200, type: "basic", json: async () => ({ token: "csrf.swA", establishment_id: "est1", operator_id: "opA", locked: false, open_sessions: [] }) }),
  });
  const buOnline = globalThis.window.fire("beforeunload");
  assert.equal(buOnline.defaultPrevented, false);
  envOn.restoreTimers();

  const env = makeFakeEnv({ initialOnline: true });
  const st = new MemStorage();
  queue.saveSale(st, "est1", "opA", "K-403", { n: 1, fields: [["cash_session_id", "s1"]], total: 500, sold_at: "2026-12-28T01:00:00Z", state: "waiting" });
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
    storage: st, sessionStorage: new MemStorage(), initialOnline: true, t: (k) => k, fmt: String,
    fetch: async () => ({ ok: false, status: 403, type: "basic", json: async () => ({ key: "error.module_unavailable", message: "Módulo suspenso" }) }),
  });
  await settle();
  assert.equal(env.queueErr.textContent, "Módulo suspenso");
  assert.equal(env.blockedNotice.hidden, true);
  assert.equal(env.openDrawerBtn.disabled, false);
  env.restoreTimers();

  // Direct sale CSRF refresh once for same operator.
  const envD = makeFakeEnv({ initialOnline: true });
  let dirPostCount = 0;
  let dirNav = "";
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "old-csrf", open_sessions: [] },
    storage: new MemStorage(), sessionStorage: new MemStorage(), initialOnline: true,
    t: (k) => k, fmt: String, navigate: (u) => { dirNav = u; },
    fetch: async (url, init) => {
      if (url.endsWith("/context")) return { ok: true, status: 200, type: "basic", json: async () => ({ token: "new-csrf", establishment_id: "est1", operator_id: "opA", locked: false, open_sessions: [] }) };
      dirPostCount += 1;
      if (dirPostCount === 1) return { ok: false, status: 403, type: "basic", json: async () => ({ key: "error.invalid_csrf" }) };
      assert.ok(init.body.includes("_csrf=new-csrf"));
      return { ok: true, status: 200, type: "basic", json: async () => ({ outcome: "registered", receipt_id: "rec-dir" }) };
    },
  });
  envD.fields.row1.querySelector("[data-pos-product]").value = "p3";
  envD.fields.cashAmt.value = "10,00";
  envD.fields.discReason.value = "vip";
  await envD.form.emit("submit");
  assert.equal(dirPostCount, 2);
  assert.equal(dirNav, "/dashboard/pos/receipts/rec-dir");
  envD.restoreTimers();

  // No-storage online fallback opens PIN dialog instead of showing needs_internet.
  const envNoSt = makeFakeEnv({ initialOnline: true });
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
    storage: null, sessionStorage: null, initialOnline: true, t: (k) => k, fmt: String,
    fetch: async () => ({ ok: false, status: 409, type: "basic", json: async () => ({ key: "pos.error.pin_required" }) }),
  });
  envNoSt.fields.row1.querySelector("[data-pos-product]").value = "p3";
  envNoSt.fields.cashAmt.value = "10,00";
  await envNoSt.form.emit("submit");
  assert.equal(envNoSt.events.at(-1).type, "pos:open-pin");
  assert.notEqual(envNoSt.fields.saleErr.textContent, "pos.offline.needs_internet");
  envNoSt.restoreTimers();

  // Busy Web Lock schedules retry instead of stalling forever (finding 21) and storage event re-renders queue.
  const envLock = makeFakeEnv({ initialOnline: false });
  const stLock = new MemStorage();
  Object.defineProperty(globalThis, "navigator", {
    value: { onLine: false, locks: { request: async (_n, _o, cb) => cb(null) } },
    configurable: true,
  });
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
    storage: stLock, sessionStorage: new MemStorage(), initialOnline: false, t: (k, a) => (a ? `${k}:${a.count}` : k), fmt: String,
    fetch: async () => { throw new Error("offline"); },
  });
  await settle();
  assert.ok(envLock.timers.filter((t) => t.ms !== 12000).length >= 1);
  queue.saveSale(stLock, "est1", "opA", "K-SYNC", { n: 1, fields: [["cash_session_id", "s1"]], total: 500, sold_at: "2026-12-28T01:00:00Z", offline: true, state: "waiting" });
  globalThis.window.fire("storage", { key: "qrc:pos:1:est1:opA:K-SYNC" });
  assert.equal(envLock.bannerText.textContent, "pos.offline.banner_one:1");
  envLock.restoreTimers();
}

// 10. Finding 22: after pin_required keeps form filled, successful flush clears form and opens receipt.
{
  const env = makeFakeEnv({ initialOnline: true });
  const st = new MemStorage();
  const navs = [];
  let locked = true;
  initOfflinePos({
    meta: { establishment_id: "est1", operator_id: "opA", operator_code: "ANA", token: "csrf.swA", open_sessions: [] },
    storage: st, sessionStorage: new MemStorage(), initialOnline: true,
    t: (k) => k, fmt: String, navigate: (u) => navs.push(u),
    fetch: async (url) => {
      if (url.endsWith("/context")) return { ok: true, status: 200, type: "basic", json: async () => ({ token: "csrf.swA", establishment_id: "est1", operator_id: "opA", locked, open_sessions: [] }) };
      if (locked) return { ok: false, status: 409, type: "basic", json: async () => ({ key: "pos.error.pin_required" }) };
      return { ok: true, status: 200, type: "basic", json: async () => ({ outcome: "registered", receipt_id: "rec-pin", receipt_number: 9, total_centavos: 1000 }) };
    },
  });
  env.fields.keyInput.value = "K-PIN";
  env.fields.row1.querySelector("[data-pos-product]").value = "p3";
  env.fields.cashAmt.value = "10,00";
  await env.form.emit("submit");
  assert.equal(env.fields.keyInput.value, "K-PIN");
  locked = false;
  globalThis.window.dispatchEvent(new CustomEvent("pos:operator-unlocked", { detail: { operator_id: "opA", token: "csrf.swA" } }));
  await settle();
  assert.notEqual(env.fields.keyInput.value, "K-PIN");
  assert.equal(navs.at(-1), "/dashboard/pos/receipts/rec-pin");
  env.restoreTimers();
}

// 11. Finding 29: provisional receipt Total/Troco carry data-i18n.
{
  const env = makeFakeEnv();
  renderProvisional(env.provisionalBox, {
    storeName: "Cafe", operatorCode: "ANA", soldAt: "2026-12-28T10:00:00Z", timeZone: "UTC",
    totalCentavos: 1000, changeCentavos: 500, lines: [{ qty: 1, label: "Cafe", addons: [] }],
  }, { t: (k) => k, fmt: String, locale: "pt-BR" });
  const dts = env.provisionalBox.descendants().filter((e) => e.tagName === "DT");
  assert.deepEqual(dts.map((d) => d.dataset.i18n), ["pos.receipt.total", "pos.receipt.change"]);
  env.restoreTimers();
}

// 12. Findings 13 & 26: pos-session-guard disables online-only buttons offline and uses server-printed texts.
{
  const env = makeFakeEnv({ initialOnline: true });
  const warn = new FakeEl("div");
  warn.dataset = {
    posSessionWarning: "", posEst: "est1", posSessionId: "s1",
    msgOne: "{count} venda aguardando.", msgMany: "{count} vendas aguardando.",
    confirmOne: "Fechar {count} venda?", confirmMany: "Fechar {count} vendas?",
  };
  const warnText = new FakeEl("span"); warnText.dataset.posSessionWarningText = "";
  warn.append(warnText);
  const blocked = new FakeEl("p"); blocked.dataset.posBlockedNotice = ""; blocked.hidden = true;
  const closeBtn = new FakeEl("button"); closeBtn.dataset.posOnlineOnly = "";
  const st = new MemStorage();
  queue.saveSale(st, "est1", "opA", "KS1", { n: 1, fields: [["cash_session_id", "s1"]], total: 500, sold_at: "2026-12-28T01:00:00Z", state: "waiting" });
  globalThis.document.querySelector = (s) => ({ "[data-pos-session-warning]": warn, "[data-pos-blocked-notice]": blocked }[s] || null);
  globalThis.document.querySelectorAll = (s) => (s === "[data-pos-online-only]" ? [closeBtn] : []);
  initSessionGuard({ storage: st, initialOnline: true, t: (_k, fb) => fb });
  assert.equal(warnText.textContent, "1 venda aguardando.");
  assert.equal(closeBtn.disabled, false);
  globalThis.window.fire("offline");
  assert.equal(closeBtn.disabled, true);
  assert.equal(blocked.hidden, false);
  env.restoreTimers();
}

process.exit(0);
