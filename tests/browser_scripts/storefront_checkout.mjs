// Runs the storefront cart, memory and checkout against a fake page and a fake server.
// Usage: node storefront_checkout.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const load = name => import("data:text/javascript;base64," +
  readFileSync(join(process.argv[2], name)).toString("base64"));
const { createCart, readLocal, writeLocal } = await load("storefront-cart.js");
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
    this.entries = form.fields.filter(field => field.type !== "checkbox" || field.checked)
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
console.log("storefront checkout: ok");
