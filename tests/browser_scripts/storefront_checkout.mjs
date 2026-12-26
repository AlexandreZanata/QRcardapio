// Runs the storefront cart, memory and checkout against a fake page and a fake server.
// Usage: node storefront_checkout.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const load = name => import("data:text/javascript;base64," +
  readFileSync(join(process.argv[2], name)).toString("base64"));
const { createCart, readLocal, writeLocal, combineHalfPrice, validHalfCandidates, showProductOptions } = await load("storefront-cart.js");
const { createCheckoutMemory } = await load("storefront-memory.js");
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
    $id, t: key => key, money: String, localized: item => item.name, productFor: () => undefined, cart,
    request: server.request, configuration: () => ({ mode: page.mode, catalogVersion: 7 }),
    chooseMode: mode => { page.mode = mode; }, online: () => true, cartChanged() {},
    complete: order => page.completed.push(order.order_id),
    memory: createCheckoutMemory("est"), readLocal, writeLocal,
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
    $id, t: key => key, money: String, localized: item => item.name, productFor: () => undefined,
    cart, request: server.request, configuration: () => ({ mode: "pickup", catalogVersion: 7 }),
    chooseMode() {}, online: () => true, cartChanged() {}, complete: o => completed.push(o.order_id),
    memory: createCheckoutMemory("est-sched"), readLocal, writeLocal,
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
function openScheduledPage(server, { tab = { local: new Storage(), session: new Storage() }, mode = "pickup", isOnline = () => true, catalogVersion = 7 } = {}) {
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
  const page = { tab, form, $id, mode, completed: [] };
  const cart = createCart("est-sched-x", catalogVersion);
  const checkout = setupCheckout({
    data: {
      establishment_id: "est-sched-x",
      zones: [{ id: "zone", neighborhood: "Centro", city: "Manaus", fee_centavos: 0 }],
      schedule: { scheduling_enabled: true },
      payments: { accept_cash: true },
    },
    $id, t: key => key, money: String, localized: item => item.name, productFor: () => undefined,
    cart, request: server.request, configuration: () => ({ mode: page.mode, catalogVersion }),
    chooseMode: m => { page.mode = m; }, online: isOnline, cartChanged() {},
    complete: o => page.completed.push(o.order_id),
    memory: createCheckoutMemory("est-sched-x"), readLocal, writeLocal,
  });
  checkout.localize();
  page.cart = cart;
  page.checkout = checkout;
  page.fill = () => {
    form.elements.namedItem("customer_name").value = "Ana";
    form.elements.namedItem("customer_phone").value = "92999990000";
    form.elements.namedItem("payment_method").value = "cash";
  };
  page.open = async () => { $id("sf-checkout-section").hidden = false; checkout.open(); await settle(); await settle(); };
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
  let orderPosts = 0;
  const server = {
    request: async (path, payload) => {
      if (path.startsWith("/slots?mode=")) {
        return new Promise(resolve => { resolveSlots = resolve; });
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
console.log("storefront checkout: ok");
