// Runs the storefront cart, memory and checkout against a fake page and a fake server.
// Usage: node storefront_checkout.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const load = name => import("data:text/javascript;base64," +
  readFileSync(join(process.argv[2], name)).toString("base64"));
const { createCart, readLocal, writeLocal, combineHalfPrice, validHalfCandidates, showProductOptions } = await load("storefront-cart.js");
const { createCheckoutMemory } = await load("storefront-memory.js");
const { createSchedule, formatScheduleDateLabel } = await load("storefront-schedule.js");
const { formatTrackingScheduled } = await load("storefront-tracking.js");
const { setupCheckout } = await load("storefront-checkout.js");

const CODE = "ABCD2345";

class Storage {
  constructor() { return new Proxy(this, {}); }
  getItem(key) { return Object.hasOwn(this, key) ? this[key] : null; }
  setItem(key, value) { this[key] = String(value); }
  removeItem(key) { delete this[key]; }
}

class Field {
  constructor(name = "", type = "text") {
    Object.assign(this, { name, type, value: "", checked: false, hidden: false, required: false });
    Object.assign(this, { dataset: {}, listeners: {}, options: [], textContent: "" });
  }
  get childElementCount() { return this.children?.length ?? 0; }
  replaceChildren(...children) { this.children = children; this.options = []; }
  append(...children) { (this.children ??= []).push(...children); }
  add(option) { this.options.push(option); if (this.options.length === 1) this.value = option.value; }
  addEventListener(type, listener) { this.listeners[type] = listener; }
  fire(type) { return this.listeners[type]?.({ preventDefault() {} }); }
  contains() { return false; }
  focus() {}
}

const FIELDS = {
  "sf-zone-select": "zone_id", "sf-payment-method": "payment_method", "sf-coupon-input": "coupon_code",
  "sf-loyalty-opt-in-input": "loyalty_opt_in",
};
const NAMES = ["customer_name", "customer_phone", "street", "number", "complement", "city", "uf", "cep",
  "reference", "note", "website", "change_for"];

globalThis.FormData = class {
  constructor(form) {
    this.entries = form.fields
      .filter(field => (field.type !== "checkbox" && field.type !== "radio") || field.checked)
      .map(field => [field.name, field.type === "checkbox" ? "1" : field.value]);
  }
  get(name) { return this.entries.find(([key]) => key === name)?.[1] ?? null; }
  [Symbol.iterator]() { return this.entries[Symbol.iterator](); }
};
globalThis.Option = class { constructor(text, value) { Object.assign(this, { text, value }); } };
globalThis.history = { replaceState() { globalThis.location.hash = ""; } };
globalThis.window = { addEventListener() {} };
globalThis.document = { createElement: () => new Field(), activeElement: null, body: null };

/** The part of the server that matters here: single-use coupon, idempotency key and rate limit. */
function createServer() {
  const server = { orders: [], attempts: new Map(), couponUsed: false, next: "answer", soldOut: false, loyalty: true };
  const price = coupon => {
    const applied = coupon === CODE && !server.couponUsed;
    const status = server.soldOut || !coupon ? {} : { coupon: { status: applied ? "applied" : "invalid" } };
    const discount = applied && !server.soldOut ? 1000 : 0;
    return {
      catalog_version: 7, open_now: true, issues: [], lines: [{ available: !server.soldOut }],
      items_subtotal_centavos: 5000, discount_centavos: discount, delivery_fee_centavos: 0,
      total_centavos: 5000 - discount, loyalty_program_active: server.loyalty, ...status,
    };
  };
  const reply = (status, body) => ({ response: { ok: status < 400, status }, body });
  server.request = async (path, payload, options) => {
    if (path === "/quotes") return reply(200, price(payload.coupon_code));
    const behaviour = server.next;
    server.next = "answer";
    if (behaviour === "never arrives") throw new Error("offline");
    if (behaviour === "rate limit") return reply(429, { code: "error.rate_limited" });
    const key = options.headers["Idempotency-Key"];
    const body = JSON.stringify(payload);
    const known = server.attempts.get(key);
    let answer;
    if (known) {
      answer = known.body === body ? reply(201, known.order) : reply(409, { code: "commerce.idempotency_mismatch" });
    } else {
      const now = price(payload.coupon_code);
      if (now.coupon?.status === "invalid" || now.total_centavos !== payload.expected_total_centavos || server.soldOut) {
        answer = reply(409, { quote: now });
      } else {
        const order = { order_id: "order-" + (server.orders.length + 1), payload };
        server.orders.push(order);
        server.attempts.set(key, { body, order });
        if (now.coupon) server.couponUsed = true;
        answer = reply(201, order);
      }
    }
    if (behaviour === "answer is lost") throw new Error("offline");
    return answer;
  };
  return server;
}

/** Opens the store in a tab. Reuse `tab` to reload the page. */
function openPage(server, tab = { local: new Storage(), session: new Storage() }, hash = "") {
  globalThis.localStorage = tab.local;
  globalThis.sessionStorage = tab.session;
  globalThis.location = { hash, pathname: "/s/loja/", search: "" };
  const elements = new Map();
  const $id = id => {
    if (!elements.has(id)) elements.set(id, new Field(FIELDS[id], id === "sf-loyalty-opt-in-input" ? "checkbox" : "text"));
    return elements.get(id);
  };
  const form = $id("sf-checkout-form");
  form.fields = [...Object.keys(FIELDS).map($id), ...NAMES.map(name => new Field(name))];
  form.elements = { namedItem: name => form.fields.find(field => field.name === name) };
  form.reset = () => form.fields.forEach(field => { field.value = ""; field.checked = false; });
  $id("sf-checkout-section").hidden = true;
  const page = { tab, form, $id, mode: "delivery", completed: [] };
  const cart = createCart("est", 7);
  const checkout = setupCheckout({
    data: {
      establishment_id: "est", zones: [{ id: "zone", neighborhood: "Centro", city: "Cuiabá", fee_centavos: 0 }],
      payments: { accept_cash: true, accept_card_on_delivery: true },
    },
    $id, t: key => key, locale: () => "pt-BR", money: String, localized: item => item.name, productFor: () => undefined, cart,
    request: server.request, configuration: () => ({ mode: page.mode, catalogVersion: 7 }),
    chooseMode: mode => { page.mode = mode; }, online: () => true, cartChanged() {},
    complete: order => page.completed.push(order.order_id),
    memory: createCheckoutMemory("est"), readLocal, writeLocal, createSchedule,
  });
  checkout.localize();
  checkout.setMode();
  Object.assign(page, {
    cart, checkout,
    field: name => form.elements.namedItem(name),
    error: () => $id("sf-checkout-error").textContent,
    async open() { $id("sf-checkout-section").hidden = false; checkout.open(); await settle(); },
    async send() { await form.fire("submit"); await settle(); },
    fill() {
      const values = { zone_id: "zone", customer_name: "Ana", customer_phone: "65999990000", street: "Rua A",
        number: "10", city: "Cuiabá", uf: "MT", payment_method: "card_on_delivery", note: "sem cebola" };
      for (const [name, value] of Object.entries(values)) page.field(name).value = value;
    },
  });
  return page;
}
const settle = () => new Promise(resolve => setImmediate(resolve));
const line = id => ({ product_id: id, variation_id: null, quantity: 1, options: [] });

/** A filled checkout with the coupon of the loyalty card, ready to send. */
async function readyToSend(server, hash = "#cupom=" + CODE.toLowerCase()) {
  const page = openPage(server, undefined, hash);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  assert.equal(page.error(), "");
  return page;
}
const payloads = server => server.orders.map(order => order.payload);

// A lost answer, then the page refreshes the quote and the customer sends again: one order.
{
  const server = createServer();
  const page = await readyToSend(server);
  server.next = "answer is lost";
  await page.send();
  assert.equal(page.error(), "storefront.unconfirmed_send");
  await page.checkout.refreshQuote();
  assert.equal(page.error(), "storefront.unconfirmed_send");
  await page.send();
  assert.deepEqual([server.orders.length, page.completed], [1, ["order-1"]]);
  assert.equal(page.tab.session.getItem("qrc:attempt:est"), null, "customer data leaves with the answer");
  assert.equal(page.tab.session.getItem("qrc:coupon:est"), null);
}

// The same after a reload: the form, the mode, the coupon and the price come back.
{
  const server = createServer();
  const first = await readyToSend(server);
  first.field("loyalty_opt_in").checked = true;
  server.next = "answer is lost";
  await first.send();
  const page = openPage(server, first.tab);
  await page.open();
  assert.equal(page.error(), "storefront.unconfirmed_send");
  assert.deepEqual([page.field("street").value, page.field("loyalty_opt_in").checked], ["Rua A", true]);
  await page.send();
  assert.deepEqual([server.orders.length, page.completed], [1, ["order-1"]]);
}

// The cart changes and comes back to the same items: the first key is used again.
for (const hash of ["", "#cupom=" + CODE]) {
  const server = createServer();
  const page = await readyToSend(server, hash);
  server.next = "answer is lost";
  await page.send();
  page.cart.update([line("pizza"), line("suco")]);
  page.cart.update([line("pizza")]);
  await page.checkout.refreshQuote();
  await page.send();
  assert.deepEqual([server.orders.length, page.completed], [1, ["order-1"]]);
}

// The rate limit answers before the server looks at the key, so the attempt is kept.
{
  const server = createServer();
  const page = await readyToSend(server);
  server.next = "answer is lost";
  await page.send();
  server.next = "rate limit";
  await page.send();
  assert.equal(page.error(), "error.rate_limited");
  await page.checkout.refreshQuote();
  await page.send();
  assert.deepEqual([server.orders.length, page.completed.length], [1, 1]);
}

// A correction made after a send that never arrived is the one that counts.
{
  const server = createServer();
  const page = await readyToSend(server);
  page.field("loyalty_opt_in").checked = true;
  server.next = "never arrives";
  await page.send();
  page.field("street").value = "Rua B";
  page.field("loyalty_opt_in").checked = false;
  await page.checkout.refreshQuote();
  await page.send();
  const [sent] = payloads(server);
  assert.deepEqual([sent.address.street, sent.loyalty_opt_in, server.orders.length], ["Rua B", false, 1]);
}

// The same correction when the first send did arrive: the customer is told, and nothing is duplicated.
{
  const server = createServer();
  const page = await readyToSend(server);
  server.next = "answer is lost";
  await page.send();
  page.field("street").value = "Rua B";
  await page.send();
  assert.equal(page.$id("sf-idempotency-warning").hidden, false);
  assert.equal(server.orders.length, 1);
}

// An item that ran out says nothing about the coupon: the code stays, also after a reload.
{
  const server = createServer();
  const first = await readyToSend(server);
  server.soldOut = true;
  await first.send();
  assert.equal(first.field("coupon_code").value, CODE);
  server.soldOut = false;
  const page = openPage(server, first.tab);
  assert.equal(page.field("coupon_code").value, CODE);
  assert.equal(page.$id("sf-coupon-banner").hidden, false);
}

// A real refusal of the order clears the code. So does an empty field.
{
  const server = createServer();
  const page = await readyToSend(server);
  server.couponUsed = true;
  await page.send();
  assert.equal(page.error(), "storefront.invalid_coupon");
  assert.deepEqual([page.field("coupon_code").value, page.$id("sf-coupon-banner").hidden], ["", true]);

  const other = await readyToSend(createServer());
  other.field("coupon_code").value = "";
  other.$id("sf-coupon-input").fire("input");
  assert.equal(openPage(server, other.tab).field("coupon_code").value, "");
}

// A code typed by the customer is never remembered, as in a store without loyalty.
{
  const server = createServer();
  const page = await readyToSend(server, "");
  page.field("coupon_code").value = "BEM10";
  page.$id("sf-coupon-input").fire("change");
  await settle();
  assert.equal(page.$id("sf-coupon-banner").hidden, true);
  assert.equal(openPage(server, page.tab).field("coupon_code").value, "");
}

// Half-and-half pricing (integer half-up) and candidate filtering match server rules.
{
  assert.equal(combineHalfPrice("highest", 4000, 4501), 4501);
  assert.equal(combineHalfPrice("average", 4000, 4501), 4251);
  assert.equal(combineHalfPrice("average", 1000, 1001), 1001);
  const cal = {
    id: "cal", half_and_half: true, is_available: true, price_centavos: 4000,
    variations: [{ id: "cm", name: "Média", price_centavos: 4000, is_available: true }],
    addon_groups: [{ id: "shared", min_select: 0, max_select: 1 }],
  };
  const por = {
    id: "por", half_and_half: true, is_available: true, price_centavos: 4501,
    variations: [{ id: "pm", name: " média ", price_centavos: 4501, is_available: true }],
    addon_groups: [{ id: "shared", min_select: 0, max_select: 1 }],
  };
  const unmarked = { ...por, id: "unm", half_and_half: false };
  const soldOut = { ...por, id: "out", is_available: false };
  const wrongSize = {
    ...por, id: "big",
    variations: [{ id: "pg", name: "Grande", price_centavos: 6000, is_available: true }],
  };
  const extraReq = {
    ...por, id: "req",
    addon_groups: [{ id: "extra", min_select: 1, max_select: 1 }],
  };
  const candidates = validHalfCandidates(cal, cal.variations[0], [cal, por, unmarked, soldOut, wrongSize, extraReq]);
  assert.deepEqual(candidates.map(c => [c.product.id, c.variation.id]), [["por", "pm"]]);
  // Point 15: a product whose variations are all sold out must NOT match a variationless product.
  const noVars = {
    id: "plain", half_and_half: true, is_available: true, price_centavos: 3000,
    variations: [], addon_groups: [],
  };
  const allVarsSoldOut = {
    id: "all-out", half_and_half: true, is_available: true, price_centavos: 3500,
    variations: [{ id: "vo1", name: "Média", price_centavos: 3500, is_available: false }],
    addon_groups: [],
  };
  assert.deepEqual(validHalfCandidates(noVars, null, [noVars, allVarsSoldOut]), []);
  assert.deepEqual(validHalfCandidates(allVarsSoldOut, null, [noVars, allVarsSoldOut]), []);
  // Point 14: half-and-half select uses label.sf-field > span + select (no fieldset legend), hidden together.
  {
    const makeNode = (tag = "div") => {
      const node = new Field();
      node.tagName = tag.toUpperCase();
      node.className = "";
      node.children = [];
      node.replaceChildren = (...kids) => { node.children = kids; node.options = kids; };
      node.append = (...kids) => { node.children.push(...kids); };
      node.querySelectorAll = () => [];
      return node;
    };
    const prevCreate = globalThis.document.createElement;
    globalThis.document.createElement = tag => makeNode(tag);
    globalThis.document.createTextNode = text => ({ textContent: text });
    const modalOptions = makeNode("div");
    const modalError = makeNode("p");
    const modalTitle = makeNode("h3");
    const modalForm = makeNode("form");
    const dialog = {
      querySelector: sel => ({
        "form": modalForm,
        "#sf-modal-options": modalOptions,
        "#sf-modal-error": modalError,
        "#sf-modal-title": modalTitle,
      })[sel],
      showModal() {},
      close() {},
    };
    showProductOptions(
      dialog,
      { ...noVars, addon_groups: [] },
      { t: k => k, localized: i => i.name, money: String },
      () => true,
      { categoryProducts: [noVars], halfPricingRule: "highest" },
    );
    assert.equal(modalOptions.children.length, 1);
    const halfLabel = modalOptions.children[0];
    assert.equal(halfLabel.tagName, "LABEL");
    assert.equal(halfLabel.className, "sf-field");
    assert.equal(halfLabel.hidden, true);
    assert.equal(halfLabel.children[0].tagName, "SPAN");
    assert.equal(halfLabel.children[0].textContent, "storefront.half_and_half_label");
    assert.equal(halfLabel.children[1].tagName, "SELECT");
    globalThis.document.createElement = prevCreate;
  }
  // Old cart lines without `half` still coexist cleanly.
  const cart = createCart("est-halves", 1);
  cart.update([
    line("cal"),
    { product_id: "cal", variation_id: "cm", quantity: 1, options: [], half: { product_id: "por", variation_id: "pm" } },
  ]);
  assert.equal(cart.lines.length, 2);
  assert.equal(cart.lines[0].half, undefined);
  assert.equal(cart.lines[1].half.product_id, "por");
}

// Scheduling: closed store with scheduling enabled lets customer fetch slots and submit scheduled_for.
{
  const slot = "2026-12-27T01:00:00Z";
  const server = {
    orders: [],
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        return {
          response: { ok: true, status: 200 },
          body: { slots: [{ scheduled_for: slot, local_date: "2026-12-26", local_time: "21:00" }] },
        };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: false, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0,
            total_centavos: 5000,
          },
        };
      }
      server.orders.push(payload);
      return { response: { ok: true, status: 201 }, body: { order_id: "sched-1" } };
    },
  };
  const elements = new Map();
  const $id = id => {
    if (!elements.has(id)) {
      const type = id === "sf-when-scheduled" || id === "sf-when-asap" ? "radio" : "text";
      elements.set(id, new Field(FIELDS[id] || id, type));
    }
    return elements.get(id);
  };
  const form = $id("sf-checkout-form");
  form.fields = [...Object.keys(FIELDS).map($id), ...NAMES.map(name => new Field(name))];
  form.elements = { namedItem: name => form.fields.find(field => field.name === name) };
  form.reset = () => form.fields.forEach(field => { field.value = ""; field.checked = false; });
  globalThis.localStorage = new Storage();
  globalThis.sessionStorage = new Storage();
  const cart = createCart("est-sched", 7);
  cart.update([line("pizza")]);
  const completed = [];
  const checkout = setupCheckout({
    data: {
      establishment_id: "est-sched",
      zones: [{ id: "zone", neighborhood: "Centro", city: "Manaus", fee_centavos: 0 }],
      schedule: { scheduling_enabled: true },
      payments: { accept_cash: true },
    },
    $id, t: key => key, locale: () => "pt-BR", money: String, localized: item => item.name, productFor: () => undefined,
    cart, request: server.request, configuration: () => ({ mode: "pickup", catalogVersion: 7 }),
    chooseMode() {}, online: () => true, cartChanged() {}, complete: o => completed.push(o.order_id),
    memory: createCheckoutMemory("est-sched"), readLocal, writeLocal, createSchedule,
  });
  checkout.localize();
  $id("sf-when-scheduled").checked = true;
  $id("sf-when-scheduled").fire("change");
  await settle();
  await settle();
  assert.equal($id("sf-schedule-time").value, slot);
  assert.equal($id("sf-checkout-error").textContent, "");
  form.elements.namedItem("customer_name").value = "Ana";
  form.elements.namedItem("customer_phone").value = "92999990000";
  await form.fire("submit");
  await settle();
  assert.deepEqual(completed, ["sched-1"]);
  assert.equal(server.orders[0].scheduled_for, slot);
}

// Helper for scheduling scenarios (points 9-13).
function openScheduledPage(server, {
  tab = { local: new Storage(), session: new Storage() },
  mode = "pickup",
  isOnline = () => true,
  catalogVersion = 7,
  t = key => key,
  locale = "pt-BR",
} = {}) {
  globalThis.localStorage = tab.local;
  globalThis.sessionStorage = tab.session;
  globalThis.location = { hash: "", pathname: "/s/loja/", search: "" };
  const elements = new Map();
  const $id = id => {
    if (!elements.has(id)) {
      const type = id === "sf-when-scheduled" || id === "sf-when-asap" ? "radio" : "text";
      elements.set(id, new Field(FIELDS[id] || id, type));
    }
    return elements.get(id);
  };
  $id("sf-when-asap").name = "when";
  $id("sf-when-asap").value = "asap";
  $id("sf-when-asap").checked = true;
  $id("sf-when-scheduled").name = "when";
  $id("sf-when-scheduled").value = "scheduled";
  $id("sf-schedule-date").name = "schedule_date";
  $id("sf-schedule-time").name = "scheduled_for";
  const form = $id("sf-checkout-form");
  form.fields = [
    ...Object.keys(FIELDS).map($id),
    $id("sf-when-asap"),
    $id("sf-when-scheduled"),
    $id("sf-schedule-date"),
    $id("sf-schedule-time"),
    ...NAMES.map(name => new Field(name)),
  ];
  form.elements = { namedItem: name => form.fields.find(field => field.name === name) };
  form.reset = () => form.fields.forEach(field => { field.value = ""; field.checked = false; });
  $id("sf-checkout-section").hidden = true;
  const page = { tab, form, $id, mode, locale, completed: [] };
  const cart = createCart("est-sched-x", catalogVersion);
  const checkout = setupCheckout({
    data: {
      establishment_id: "est-sched-x",
      zones: [{ id: "zone", neighborhood: "Centro", city: "Manaus", fee_centavos: 0 }],
      schedule: { scheduling_enabled: true },
      payments: { accept_cash: true },
    },
    $id, t, locale: () => page.locale, money: String, localized: item => item.name, productFor: () => undefined,
    cart, request: server.request, configuration: () => ({ mode: page.mode, catalogVersion }),
    chooseMode: m => { page.mode = m; }, online: isOnline, cartChanged() {},
    complete: o => page.completed.push(o.order_id),
    memory: createCheckoutMemory("est-sched-x"), readLocal, writeLocal, createSchedule,
  });
  checkout.localize();
  page.cart = cart;
  page.checkout = checkout;
  page.fill = () => {
    form.elements.namedItem("customer_name").value = "Ana";
    form.elements.namedItem("customer_phone").value = "92999990000";
    form.elements.namedItem("payment_method").value = "cash";
  };
  page.open = async () => { $id("sf-checkout-section").hidden = false; checkout.open(); await settle(); await settle(); await settle(); };
  page.send = async () => { await form.fire("submit"); await settle(); await settle(); };
  return page;
}

// Point 9: after delivery.slot_unavailable, mode change, or reopen, a missing previously chosen slot
// keeps the day (if it still has times), selects "" ("storefront.choose_slot"), keeps the error, and
// keeps the submit button disabled until the customer chooses a new slot.
{
  const s1 = "2026-12-27T01:00:00Z";
  const s2 = "2026-12-27T01:30:00Z";
  let available = [
    { scheduled_for: s1, local_date: "2026-12-26", local_time: "21:00" },
    { scheduled_for: s2, local_date: "2026-12-26", local_time: "21:30" },
  ];
  let refuseFirstOrder = true;
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) return { response: { ok: true, status: 200 }, body: { slots: available } };
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      if (refuseFirstOrder) {
        refuseFirstOrder = false;
        available = [{ scheduled_for: s2, local_date: "2026-12-26", local_time: "21:30" }];
        return { response: { ok: false, status: 422 }, body: { code: "delivery.slot_unavailable" } };
      }
      return { response: { ok: true, status: 201 }, body: { order_id: "sched-ok" } };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  // First-time customer gets the first slot automatically.
  assert.equal(page.$id("sf-schedule-time").value, s1);
  assert.equal(page.$id("sf-place-order-btn").disabled, false);

  await page.send();
  // Refused slot vanished; day stays, empty first option selected, error kept, button disabled.
  assert.equal(page.$id("sf-schedule-date").value, "2026-12-26");
  assert.equal(page.$id("sf-schedule-time").options[0].value, "");
  assert.equal(page.$id("sf-schedule-time").options[0].text, "storefront.choose_slot");
  assert.equal(page.$id("sf-schedule-time").value, "");
  assert.equal(page.$id("sf-checkout-error").textContent, "delivery.slot_unavailable");
  assert.equal(page.$id("sf-place-order-btn").disabled, true);

  // Reopening still refuses silent replacement.
  await page.open();
  assert.equal(page.$id("sf-schedule-time").value, "");
  assert.equal(page.$id("sf-place-order-btn").disabled, true);

  // Mode change still refuses silent replacement.
  page.checkout.setMode();
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-time").value, "");
  assert.equal(page.$id("sf-place-order-btn").disabled, true);

  // Selecting s2 explicitly enables submit and completes the order.
  page.$id("sf-schedule-time").value = s2;
  page.$id("sf-schedule-time").fire("change");
  await settle();
  assert.equal(page.$id("sf-checkout-error").textContent, "");
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  await page.send();
  assert.deepEqual(page.completed, ["sched-ok"]);
}

// Point 10: lost answer on scheduled order -> reload -> slot no longer in /slots -> pinned slot stays
// selected and resend returns the exact same order with the same key and body.
{
  const slot = "2026-12-27T01:00:00Z";
  let slotsGone = false;
  let slotsFail = false;
  let loseNext = true;
  const attempts = new Map();
  const orders = [];
  const server = {
    request: async (path, payload, options) => {
      if (path.startsWith("/slots?mode=")) {
        if (slotsFail) return { response: { ok: false, status: 500 }, body: {} };
        return {
          response: { ok: true, status: 200 },
          body: { slots: slotsGone ? [] : [{ scheduled_for: slot, local_date: "2026-12-26", local_time: "21:00" }] },
        };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      const key = options.headers["Idempotency-Key"];
      const bodyStr = JSON.stringify(payload);
      if (attempts.has(key)) {
        assert.equal(attempts.get(key).bodyStr, bodyStr, "retry body must be identical");
        return { response: { ok: true, status: 201 }, body: attempts.get(key).order };
      }
      const order = { order_id: "sched-retry-1" };
      orders.push({ key, payload });
      attempts.set(key, { bodyStr, order });
      if (loseNext) { loseNext = false; throw new Error("network lost"); }
      return { response: { ok: true, status: 201 }, body: order };
    },
  };
  const first = openScheduledPage(server);
  first.cart.update([line("pizza")]);
  first.fill();
  await first.open();
  first.$id("sf-when-scheduled").checked = true;
  first.$id("sf-when-asap").checked = false;
  first.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  await first.send();
  assert.equal(first.$id("sf-checkout-error").textContent, "storefront.unconfirmed_send");

  // Reload tab after the slot vanished from /slots.
  slotsGone = true;
  const second = openScheduledPage(server, { tab: first.tab });
  await second.open();
  assert.equal(second.$id("sf-schedule-time").value, slot);
  assert.equal(second.$id("sf-schedule-fields").hidden, false);
  assert.equal(second.$id("sf-checkout-error").textContent, "storefront.unconfirmed_send");
  assert.equal(second.$id("sf-place-order-btn").disabled, false);

  // Even when /slots returns 500, the pinned slot remains selectable and selected.
  slotsFail = true;
  second.checkout.reconnect();
  await settle(); await settle();
  assert.equal(second.$id("sf-schedule-time").value, slot);
  assert.equal(second.$id("sf-place-order-btn").disabled, false);

  await second.send();
  assert.deepEqual([orders.length, second.completed], [1, ["sched-retry-1"]]);
  assert.equal(second.tab.session.getItem("qrc:attempt:est-sched-x"), null);
}

// Point 11: switching to "Agendar" while /slots is still loading aborts/clears the immediate quote,
// and submit() refuses to send when scheduled time is empty or differs from quote.scheduled_for.
{
  let resolveSlots;
  let holdNextSlots = false;
  let orderPosts = 0;
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        if (holdNextSlots) return new Promise(resolve => { resolveSlots = resolve; });
        return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: [] } };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      orderPosts += 1;
      return { response: { ok: true, status: 201 }, body: { order_id: "never" } };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  assert.equal(page.$id("sf-place-order-btn").disabled, false);

  holdNextSlots = true;
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  // While /slots is pending, old quote must be cleared and button disabled.
  assert.equal(page.$id("sf-place-order-btn").disabled, true);
  await page.send();
  assert.equal(orderPosts, 0);
  resolveSlots({ response: { ok: true, status: 200 }, body: { slots: [] } });
  await settle();
}

// Point 12: failed /slots shows its error key instead of storefront.no_slots, refreshQuote does not
// loop /slots, and reconnect reloads slots once online again.
{
  let slotCalls = 0;
  let slotMode = "500";
  const slot = "2026-12-27T01:00:00Z";
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        slotCalls += 1;
        if (slotMode === "500") return { response: { ok: false, status: 500 }, body: {} };
        if (slotMode === "429") return { response: { ok: false, status: 429 }, body: { code: "error.rate_limited" } };
        if (slotMode === "offline") throw new Error("offline");
        return { response: { ok: true, status: 200 }, body: { slots: [{ scheduled_for: slot, local_date: "2026-12-26", local_time: "21:00" }] } };
      }
      return {
        response: { ok: true, status: 200 },
        body: {
          catalog_version: 7, open_now: true, scheduling_enabled: true,
          scheduled_for: payload.scheduled_for || null,
          issues: [], lines: [{ available: true }],
          items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
        },
      };
    },
  };
  let onlineFlag = true;
  const page = openScheduledPage(server, { isOnline: () => onlineFlag });
  page.cart.update([line("pizza")]);
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-empty").textContent, "error.internal");
  assert.equal(page.$id("sf-checkout-error").textContent, "error.internal");

  const callsBeforeRefresh = slotCalls;
  await page.checkout.refreshQuote();
  assert.equal(slotCalls, callsBeforeRefresh, "refreshQuote must not reload /slots");

  slotMode = "429";
  page.checkout.reconnect();
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-empty").textContent, "error.rate_limited");

  onlineFlag = false;
  slotMode = "offline";
  page.checkout.reconnect();
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-empty").textContent, "storefront.offline");

  onlineFlag = true;
  slotMode = "ok";
  page.checkout.reconnect();
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-time").value, slot);
  assert.equal(page.$id("sf-schedule-empty").hidden, true);
}

// Point 13: closed store with scheduling on and untouched choice opens with "Agendar" selected and
// storefront.closed_can_schedule note. Picking "O quanto antes" keeps that choice and shows
// storefront.closed_choose_schedule.
{
  const slot = "2026-12-27T01:00:00Z";
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        return {
          response: { ok: true, status: 200 },
          body: { slots: [{ scheduled_for: slot, local_date: "2026-12-26", local_time: "21:00" }] },
        };
      }
      return {
        response: { ok: true, status: 200 },
        body: {
          catalog_version: 7, open_now: false, scheduling_enabled: true,
          scheduled_for: payload.scheduled_for || null,
          issues: [], lines: [{ available: true }],
          items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
        },
      };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  await page.open();
  await settle();
  assert.equal(page.$id("sf-when-scheduled").checked, true);
  assert.equal(page.$id("sf-when-asap").checked, false);
  assert.equal(page.$id("sf-schedule-time").value, slot);
  assert.equal(page.$id("sf-schedule-note").hidden, false);
  assert.equal(page.$id("sf-schedule-note").textContent, "storefront.closed_can_schedule");
  assert.equal(page.$id("sf-checkout-error").textContent, "");

  page.$id("sf-when-asap").checked = true;
  page.$id("sf-when-scheduled").checked = false;
  page.$id("sf-when-asap").fire("change");
  await settle(); await settle();
  // Never flips back after the customer chose ASAP.
  assert.equal(page.$id("sf-when-asap").checked, true);
  assert.equal(page.$id("sf-when-scheduled").checked, false);
  assert.equal(page.$id("sf-checkout-error").textContent, "storefront.closed_choose_schedule");
}

// Review 2, Point 1: a time picked while /slots loads (on reopen, mode change, or reconnect)
// must stay selected and the order must carry the newly picked time.
for (const trigger of ["open", "setMode", "reconnect"]) {
  const s18 = "2026-12-26T22:00:00Z";
  const s19 = "2026-12-26T23:00:00Z";
  const list = [
    { scheduled_for: s18, local_date: "2026-12-26", local_time: "18:00" },
    { scheduled_for: s19, local_date: "2026-12-26", local_time: "19:00" },
  ];
  let holdNext = false;
  let releaseHeld;
  let slotStatus = 200;
  const sent = [];
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        if (holdNext) {
          holdNext = false;
          return new Promise(resolve => { releaseHeld = resolve; });
        }
        if (slotStatus !== 200) return { response: { ok: false, status: slotStatus }, body: {} };
        return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: list } };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      sent.push(payload);
      return { response: { ok: true, status: 201 }, body: { order_id: "held-" + trigger } };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  page.$id("sf-schedule-time").value = s18;
  page.$id("sf-schedule-time").fire("change");
  await settle();

  if (trigger === "reconnect") {
    slotStatus = 500;
    page.checkout.setMode();
    await settle(); await settle();
    slotStatus = 200;
    // Restore the two options so the customer can pick 19:00 while reconnect reloads.
    page.$id("sf-schedule-time").replaceChildren();
    page.$id("sf-schedule-time").add(new Option("18:00", s18));
    page.$id("sf-schedule-time").add(new Option("19:00", s19));
    page.$id("sf-schedule-time").value = s18;
  }
  holdNext = true;
  if (trigger === "open") page.checkout.open();
  if (trigger === "setMode") page.checkout.setMode();
  if (trigger === "reconnect") page.checkout.reconnect();
  await settle();
  page.$id("sf-schedule-time").value = s19;
  page.$id("sf-schedule-time").fire("change");
  await settle();
  releaseHeld({ response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: list } });
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-time").value, s19, `${trigger} reverted time`);
  assert.equal(page.$id("sf-place-order-btn").disabled, false, `${trigger} disabled submit`);
  await page.send();
  assert.equal(sent.length, 1);
  assert.equal(sent[0].scheduled_for, s19, `${trigger} sent wrong slot`);
}

// Review 2, Point 2: after an unconfirmed send at 18:00, choosing 19:00 and changing mode keeps
// 19:00 (or asks the customer when 19:00 is unavailable), never reverting silently to 18:00.
for (const deliveryHas19 of [true, false]) {
  const s18 = "2026-12-26T22:00:00Z";
  const s19 = "2026-12-26T23:00:00Z";
  let loseOnce = true;
  const sent = [];
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        const isDelivery = path.includes("mode=delivery");
        const slots = isDelivery && !deliveryHas19
          ? [{ scheduled_for: s18, local_date: "2026-12-26", local_time: "18:00" }]
          : [
            { scheduled_for: s18, local_date: "2026-12-26", local_time: "18:00" },
            { scheduled_for: s19, local_date: "2026-12-26", local_time: "19:00" },
          ];
        return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots } };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      sent.push(payload);
      if (loseOnce) { loseOnce = false; throw new Error("network lost"); }
      return { response: { ok: true, status: 201 }, body: { order_id: "after-pick" } };
    },
  };
  const page = openScheduledPage(server, { mode: "pickup" });
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  await page.send();
  assert.equal(page.$id("sf-checkout-error").textContent, "storefront.unconfirmed_send");

  page.$id("sf-schedule-time").value = s19;
  page.$id("sf-schedule-time").fire("change");
  await settle();
  page.mode = "delivery";
  page.$id("sf-zone-select").value = "zone";
  page.checkout.setMode();
  await settle(); await settle();
  if (deliveryHas19) {
    assert.equal(page.$id("sf-schedule-time").value, s19);
    assert.equal(page.$id("sf-place-order-btn").disabled, false);
  } else {
    assert.equal(page.$id("sf-schedule-time").value, "");
    assert.equal(page.$id("sf-checkout-error").textContent, "delivery.slot_unavailable");
    assert.equal(page.$id("sf-place-order-btn").disabled, true);
  }
}

// Review 2, Point 3: closed store in delivery mode without a zone opens with "Agendar", times,
// and note (via /slots open_now), independent of the zone check. Same on setMode().
{
  const slot = "2026-12-27T01:00:00Z";
  let quotesCalled = 0;
  let slotsCalls = 0;
  const server = {
    request: async path => {
      if (path.startsWith("/slots?mode=")) {
        slotsCalls += 1;
        return {
          response: { ok: true, status: 200 },
          body: {
            open_now: false, today: "2026-12-26",
            slots: [{ scheduled_for: slot, local_date: "2026-12-26", local_time: "21:00" }],
          },
        };
      }
      quotesCalled += 1;
      throw new Error("quotes must not be called without a zone");
    },
  };
  const page = openScheduledPage(server, { mode: "delivery" });
  page.cart.update([line("pizza")]);
  await page.open();
  assert.equal(slotsCalls, 1);
  assert.equal(quotesCalled, 0);
  assert.equal(page.$id("sf-when-scheduled").checked, true);
  assert.equal(page.$id("sf-when-asap").checked, false);
  assert.equal(page.$id("sf-schedule-time").value, slot);
  assert.equal(page.$id("sf-schedule-note").hidden, false);
  assert.equal(page.$id("sf-schedule-note").textContent, "storefront.closed_can_schedule");
  assert.equal(page.$id("sf-checkout-error").textContent, "storefront.choose_zone");

  // Also test setMode() switching from an open pickup mode to a closed delivery mode with no zone.
  const other = openScheduledPage({
    request: async path => {
      if (path.startsWith("/slots?mode=pickup")) {
        return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: [{ scheduled_for: slot, local_date: "2026-12-26", local_time: "21:00" }] } };
      }
      if (path.startsWith("/slots?mode=delivery")) {
        return { response: { ok: true, status: 200 }, body: { open_now: false, today: "2026-12-26", slots: [{ scheduled_for: slot, local_date: "2026-12-26", local_time: "21:00" }] } };
      }
      return {
        response: { ok: true, status: 200 },
        body: {
          catalog_version: 7, open_now: true, scheduling_enabled: true, scheduled_for: null,
          issues: [], lines: [{ available: true }],
          items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
        },
      };
    },
  }, { mode: "pickup" });
  other.cart.update([line("pizza")]);
  await other.open();
  assert.equal(other.$id("sf-when-asap").checked, true);
  other.mode = "delivery";
  other.checkout.setMode();
  await settle(); await settle();
  assert.equal(other.$id("sf-when-scheduled").checked, true);
  assert.equal(other.$id("sf-schedule-time").value, slot);
  assert.equal(other.$id("sf-schedule-note").textContent, "storefront.closed_can_schedule");
}

// Review 2, Point 4: changing day twice without touching time keeps automatic first time and
// enabled button; changing day after an own choice picks the same clock time or first time with
// no error; automatic time disappearing on mode change picks first time with no error; lost answer
// on automatic time still pins and retries that time.
{
  const d1a = "2026-12-26T22:00:00Z";
  const d1b = "2026-12-26T23:00:00Z";
  const d2a = "2026-12-27T22:00:00Z";
  const d2b = "2026-12-27T23:00:00Z";
  let modeList = [
    { scheduled_for: d1a, local_date: "2026-12-26", local_time: "18:00" },
    { scheduled_for: d1b, local_date: "2026-12-26", local_time: "19:00" },
    { scheduled_for: d2a, local_date: "2026-12-27", local_time: "18:00" },
    { scheduled_for: d2b, local_date: "2026-12-27", local_time: "19:00" },
  ];
  let loseOnce = false;
  const sent = [];
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: modeList } };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      sent.push(payload);
      if (loseOnce) { loseOnce = false; throw new Error("lost"); }
      return { response: { ok: true, status: 201 }, body: { order_id: "auto-retry" } };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-time").value, d1a);

  // Change day twice without touching the time field.
  page.$id("sf-schedule-date").value = "2026-12-27";
  page.$id("sf-schedule-date").fire("change");
  await settle();
  assert.equal(page.$id("sf-schedule-time").value, d2a);
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  page.$id("sf-schedule-date").value = "2026-12-26";
  page.$id("sf-schedule-date").fire("change");
  await settle();
  assert.equal(page.$id("sf-schedule-time").value, d1a);
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  await page.checkout.refreshQuote();
  assert.equal(page.$id("sf-checkout-error").textContent, "");

  // Automatic time disappears on change of mode -> first time of new list, no error.
  modeList = [{ scheduled_for: d1b, local_date: "2026-12-26", local_time: "19:00" }];
  page.checkout.setMode();
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-time").value, d1b);
  assert.equal(page.$id("sf-checkout-error").textContent, "");
  assert.equal(page.$id("sf-place-order-btn").disabled, false);

  // With an own choice, changing day picks the same clock time when available, else first time.
  modeList = [
    { scheduled_for: d1a, local_date: "2026-12-26", local_time: "18:00" },
    { scheduled_for: d1b, local_date: "2026-12-26", local_time: "19:00" },
    { scheduled_for: d2a, local_date: "2026-12-27", local_time: "18:00" },
    { scheduled_for: d2b, local_date: "2026-12-27", local_time: "19:00" },
  ];
  page.checkout.setMode();
  await settle(); await settle();
  page.$id("sf-schedule-time").value = d1b;
  page.$id("sf-schedule-time").fire("change");
  await settle();
  page.$id("sf-schedule-date").value = "2026-12-27";
  page.$id("sf-schedule-date").fire("change");
  await settle();
  assert.equal(page.$id("sf-schedule-time").value, d2b);
  assert.equal(page.$id("sf-checkout-error").textContent, "");
  await page.checkout.refreshQuote();
  assert.equal(page.$id("sf-checkout-error").textContent, "");

  // Missing same clock time on day 2 falls back to first time of day 2 without error.
  modeList = [
    { scheduled_for: d1a, local_date: "2026-12-26", local_time: "18:00" },
    { scheduled_for: d1b, local_date: "2026-12-26", local_time: "19:00" },
    { scheduled_for: d2a, local_date: "2026-12-27", local_time: "18:00" },
  ];
  page.checkout.setMode();
  await settle(); await settle();
  page.$id("sf-schedule-date").value = "2026-12-26";
  page.$id("sf-schedule-date").fire("change");
  await settle();
  page.$id("sf-schedule-time").value = d1b;
  page.$id("sf-schedule-time").fire("change");
  await settle();
  page.$id("sf-schedule-date").value = "2026-12-27";
  page.$id("sf-schedule-date").fire("change");
  await settle();
  assert.equal(page.$id("sf-schedule-time").value, d2a);
  assert.equal(page.$id("sf-checkout-error").textContent, "");

  // Lost answer on an automatic time still pins and retries that exact slot.
  const autoPage = openScheduledPage(server);
  autoPage.cart.update([line("pizza")]);
  autoPage.fill();
  await autoPage.open();
  autoPage.$id("sf-when-scheduled").checked = true;
  autoPage.$id("sf-when-asap").checked = false;
  autoPage.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  loseOnce = true;
  await autoPage.send();
  assert.equal(autoPage.$id("sf-checkout-error").textContent, "storefront.unconfirmed_send");
  modeList = [{ scheduled_for: d2a, local_date: "2026-12-27", local_time: "18:00" }];
  autoPage.checkout.setMode();
  await settle(); await settle();
  assert.equal(autoPage.$id("sf-schedule-time").value, d1a);
  assert.equal(autoPage.$id("sf-place-order-btn").disabled, false);
}

// Review 2, Point 5: closed store with empty /slots list or failed /slots hides the friendly note,
// and ASAP on a closed store with confirmed empty list says delivery.closed.
{
  let slotAnswer = { response: { ok: true, status: 200 }, body: { open_now: false, today: "2026-12-26", slots: [] } };
  const server = {
    request: async path => {
      if (path.startsWith("/slots?mode=")) return slotAnswer;
      return {
        response: { ok: true, status: 200 },
        body: {
          catalog_version: 7, open_now: false, scheduling_enabled: true, scheduled_for: null,
          issues: [], lines: [{ available: true }],
          items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
        },
      };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  await page.open();
  assert.equal(page.$id("sf-when-asap").checked, true);
  assert.equal(page.$id("sf-checkout-error").textContent, "delivery.closed");
  assert.equal(page.$id("sf-schedule-note").hidden, true);
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-note").hidden, true);
  assert.equal(page.$id("sf-schedule-empty").textContent, "storefront.no_slots");
  assert.equal(page.$id("sf-place-order-btn").disabled, true);

  slotAnswer = { response: { ok: false, status: 500 }, body: {} };
  page.checkout.reconnect();
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-note").hidden, true);
  assert.equal(page.$id("sf-schedule-empty").textContent, "error.internal");
}

// Review 2, Point 6: day option labels use today from server response + Intl weekday in page
// locale (pt-BR and en) and preserve selection across localize().
{
  const dict = {
    "pt-BR": { "storefront.today": "Hoje", "storefront.tomorrow": "Amanhã" },
    en: { "storefront.today": "Today", "storefront.tomorrow": "Tomorrow" },
  };
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        return {
          response: { ok: true, status: 200 },
          body: {
            open_now: true, today: "2026-12-26",
            slots: [
              { scheduled_for: "2026-12-26T22:00:00Z", local_date: "2026-12-26", local_time: "18:00" },
              { scheduled_for: "2026-12-27T22:00:00Z", local_date: "2026-12-27", local_time: "18:00" },
              { scheduled_for: "2026-12-28T22:00:00Z", local_date: "2026-12-28", local_time: "18:00" },
            ],
          },
        };
      }
      return {
        response: { ok: true, status: 200 },
        body: {
          catalog_version: 7, open_now: true, scheduling_enabled: true,
          scheduled_for: payload.scheduled_for || null,
          issues: [], lines: [{ available: true }],
          items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
        },
      };
    },
  };
  let page;
  page = openScheduledPage(server, { locale: "pt-BR", t: key => dict[page?.locale || "pt-BR"]?.[key] || key });
  page.cart.update([line("pizza")]);
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  const monPt = new Intl.DateTimeFormat("pt-BR", { weekday: "short", timeZone: "UTC" })
    .format(new Date(Date.UTC(2026, 11, 28, 12, 0, 0)));
  assert.deepEqual(
    page.$id("sf-schedule-date").options.map(o => o.text),
    ["Hoje · 26/12", "Amanhã · 27/12", `${monPt} · 28/12`],
  );
  page.$id("sf-schedule-date").value = "2026-12-28";
  page.$id("sf-schedule-date").fire("change");
  await settle();
  page.locale = "en";
  page.checkout.localize();
  const monEn = new Intl.DateTimeFormat("en", { weekday: "short", timeZone: "UTC" })
    .format(new Date(Date.UTC(2026, 11, 28, 12, 0, 0)));
  assert.deepEqual(
    page.$id("sf-schedule-date").options.map(o => o.text),
    ["Today · 26 Dec", "Tomorrow · 27 Dec", `${monEn} · 28 Dec`],
  );
  assert.equal(page.$id("sf-schedule-date").value, "2026-12-28");
  assert.equal(page.$id("sf-schedule-time").value, "2026-12-28T22:00:00Z");
}

// Review 2, Point 7: two days, time chosen by hand on day 2, only that time removed from /slots:
// both setMode() and open() keep day 2, empty time, show delivery.slot_unavailable, and disable submit.
{
  const d1a = "2026-12-26T22:00:00Z";
  const d2a = "2026-12-27T22:00:00Z";
  const d2b = "2026-12-27T23:00:00Z";
  const full = [
    { scheduled_for: d1a, local_date: "2026-12-26", local_time: "18:00" },
    { scheduled_for: d2a, local_date: "2026-12-27", local_time: "18:00" },
    { scheduled_for: d2b, local_date: "2026-12-27", local_time: "19:00" },
  ];
  const withoutD2a = [
    { scheduled_for: d1a, local_date: "2026-12-26", local_time: "18:00" },
    { scheduled_for: d2b, local_date: "2026-12-27", local_time: "19:00" },
  ];
  for (const check of ["setMode", "open"]) {
    let list = full;
    const server = {
      request: async (path, payload) => {
        if (path.startsWith("/slots?mode=")) {
          return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: list } };
        }
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      },
    };
    const page = openScheduledPage(server);
    page.cart.update([line("pizza")]);
    page.fill();
    await page.open();
    page.$id("sf-when-scheduled").checked = true;
    page.$id("sf-when-asap").checked = false;
    page.$id("sf-when-scheduled").fire("change");
    await settle(); await settle();
    page.$id("sf-schedule-date").value = "2026-12-27";
    page.$id("sf-schedule-date").fire("change");
    await settle();
    page.$id("sf-schedule-time").value = d2a;
    page.$id("sf-schedule-time").fire("change");
    await settle();
    assert.equal(page.$id("sf-schedule-time").value, d2a);

    list = withoutD2a;
    if (check === "setMode") {
      page.checkout.setMode();
      await settle(); await settle();
    } else {
      await page.open();
    }
    assert.equal(page.$id("sf-schedule-date").value, "2026-12-27", `${check} lost day 2`);
    assert.equal(page.$id("sf-schedule-time").value, "", `${check} replaced missing slot`);
    assert.equal(page.$id("sf-checkout-error").textContent, "delivery.slot_unavailable", `${check} missing error`);
    assert.equal(page.$id("sf-place-order-btn").disabled, true, `${check} left submit enabled`);
  }
}
// Another mode, before any choice of time: the price of the first mode is not valid while /slots loads.
{
  let release;
  let hold = false;
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        if (hold) return new Promise(resolve => { release = resolve; });
        return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: [] } };
      }
      const total = payload.fulfillment === "delivery" ? 5800 : 5000;
      return {
        response: { ok: true, status: 200 },
        body: {
          catalog_version: 7, open_now: true, scheduled_for: null, issues: [], lines: [{ available: true }],
          items_subtotal_centavos: 5000, discount_centavos: 0,
          delivery_fee_centavos: total - 5000, total_centavos: total,
        },
      };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  await page.open();
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  hold = true;
  page.mode = "delivery";
  page.$id("sf-zone-select").value = "zone";
  page.checkout.setMode();
  await settle();
  assert.equal(page.$id("sf-place-order-btn").disabled, true);
  assert.equal(page.$id("sf-quote-box").hidden, true);
  release({ response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: [] } });
  await settle(); await settle();
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  assert.equal(page.$id("sf-quote-box").hidden, false);
}

// Final pass, Finding 1: /slots pending during submit must be aborted, and reconnect() during
// submit must be ignored so the form is never rewritten under an active/unconfirmed send.
{
  const s1 = "2026-12-26T22:00:00Z";
  const s2 = "2026-12-26T23:00:00Z";
  let releaseSlots;
  let rejectSlots;
  let holdSlots = false;
  let orderMode = "fail";
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        if (holdSlots) {
          return new Promise((resolve, reject) => {
            releaseSlots = resolve;
            rejectSlots = reject;
          });
        }
        return {
          response: { ok: true, status: 200 },
          body: { open_now: true, today: "2026-12-26", slots: [{ scheduled_for: s1, local_date: "2026-12-26", local_time: "18:00" }] },
        };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      if (orderMode === "fail") throw new Error("offline");
      if (orderMode === "slot_gone") return { response: { ok: false, status: 422 }, body: { code: "delivery.slot_unavailable" } };
      if (orderMode === "closed") return { response: { ok: false, status: 422 }, body: { code: "delivery.closed" } };
      return { response: { ok: true, status: 201 }, body: { order_id: "f1-ok" } };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  // Variant 1: reopen with /slots held, get quote, submit while both drop -> button still resends.
  holdSlots = true;
  page.$id("sf-checkout-section").hidden = false;
  page.checkout.open();
  await settle();
  page.$id("sf-schedule-time").value = s1;
  await page.checkout.refreshQuote();
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  const submitting = page.form.fire("submit");
  page.checkout.reconnect();
  rejectSlots?.(new Error("dropped"));
  await submitting;
  await settle(); await settle();
  assert.equal(page.$id("sf-checkout-error").textContent, "storefront.unconfirmed_send");
  assert.equal(page.$id("sf-schedule-fields").hidden, false);
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  holdSlots = false;
  orderMode = "ok";
  await page.send();
  assert.deepEqual(page.completed, ["f1-ok"]);

  // Variant 2: /slots resolves without s1 during submit, /orders refuses with slot_unavailable.
  let v2Slots = [{ scheduled_for: s1, local_date: "2026-12-26", local_time: "18:00" }];
  let v2Hold = false;
  let v2Release;
  const p2 = openScheduledPage({
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        if (v2Hold) return new Promise(resolve => { v2Release = resolve; });
        return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: v2Slots } };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      return { response: { ok: false, status: 422 }, body: { code: "delivery.slot_unavailable" } };
    },
  });
  p2.cart.update([line("pizza")]);
  p2.fill();
  await p2.open();
  p2.$id("sf-when-scheduled").checked = true;
  p2.$id("sf-when-asap").checked = false;
  p2.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  v2Hold = true;
  p2.checkout.open();
  await settle();
  await p2.checkout.refreshQuote();
  const sub2 = p2.form.fire("submit");
  v2Slots = [{ scheduled_for: s2, local_date: "2026-12-26", local_time: "19:00" }];
  v2Hold = false;
  v2Release?.({ response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: v2Slots } });
  await sub2;
  await settle(); await settle();
  assert.equal(p2.$id("sf-checkout-error").textContent, "delivery.slot_unavailable");
  assert.equal(p2.$id("sf-schedule-time").value, "");

  // Variant 3: ASAP submitted while initial /slots is pending with open_now=false -> stays ASAP.
  let release3;
  const p3 = openScheduledPage({
    request: async path => {
      if (path.startsWith("/slots?mode=")) return new Promise(resolve => { release3 = resolve; });
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true, scheduled_for: null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      return { response: { ok: false, status: 422 }, body: { code: "delivery.closed" } };
    },
  });
  p3.cart.update([line("pizza")]);
  p3.fill();
  p3.$id("sf-checkout-section").hidden = false;
  p3.checkout.open();
  await settle();
  await p3.checkout.refreshQuote();
  const sub3 = p3.form.fire("submit");
  release3({ response: { ok: true, status: 200 }, body: { open_now: false, today: "2026-12-26", slots: [{ scheduled_for: s2, local_date: "2026-12-26", local_time: "19:00" }] } });
  await sub3;
  await settle();
  assert.equal(p3.$id("sf-when-asap").checked, true);
  assert.equal(p3.$id("sf-checkout-error").textContent, "delivery.closed");
}

// Final pass, Finding 2: after a lost ASAP order answer, reopening when closed keeps ASAP and warning.
{
  let closed = false;
  const s1 = "2026-12-26T22:00:00Z";
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        return {
          response: { ok: true, status: 200 },
          body: { open_now: !closed, today: "2026-12-26", slots: [{ scheduled_for: s1, local_date: "2026-12-26", local_time: "18:00" }] },
        };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: !closed, scheduling_enabled: true, scheduled_for: null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      throw new Error("answer lost");
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  await page.send();
  assert.equal(page.$id("sf-checkout-error").textContent, "storefront.unconfirmed_send");
  closed = true;
  await page.open();
  assert.equal(page.$id("sf-when-asap").checked, true);
  assert.equal(page.$id("sf-when-scheduled").checked, false);
  assert.equal(page.$id("sf-checkout-error").textContent, "storefront.unconfirmed_send");
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
}

// Final pass, Finding 3: failed /slots shows its own error (not slot_unavailable), clicking
// "Agendar" retries and restores 19:00, and a server refusal stays visible if the next /slots fails.
{
  const s1 = "2026-12-26T23:00:00Z";
  let slotsFail = false;
  let refuseOrder = false;
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        if (slotsFail) return { response: { ok: false, status: 500 }, body: {} };
        return {
          response: { ok: true, status: 200 },
          body: { open_now: true, today: "2026-12-26", slots: [{ scheduled_for: s1, local_date: "2026-12-26", local_time: "19:00" }] },
        };
      }
      if (path === "/quotes") {
        return {
          response: { ok: true, status: 200 },
          body: {
            catalog_version: 7, open_now: true, scheduling_enabled: true,
            scheduled_for: payload.scheduled_for || null,
            issues: [], lines: [{ available: true }],
            items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
          },
        };
      }
      if (refuseOrder) {
        slotsFail = true;
        return { response: { ok: false, status: 422 }, body: { code: "delivery.slot_unavailable" } };
      }
      return { response: { ok: true, status: 201 }, body: { order_id: "ok" } };
    },
  };
  const page = openScheduledPage(server);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  page.$id("sf-schedule-time").value = s1;
  page.$id("sf-schedule-time").fire("change");
  await settle();

  slotsFail = true;
  await page.open();
  assert.equal(page.$id("sf-checkout-error").textContent, "error.internal");
  assert.equal(page.$id("sf-schedule-fields").hidden, true);
  assert.equal(page.$id("sf-place-order-btn").disabled, true);

  slotsFail = false;
  page.$id("sf-when-scheduled").fire("click");
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-time").value, s1);
  assert.equal(page.$id("sf-place-order-btn").disabled, false);

  // Server refused the slot AND the follow-up /slots fails: refusal stays visible.
  refuseOrder = true;
  await page.send();
  await settle(); await settle();
  assert.equal(page.$id("sf-checkout-error").textContent, "delivery.slot_unavailable");
}

// Final pass, Finding 4: typing in coupon, deleting it, and blurring restores quote and submit.
{
  const server = createServer();
  const page = openPage(server);
  page.cart.update([line("pizza")]);
  page.fill();
  await page.open();
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  page.$id("sf-coupon-input").value = "X";
  page.$id("sf-coupon-input").fire("input");
  assert.equal(page.$id("sf-place-order-btn").disabled, true);
  page.$id("sf-coupon-input").value = "";
  page.$id("sf-coupon-input").fire("input");
  page.$id("sf-coupon-input").fire("blur");
  await settle(); await settle();
  assert.equal(page.$id("sf-place-order-btn").disabled, false);
  assert.equal(page.$id("sf-quote-box").hidden, false);
}

// Final pass, Findings 5 and 11: "storefront.no_slots" stays hidden while /slots is still loading.
{
  let releaseSlots;
  const page = openScheduledPage({
    request: async path => {
      if (path.startsWith("/slots?mode=")) return new Promise(resolve => { releaseSlots = resolve; });
      throw new Error("unexpected quote");
    },
  });
  page.cart.update([line("pizza")]);
  page.$id("sf-checkout-section").hidden = false;
  page.checkout.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle();
  assert.equal(page.$id("sf-schedule-empty").hidden, true);
  await page.checkout.refreshQuote();
  assert.equal(page.$id("sf-checkout-error").textContent, "");
  releaseSlots({ response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots: [] } });
  await settle(); await settle();
  assert.equal(page.$id("sf-schedule-empty").hidden, false);
  assert.equal(page.$id("sf-schedule-empty").textContent, "storefront.no_slots");
  assert.equal(page.$id("sf-checkout-error").textContent, "storefront.no_slots");
}

// Final pass, Finding 6: picking a day without touching time still prompts when that day vanishes.
{
  const d1 = "2026-12-26T22:00:00Z";
  const d2 = "2026-12-27T22:00:00Z";
  let slots = [
    { scheduled_for: d1, local_date: "2026-12-26", local_time: "18:00" },
    { scheduled_for: d2, local_date: "2026-12-27", local_time: "18:00" },
  ];
  const page = openScheduledPage({
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        return { response: { ok: true, status: 200 }, body: { open_now: true, today: "2026-12-26", slots } };
      }
      return {
        response: { ok: true, status: 200 },
        body: {
          catalog_version: 7, open_now: true, scheduling_enabled: true,
          scheduled_for: payload.scheduled_for || null,
          issues: [], lines: [{ available: true }],
          items_subtotal_centavos: 5000, discount_centavos: 0, delivery_fee_centavos: 0, total_centavos: 5000,
        },
      };
    },
  });
  page.cart.update([line("pizza")]);
  await page.open();
  page.$id("sf-when-scheduled").checked = true;
  page.$id("sf-when-asap").checked = false;
  page.$id("sf-when-scheduled").fire("change");
  await settle(); await settle();
  page.$id("sf-schedule-date").value = "2026-12-27";
  page.$id("sf-schedule-date").fire("change");
  await settle();
  assert.equal(page.$id("sf-schedule-time").value, d2);
  slots = [{ scheduled_for: d1, local_date: "2026-12-26", local_time: "18:00" }];
  await page.open();
  assert.equal(page.$id("sf-schedule-time").value, "");
  assert.equal(page.$id("sf-checkout-error").textContent, "storefront.choose_slot");
  assert.equal(page.$id("sf-place-order-btn").disabled, true);
}

// Final pass, Finding 13: English uses DD Mon (both checkout date options and tracking).
{
  const dict = { "storefront.today": "Today", "storefront.tomorrow": "Tomorrow" };
  const t = key => dict[key] || key;
  assert.equal(formatScheduleDateLabel("2027-01-02", "2027-01-02", "en", t), "Today · 02 Jan");
  assert.equal(formatScheduleDateLabel("2027-01-02", "2027-01-02", "pt-BR", t), "Today · 02/01");
  assert.equal(formatScheduleDateLabel("2027-01-02", "2027-01-02", "es", t), "Today · 02/01");
  assert.equal(formatTrackingScheduled({ scheduled_local: "02/01 01:30" }, "en"), "02 Jan 01:30");
  assert.equal(formatTrackingScheduled({ scheduled_local: "02/01 01:30" }, "pt-BR"), "02/01 01:30");
  assert.equal(formatTrackingScheduled({ scheduled_local: "02/01 01:30" }, "es"), "02/01 01:30");
}

// Stage 8: referral code handling (`#indica=`), banners, 409 repriced hint, retry pinning, opt-in gate, and legacy HTML.
{
  const REF = "ABCDEFGHJK";
  const REF2 = "MNPRSTUVWX";
  const makeRefServer = ({ referralActive = true, minOrder = 3000, couponUsed = false } = {}) => {
    const server = { orders: [], attempts: new Map(), referralActive, minOrder, couponUsed, next: "answer" };
    const price = coupon => {
      const applied = coupon === CODE && !server.couponUsed;
      const status = !coupon ? {} : { coupon: { status: applied ? "applied" : "invalid" } };
      return {
        catalog_version: 7, open_now: true, issues: [], lines: [{ available: true }],
        items_subtotal_centavos: 5000, discount_centavos: applied ? 1000 : 0, delivery_fee_centavos: 0,
        total_centavos: applied ? 4000 : 5000, loyalty_program_active: true,
        ...(server.referralActive ? { referral_active: true } : {}),
        ...(server.referralActive && server.minOrder ? { referral_min_order_centavos: server.minOrder } : {}),
        ...status,
      };
    };
    const reply = (status, body) => ({ response: { ok: status < 400, status }, body });
    server.request = async (path, payload, options) => {
      if (path === "/quotes") return reply(200, price(payload.coupon_code));
      const mode = server.next;
      server.next = "answer";
      if (mode === "never arrives") throw new Error("offline");
      if (mode === "answer is lost") {
        const order = { order_id: "ref-" + (server.orders.length + 1), payload };
        server.orders.push(order);
        server.attempts.set(options.headers["Idempotency-Key"], { body: JSON.stringify(payload), order });
        throw new Error("offline");
      }
      const known = server.attempts.get(options.headers["Idempotency-Key"]);
      if (known) {
        return known.body === JSON.stringify(payload)
          ? reply(201, known.order)
          : reply(409, { code: "commerce.idempotency_mismatch" });
      }
      const now = price(payload.coupon_code);
      if (now.coupon?.status === "invalid" || now.total_centavos !== payload.expected_total_centavos) {
        return reply(409, { quote: now });
      }
      const order = { order_id: "ref-" + (server.orders.length + 1), payload };
      server.orders.push(order);
      server.attempts.set(options.headers["Idempotency-Key"], { body: JSON.stringify(payload), order });
      return reply(201, order);
    };
    return server;
  };

  // Code read from hash and removed; banner visible before any quote.
  {
    const server = makeRefServer();
    const page = openPage(server, undefined, "#indica=" + REF.toLowerCase());
    assert.equal(globalThis.location.hash, "");
    assert.equal(page.tab.session.getItem("qrc:ref:est"), REF);
    assert.equal(page.$id("sf-referral-banner").hidden, false);
    assert.equal(page.$id("sf-referral-banner").textContent, "storefront.referral_banner");
  }

  // That first text cannot know the minimum of the store yet, so in every language it says there may be one.
  for (const locale of ["pt-BR", "en", "es"]) {
    const texts = JSON.parse(readFileSync(join(process.argv[2], "../../i18n", locale + ".json"), "utf8"));
    assert.match(texts["storefront.referral_banner"], /m[ií]nim/i, locale);
  }

  // Coupon + referral code together (valid coupon and bad coupon).
  {
    const server = makeRefServer();
    const page = openPage(server, undefined, `#cupom=${CODE}&indica=${REF}`);
    assert.equal(globalThis.location.hash, "");
    assert.equal(page.tab.session.getItem("qrc:coupon:est"), CODE);
    assert.equal(page.tab.session.getItem("qrc:ref:est"), REF);
    const badCoupon = openPage(server, undefined, `#cupom=!!&indica=${REF}`);
    assert.equal(globalThis.location.hash, "");
    assert.equal(badCoupon.tab.session.getItem("qrc:coupon:est"), null);
    assert.equal(badCoupon.tab.session.getItem("qrc:ref:est"), REF);
  }

  // Quote with referral_active shows hint with minimum; 409 keeps hint visible; inactive quote hides both and keeps code.
  {
    const server = makeRefServer({ referralActive: true, minOrder: 3000 });
    const page = openPage(server, undefined, `#cupom=${CODE}&indica=${REF}`);
    page.cart.update([line("pizza")]);
    page.fill();
    await page.open();
    assert.equal(page.$id("sf-referral-banner").textContent, "storefront.referral_banner_min");
    assert.equal(page.$id("sf-referral-hint").hidden, false);
    assert.equal(page.$id("sf-referral-hint").textContent, "storefront.referral_hint_min");
    server.couponUsed = true;
    await page.send();
    assert.equal(page.$id("sf-referral-hint").hidden, false);
    assert.equal(page.$id("sf-referral-banner").hidden, false);
    server.referralActive = false;
    await page.checkout.refreshQuote();
    assert.equal(page.$id("sf-referral-banner").hidden, true);
    assert.equal(page.$id("sf-referral-hint").hidden, true);
    assert.equal(page.tab.session.getItem("qrc:ref:est"), REF);
  }

  // No code sent without opt-in; retry sends the attempt's pinned code even if hash changed; confirmed order clears code.
  {
    const server = makeRefServer();
    const page = await readyToSend(server, "#indica=" + REF);
    page.field("loyalty_opt_in").checked = false;
    await page.send();
    assert.equal(server.orders[0].payload.referral_code, undefined);

    const retryServer = makeRefServer();
    const retryPage = await readyToSend(retryServer, "#indica=" + REF);
    retryPage.field("loyalty_opt_in").checked = true;
    retryServer.next = "answer is lost";
    await retryPage.send();
    retryPage.tab.session.setItem("qrc:ref:est", REF2);
    await retryPage.send();
    assert.equal(retryServer.orders.length, 1);
    assert.equal(retryServer.orders[0].payload.referral_code, REF);
    assert.equal(retryPage.tab.session.getItem("qrc:ref:est"), null);
  }

  // The first send had no opt-in and never arrived. The customer ticks the box and sends again: the code goes along.
  {
    const server = makeRefServer();
    const page = await readyToSend(server, "#indica=" + REF);
    page.field("loyalty_opt_in").checked = false;
    server.next = "never arrives";
    await page.send();
    assert.equal(server.orders.length, 0);
    page.field("loyalty_opt_in").checked = true;
    await page.send();
    assert.equal(server.orders.length, 1);
    assert.deepEqual([server.orders[0].payload.loyalty_opt_in, server.orders[0].payload.referral_code], [true, REF]);
  }

  // Old published page without #sf-referral-banner or #sf-referral-hint still sends code safely.
  {
    const server = makeRefServer();
    globalThis.localStorage = new Storage();
    globalThis.sessionStorage = new Storage();
    globalThis.location = { hash: "#indica=" + REF, pathname: "/s/loja/", search: "" };
    const elements = new Map();
    const $id = id => {
      if (id === "sf-referral-banner" || id === "sf-referral-hint") return null;
      if (!elements.has(id)) elements.set(id, new Field(FIELDS[id], id === "sf-loyalty-opt-in-input" ? "checkbox" : "text"));
      return elements.get(id);
    };
    const form = $id("sf-checkout-form");
    form.fields = [...Object.keys(FIELDS).map($id), ...NAMES.map(name => new Field(name))];
    form.elements = { namedItem: name => form.fields.find(field => field.name === name) };
    form.reset = () => form.fields.forEach(field => { field.value = ""; field.checked = false; });
    $id("sf-checkout-section").hidden = false;
    const cart = createCart("est-old", 7);
    cart.update([line("pizza")]);
    const checkout = setupCheckout({
      data: { establishment_id: "est-old", zones: [{ id: "zone", neighborhood: "Centro", city: "SP", fee_centavos: 0 }], payments: { accept_cash: true } },
      $id, t: k => k, locale: () => "pt-BR", money: String, localized: i => i.name, productFor: () => undefined,
      cart, request: server.request, configuration: () => ({ mode: "pickup", catalogVersion: 7 }),
      chooseMode() {}, online: () => true, cartChanged() {}, complete() {},
      memory: createCheckoutMemory("est-old"), readLocal, writeLocal, createSchedule,
    });
    checkout.localize();
    checkout.open();
    await settle();
    form.elements.namedItem("customer_name").value = "Ana";
    form.elements.namedItem("customer_phone").value = "11999990000";
    form.elements.namedItem("payment_method").value = "cash";
    form.elements.namedItem("loyalty_opt_in").checked = true;
    await form.fire("submit");
    await settle();
    assert.equal(server.orders[0].payload.referral_code, REF);
  }
}
console.log("storefront checkout: ok");
