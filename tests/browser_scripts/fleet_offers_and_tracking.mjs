// Tests fleet-offers.js and the new courier tracking helpers in storefront-tracking.js.
// Usage: node fleet_offers_and_tracking.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const jsDir = process.argv[2];
const load = (name) =>
  import("data:text/javascript;base64," + readFileSync(join(jsDir, name)).toString("base64"));

const {
  formatApproxCoord3,
  courierLocationMapUrl,
  formatCourierLocationAge,
  setupTracking,
} = await load("storefront-tracking.js");

// Integer rounding to 3 decimals and external Google Maps link validation.
assert.equal(formatApproxCoord3(-23561414), "-23.561");
assert.equal(formatApproxCoord3(-46655881), "-46.656");
assert.equal(formatApproxCoord3(500), "0.001");
assert.equal(
  courierLocationMapUrl({ latitude_e6: -23561000, longitude_e6: -46656000 }),
  "https://www.google.com/maps/search/?api=1&query=-23.561,-46.656"
);
assert.equal(courierLocationMapUrl({ latitude_e6: 91000000, longitude_e6: 0 }), "");
assert.equal(formatCourierLocationAge(1000, 1020, (k) => (k.endsWith("_now") ? "agora" : "")), "agora");
assert.equal(formatCourierLocationAge(1000, 1060, (k) => (k.endsWith("_one") ? "há 1 minuto" : "")), "há 1 minuto");
assert.equal(
  formatCourierLocationAge(1000, 1180, (k) => (k.endsWith("_other") ? "há {minutes} minutos" : "")),
  "há 3 minutos"
);

// Old published bundle lacking new keys renders nothing instead of error.internal.
class FakeEl {
  constructor(tag = "div") {
    this.tagName = tag;
    this.hidden = false;
    this.open = false;
    this.textContent = "";
    this.children = [];
    this.dataset = {};
    this.listeners = {};
  }
  replaceChildren(...c) { this.children = c; }
  append(...c) { this.children.push(...c); }
  setAttribute() {}
  addEventListener(type, fn) { this.listeners[type] = fn; }
  focus() {}
  close() { this.open = false; }
}
const els = new Map();
const $id = (id) => {
  if (!els.has(id)) els.set(id, new FakeEl());
  return els.get(id);
};
globalThis.document = {
  hidden: false,
  activeElement: null,
  createElement: (tag) => new FakeEl(tag),
  createTextNode: (text) => ({ textContent: text }),
  addEventListener() {},
};
globalThis.window = { setTimeout: () => 1, clearTimeout() {} };
const tracking = setupTracking({
  $id,
  t: (k) => (k === "storefront.state_ready" ? "Pronto" : k === "commerce.hours.delivery" ? "Entrega" : "ERROR_INTERNAL"),
  textOr: (k, fb) => (k === "storefront.state_ready" ? "Pronto" : k === "commerce.hours.delivery" ? "Entrega" : fb),
  localized: (i) => i.name,
  money: (c) => `R$ ${c}`,
  orders: () => [],
  show() {},
  request: async () => ({
    response: { ok: true, status: 200, headers: new Map([["ETag", '"e1"']]) },
    body: {
      order_id: "0123456789abcdef0123456789abcdef",
      order_number: 7,
      fulfillment: "delivery",
      state: "ready",
      can_cancel: false,
      server_now_unix: 1020,
      totals: { total_centavos: 1000 },
      items: [{ name: "Pizza", quantity: 1 }],
      proof_code: "4821",
      courier: { status: "picked_up", first_name: "Ana", location: { latitude_e6: -23561000, longitude_e6: -46656000, recorded_at_unix: 1000 } },
    },
  }),
});
tracking.open({ order_id: "0123456789abcdef0123456789abcdef" });
await new Promise((r) => setImmediate(r));
const rendered = JSON.stringify($id("sf-track-body").children);
assert.ok(!rendered.includes("ERROR_INTERNAL"), rendered);
assert.ok(!rendered.includes("4821"), "missing label renders nothing");

// Finding 14: age refreshes on 304 and uses server_now_unix offset instead of a skewed device clock.
const origNow = Date.now;
let fakeNowMs = 1_620_000; // 10 minutes fast relative to server_now_unix = 1020.
Date.now = () => fakeNowMs;
let agePollMode = 200;
let agePollFn;
globalThis.window = {
  setTimeout: (fn) => { agePollFn = fn; return 2; },
  clearTimeout() {},
};
const ageEls = new Map();
const $age = (id) => {
  if (!ageEls.has(id)) ageEls.set(id, new FakeEl());
  return ageEls.get(id);
};
const ageDict = {
  "storefront.state_ready": "Pronto",
  "commerce.hours.delivery": "Entrega",
  "storefront.courier_status_picked_up": "Saiu para entrega",
  "storefront.courier_location_link": "Ver onde o entregador está",
  "storefront.courier_location_now": "atualizado agora",
  "storefront.courier_location_age_one": "há 1 minuto",
  "storefront.courier_location_age_other": "há {minutes} minutos",
};
const ageTracking = setupTracking({
  $id: $age,
  t: (k) => ageDict[k] || "ERROR_INTERNAL",
  textOr: (k, fb) => ageDict[k] || fb,
  localized: (i) => i.name,
  money: (c) => `R$ ${c}`,
  orders: () => [],
  show() {},
  request: async () =>
    agePollMode === 200
      ? {
          response: { ok: true, status: 200, headers: new Map([["ETag", '"e2"']]) },
          body: {
            order_id: "abcdef0123456789abcdef0123456789",
            order_number: 8,
            fulfillment: "delivery",
            state: "ready",
            can_cancel: false,
            server_now_unix: 1020,
            totals: { total_centavos: 1000 },
            items: [{ name: "Pizza", quantity: 1 }],
            courier: {
              status: "picked_up",
              first_name: "Ana",
              location: { latitude_e6: -23561000, longitude_e6: -46656000, recorded_at_unix: 1000 },
            },
          },
        }
      : { response: { ok: false, status: 304, headers: new Map() }, body: {} },
});
ageTracking.open({ order_id: "abcdef0123456789abcdef0123456789" });
await new Promise((r) => setImmediate(r));
let ageRendered = JSON.stringify($age("sf-track-body").children);
assert.ok(ageRendered.includes("atualizado agora"), ageRendered);
agePollMode = 304;
fakeNowMs += 180_000; // Advance 3 minutes while receiving 304.
await agePollFn();
await new Promise((r) => setImmediate(r));
ageRendered = JSON.stringify($age("sf-track-body").children);
assert.ok(ageRendered.includes("há 3 minutos"), ageRendered);
Date.now = origNow;

// fleet-offers.js: polls every 10s while visible, pauses when hidden, renders safely with textContent,
// chimes only on new offer ID, and stops on 403.
const offersSource = readFileSync(join(jsDir, "fleet-offers.js"), "utf8");
const intervals = new Map();
const listeners = new Map();
let nextId = 1;
let chimeCount = 0;
let pollCalls = 0;
let responseMode = { ok: true, status: 200, redirected: false, offers: [{ id: "o1", neighborhood: "<img src=x>", fee_formatted: "R$ 9,00", expires_at_unix: 2000 }] };

class OfferEl {
  constructor(tag = "div") {
    this.tagName = tag;
    this.dataset = {};
    this.hidden = true;
    this.textContent = "";
    this.children = [];
    this.listeners = {};
  }
  querySelectorAll() { return []; }
  querySelector() { return null; }
  replaceChildren(...c) { this.children = c; }
  append(...c) { this.children.push(...c); }
  setAttribute() {}
  addEventListener(type, fn) { this.listeners[type] = fn; }
}
const listEl = new OfferEl();
const alertEl = new OfferEl();
const soundBtn = new OfferEl();
const rootEl = new OfferEl();
rootEl.dataset.offerCsrf = "csrf-1";
const i18nEl = { textContent: JSON.stringify({ empty: "Vazio", fee_label: "Taxa", neighborhood_label: "Bairro", expires_in: "Expira em {seconds} s", accept: "Aceitar", decline: "Recusar", new_banner: "Nova oferta!", stopped: "Você não está mais recebendo ofertas." }) };

const fakeOfferNow = { ms: 1_950_000 };
vm.runInNewContext(offersSource, {
  URLSearchParams,
  encodeURIComponent,
  Date: { now: () => fakeOfferNow.ms },
  AudioContext: class {
    constructor() { this.state = "suspended"; this.currentTime = 0; this.destination = {}; }
    createOscillator() { chimeCount++; return { frequency: { value: 0 }, connect() { return this; }, start() {}, stop() {} }; }
    createGain() { return { gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} }, connect() { return this; } }; }
    async resume() { this.state = "running"; }
    async suspend() { this.state = "suspended"; }
  },
  document: {
    visibilityState: "visible",
    querySelector(sel) {
      if (sel === "[data-courier-app]") return rootEl;
      if (sel === "[data-courier-offers]") return listEl;
      if (sel === "[data-offer-alert]") return alertEl;
      if (sel === "[data-offer-sound]") return soundBtn;
      return null;
    },
    getElementById: (id) => (id === "qr-fleet-offer-i18n" ? i18nEl : null),
    createElement: (tag) => new OfferEl(tag),
    addEventListener: (type, fn) => listeners.set(type, fn),
  },
  window: {
    setInterval(fn, ms) { intervals.set(nextId, { fn, ms }); return nextId++; },
    clearInterval: (id) => intervals.delete(id),
  },
  fetch: async () => {
    pollCalls++;
    return {
      ok: responseMode.ok,
      status: responseMode.status,
      redirected: responseMode.redirected,
      json: async () => ({ server_now_unix: 1950, offers: responseMode.offers }),
    };
  },
});

await new Promise((r) => setImmediate(r));
assert.equal(pollCalls, 1);
assert.equal(alertEl.hidden, false);
assert.equal(listEl.children.length, 1);
// XSS payload goes strictly to textContent, never parsed as HTML.
assert.equal(listEl.children[0].children[1].textContent, "Bairro: <img src=x>");
// Finding 21: countdown reaching 0 disables Accept button.
const offerCard = listEl.children[0];
const acceptBtn = offerCard.children[3].children[0].children[0];
offerCard.querySelector = (sel) => {
  if (sel === "[data-offer-countdown]") return offerCard.children[2];
  if (sel === 'form[action$="/accept"] button[type="submit"]') return acceptBtn;
  return null;
};
listEl.querySelectorAll = () => [offerCard];
fakeOfferNow.ms = 2_000_000;
for (const entry of [...intervals.values()]) if (entry.ms === 1000) entry.fn();
assert.equal(acceptBtn.disabled, true);
// Enable sound, then confirm 403 stops polling completely, clears list, and shows stopped notice.
await soundBtn.listeners.click();
assert.ok(chimeCount > 0);
responseMode = { ok: false, status: 403, redirected: false, offers: [] };
for (const entry of [...intervals.values()]) if (entry.ms === 10000) await entry.fn();
await new Promise((r) => setImmediate(r));
assert.equal(intervals.size, 0);
assert.equal(listEl.children.length, 0);
assert.equal(alertEl.hidden, false);
assert.equal(alertEl.textContent, "Você não está mais recebendo ofertas.");

// An order completed by hand while the courier is out keeps the page asking, and only then.
{
  let scheduled = 0;
  let step;
  globalThis.document.hidden = false;
  globalThis.window = {
    setTimeout: (fn) => { scheduled += 1; step = fn; return scheduled; },
    clearTimeout() {},
  };
  const answers = [
    { state: "completed", proof_code: "4821", delivery_in_progress: true },
    { state: "completed", delivery_in_progress: true },
    { state: "completed" },
  ];
  const doneEls = new Map();
  const labels = { "storefront.delivery_proof_code_label": "Código de entrega" };
  const $done = (id) => {
    if (!doneEls.has(id)) doneEls.set(id, new FakeEl());
    return doneEls.get(id);
  };
  const page = setupTracking({
    $id: $done,
    t: (k) => labels[k] || k,
    textOr: (k, fb) => labels[k] || fb,
    localized: (i) => i.name,
    money: (c) => `R$ ${c}`,
    orders: () => [],
    show() {},
    request: async () => ({
      response: { ok: true, status: 200, headers: new Map([["ETag", `"d${answers.length}"`]]) },
      body: {
        order_id: "00112233445566778899aabbccddeeff",
        order_number: 9,
        fulfillment: "delivery",
        can_cancel: false,
        totals: { total_centavos: 1000 },
        items: [{ name: "Pizza", quantity: 1 }],
        ...answers.shift(),
      },
    }),
  });
  const settle = () => new Promise((r) => setImmediate(r));
  page.open({ order_id: "00112233445566778899aabbccddeeff" });
  await settle();
  assert.equal(scheduled, 1, "keeps polling while the customer needs the code");
  assert.ok(JSON.stringify($done("sf-track-body").children).includes("4821"));
  step();
  await settle();
  assert.equal(scheduled, 2, "keeps polling while a delivery without a code is open");
  step();
  await settle();
  assert.equal(scheduled, 2, "stops when the delivery ended");
  assert.equal(answers.length, 0);
  page.close();
}
