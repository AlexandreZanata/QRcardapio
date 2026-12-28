// Tests coupon schedule formatting, first-order/schedule UX, and tracking rating UI.
// Usage: node storefront_growth.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const load = name => import("data:text/javascript;base64," +
  readFileSync(join(process.argv[2], name)).toString("base64"));

const { formatCouponSchedule, setupCheckout } = await load("storefront-checkout.js");
const { setupTracking } = await load("storefront-tracking.js");

const WD_PT = {
  "delivery.coupons.wd_mon": "Seg",
  "delivery.coupons.wd_tue": "Ter",
  "delivery.coupons.wd_wed": "Qua",
  "delivery.coupons.wd_thu": "Qui",
  "delivery.coupons.wd_fri": "Sex",
  "delivery.coupons.wd_sat": "Sáb",
  "delivery.coupons.wd_sun": "Dom",
};
const WD_EN = {
  "delivery.coupons.wd_mon": "Mon",
  "delivery.coupons.wd_tue": "Tue",
  "delivery.coupons.wd_wed": "Wed",
  "delivery.coupons.wd_thu": "Thu",
  "delivery.coupons.wd_fri": "Fri",
  "delivery.coupons.wd_sat": "Sat",
  "delivery.coupons.wd_sun": "Sun",
};
const WD_ES = {
  "delivery.coupons.wd_mon": "Lun",
  "delivery.coupons.wd_tue": "Mar",
  "delivery.coupons.wd_wed": "Mié",
  "delivery.coupons.wd_thu": "Jue",
  "delivery.coupons.wd_fri": "Vie",
  "delivery.coupons.wd_sat": "Sáb",
  "delivery.coupons.wd_sun": "Dom",
};

assert.equal(
  formatCouponSchedule({ weekdays_mask: 0b0001111, start_minute: 1080, end_minute: 1320 }, "pt-BR", k => WD_PT[k]),
  "Seg a qui, 18h às 22h",
);
assert.equal(
  formatCouponSchedule({ weekdays_mask: 0b0001111, start_minute: 1080, end_minute: 1320 }, "en", k => WD_EN[k]),
  "Mon to Thu, 18:00 to 22:00",
);
assert.equal(
  formatCouponSchedule({ weekdays_mask: 0b0001111, start_minute: 1080, end_minute: 1320 }, "es", k => WD_ES[k]),
  "Lun a jue, 18:00 a 22:00",
);
assert.equal(
  formatCouponSchedule({ weekdays_mask: 127, start_minute: 1320, end_minute: 120 }, "pt-BR", k => WD_PT[k]),
  "22h às 2h",
);
assert.equal(
  formatCouponSchedule({ weekdays_mask: 0b0001010 }, "pt-BR", k => WD_PT[k]),
  "Ter, qui",
);

// Minimal fake DOM for storefront-tracking.js rating flow + textContent-only XSS safety.
class El {
  constructor(name = "", type = "text") {
    this.name = name;
    this.type = type;
    this.hidden = false;
    this.textContent = "";
    this.value = "";
    this.checked = false;
    this.required = false;
    this.disabled = false;
    this.open = false;
    this.children = [];
    this.options = [];
    this.dataset = {};
    this.listeners = {};
    this.classes = new Set();
    this.classList = {
      toggle: (name, on) => on ? this.classes.add(name) : this.classes.delete(name),
    };
  }
  get childElementCount() { return this.children.length; }
  setAttribute() {}
  removeAttribute() {}
  add(opt) { this.options.push(opt); if (this.options.length === 1) this.value = opt.value; }
  replaceChildren(...c) { this.children = c; this.options = []; }
  append(...c) { this.children.push(...c); }
  addEventListener(type, fn) { this.listeners[type] = fn; }
  fire(type) { return this.listeners[type]?.({ preventDefault() {} }); }
  contains() { return false; }
  matches() { return false; }
  focus() {}
  reset() { this.value = ""; this.checked = false; }
  querySelector(sel) {
    if (sel.includes("rating_stars")) return this.checkedRadio || null;
    return null;
  }
  querySelectorAll() { return []; }
}

globalThis.FormData = class {
  constructor(form) {
    this.entries = (form.fields || [])
      .filter(f => (f.type !== "checkbox" && f.type !== "radio") || f.checked)
      .map(f => [f.name, f.type === "checkbox" ? "1" : f.value]);
  }
  get(name) { return this.entries.find(([k]) => k === name)?.[1] ?? null; }
  [Symbol.iterator]() { return this.entries[Symbol.iterator](); }
};
globalThis.Option = class { constructor(text, value) { Object.assign(this, { text, value }); } };
globalThis.location = { hash: "", pathname: "/s/loja/", search: "" };
globalThis.history = { replaceState() {} };
globalThis.localStorage = { getItem: () => null, setItem() {}, removeItem() {} };
globalThis.sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };

globalThis.window = { setTimeout: () => 1, clearTimeout() {}, addEventListener() {} };
globalThis.document = {
  hidden: false,
  activeElement: null,
  createElement: () => new El(),
  addEventListener() {},
};
Object.defineProperty(globalThis, "navigator", {
  value: { onLine: true, clipboard: null },
  configurable: true,
});

const els = new Map();
const $id = id => {
  if (!els.has(id)) els.set(id, new El());
  return els.get(id);
};

let polls = 0;
const sent = [];
const trackingState = {
  order_id: "0123456789abcdef0123456789abcdef",
  order_number: 42,
  fulfillment: "delivery",
  state: "completed",
  can_cancel: false,
  can_rate: true,
  totals: { total_centavos: 3500 },
  items: [],
};

const request = async (path, payload, options = {}) => {
  if (path.endsWith("/rating")) {
    sent.push({ path, payload });
    trackingState.can_rate = false;
    trackingState.rating = {
      stars: payload.stars,
      comment: payload.comment,
      reply: "<img src=x onerror=alert(1)>Obrigado!",
      replied_at: "2026-12-27T18:00:00Z",
      created_at: "2026-12-27T17:00:00Z",
    };
    return { response: { ok: true, status: 201 }, body: trackingState.rating };
  }
  polls += 1;
  assert.equal(options.headers?.["If-None-Match"], undefined);
  return {
    response: { ok: true, status: 200, headers: { get: () => `"etag-${polls}"` } },
    body: { ...trackingState },
  };
};

const orderOne = {
  order_id: trackingState.order_id,
  cancel_token: "secret-cancel",
  placed_at: "2026-12-27T17:00:00Z",
};
const orderTwo = {
  order_id: "fedcba9876543210fedcba9876543210",
  cancel_token: "secret-two",
  placed_at: "2026-12-27T18:00:00Z",
};
const dict = {
  "storefront.rating_sent_score": "Você avaliou com {stars} de 5 estrelas.",
  "storefront.state_completed": "Concluído",
  "commerce.hours.delivery": "Entrega",
  "storefront.previous_order_item": "Pedido {code}",
};
const tracking = setupTracking({
  $id,
  t: k => dict[k] || k,
  locale: () => "pt-BR",
  localized: i => i.name || "",
  money: c => `R$ ${(c / 100).toFixed(2)}`,
  request,
  orders: () => [orderTwo, orderOne],
  show() {},
});

tracking.open(orderOne);
await new Promise(r => setTimeout(r, 0));
assert.equal($id("sf-track-rating").hidden, false);
assert.equal($id("sf-rating-form").hidden, false);
assert.equal($id("sf-rating-submitted").hidden, true);
assert.equal($id("sf-track-history").hidden, false);
assert.equal($id("sf-track-history-list").children.length, 1);

// Opening order 2 lets the customer click back to order 1 from inside the tracking section.
tracking.open(orderTwo);
await new Promise(r => setTimeout(r, 0));
assert.equal($id("sf-track-history-list").children.length, 1);
$id("sf-track-history-list").children[0].children[0].listeners.click();
await new Promise(r => setTimeout(r, 0));
assert.equal($id("sf-track-rating").hidden, false);

// Submit a rating with XSS characters -> stored and displayed via textContent only.
$id("sf-rating-form").checkedRadio = { value: "5" };
$id("sf-rating-comment").value = "<script>alert(1)</script>Top!";
await $id("sf-rating-form").listeners.submit({ preventDefault() {} });
assert.equal(sent.length, 1);
assert.equal(sent[0].payload.stars, 5);
assert.equal(sent[0].payload.cancel_token, "secret-cancel");
assert.equal($id("sf-rating-form").hidden, true);
assert.equal($id("sf-rating-submitted").hidden, false);
assert.equal($id("sf-rating-score").textContent, "Você avaliou com 5 de 5 estrelas.");
assert.equal($id("sf-rating-text").textContent, "<script>alert(1)</script>Top!");
assert.equal($id("sf-rating-reply-text").textContent, "<img src=x onerror=alert(1)>Obrigado!");

// Legacy HTML without #sf-track-rating works without error.
els.clear();
const legacyEls = new Map();
const legacy$id = id => {
  if (id.startsWith("sf-rating") || id === "sf-track-rating") return null;
  if (!legacyEls.has(id)) legacyEls.set(id, new El());
  return legacyEls.get(id);
};
const legacyTracking = setupTracking({
  $id: legacy$id,
  t: k => dict[k] || k,
  locale: () => "pt-BR",
  localized: i => i.name || "",
  money: c => `R$ ${(c / 100).toFixed(2)}`,
  request,
  orders: () => [],
  show() {},
});
legacyTracking.open({ order_id: trackingState.order_id, cancel_token: "secret-cancel" });
await new Promise(r => setTimeout(r, 0));
assert.equal(legacyEls.get("sf-track-title").textContent, "#42 · Concluído");

// Coupon checkout UX: 409 schedule drops coupon, blockers beat schedule text, localize rebuilds text.
{
  let curLocale = "pt-BR";
  const textMap = {
    "pt-BR": { ...WD_PT, "storefront.coupon_applied": "Cupom aplicado: − {amount}", "storefront.coupon_schedule_only": "Este cupom vale só para pedidos feitos em: {schedule}." },
    en: { ...WD_EN, "storefront.coupon_schedule_only": "This coupon only applies to orders placed on: {schedule}." },
  };
  const cEls = new Map();
  const c$id = id => {
    if (!cEls.has(id)) cEls.set(id, new El());
    return cEls.get(id);
  };
  const fieldMap = {
    "sf-zone-select": "zone_id",
    "sf-payment-method": "payment_method",
    "sf-coupon-input": "coupon_code",
    "sf-loyalty-opt-in-input": "loyalty_opt_in",
  };
  const form = c$id("sf-checkout-form");
  form.fields = Object.entries(fieldMap).map(([id, name]) => {
    const el = c$id(id);
    el.name = name;
    el.type = id === "sf-loyalty-opt-in-input" ? "checkbox" : "text";
    return el;
  });
  for (const name of ["customer_name", "customer_phone", "street", "number", "complement", "city", "uf", "cep", "reference", "note", "website", "change_for"]) {
    form.fields.push(new El(name));
  }
  form.elements = { namedItem: name => form.fields.find(f => f.name === name) };
  form.reset = () => form.fields.forEach(f => { f.value = ""; f.checked = false; });

  const sentOrders = [];
  let quoteIssues = [];
  let orderStatus = 409;
  const sched = { weekdays_mask: 0b0001111, start_minute: 1080, end_minute: 1320 };
  const cReq = async (path, payload) => {
    const q = {
      catalog_version: 1,
      open_now: true,
      issues: quoteIssues,
      lines: [{ available: true }],
      items_subtotal_centavos: 3000,
      discount_centavos: payload.coupon_code === "BOM" ? 300 : 0,
      delivery_fee_centavos: 500,
      total_centavos: 3500,
      ...(payload.coupon_code === "BOM" ? { coupon: { status: "applied" } } : payload.coupon_code ? { coupon: { status: "invalid", reason: "schedule", schedule: sched } } : {}),
    };
    if (path === "/quotes") return { response: { ok: true, status: 200 }, body: q };
    sentOrders.push(payload);
    if (orderStatus === 409 && payload.coupon_code) {
      orderStatus = 201;
      return { response: { ok: false, status: 409 }, body: { quote: q } };
    }
    return { response: { ok: true, status: 201 }, body: { order_id: "ok-1" } };
  };
  let keyCounter = 0;
  const cart = {
    idempotencyKey: "k-1",
    lines: [{ product_id: "p1", variation_id: null, quantity: 1, options: [] }],
    persist() {},
    update(l) { this.lines = l; },
    renewKey() { keyCounter += 1; this.idempotencyKey = "k-" + keyCounter; },
  };
  const memory = {
    attempt: null,
    coupon: "",
    saveAttempt(a) { this.attempt = a; },
    forgetAttempt() { this.attempt = null; },
    saveCoupon(c) { this.coupon = c; return true; },
    forgetCoupon() { this.coupon = ""; },
  };
  const checkout = setupCheckout({
    data: { establishment_id: "e1", zones: [{ id: "z1", neighborhood: "Centro", city: "SP", fee_centavos: 500 }], payments: { accept_cash: true } },
    $id: c$id,
    t: k => textMap[curLocale][k] || k,
    textOr: (k, fb) => textMap[curLocale][k] || fb,
    locale: () => curLocale,
    money: String,
    localized: i => i.name || "",
    productFor: () => ({ name: "Item", variations: [] }),
    cart,
    request: cReq,
    configuration: () => ({ mode: "delivery", catalogVersion: 1 }),
    chooseMode() {},
    online: () => true,
    cartChanged() {},
    complete() {},
    memory,
    readLocal: (_k, fb) => fb,
    writeLocal() {},
    createSchedule: () => ({
      enabled: false,
      isScheduled: () => false,
      selectedSlot: () => null,
      errorKey: () => "",
      hasSlots: () => false,
      emptyConfirmed: () => true,
      setStoreKnownClosed() {},
      renderNote() {},
      restoreAttempt() {},
      onModeChange: () => false,
      onOpen: () => false,
      reconnect: () => false,
      refreshLabels() {},
      bindEvents() {},
      captureForSubmit: () => null,
      abort() {},
      reset() {},
    }),
  });
  c$id("sf-checkout-section").hidden = false;
  checkout.localize();
  form.elements.namedItem("zone_id").value = "z1";
  form.elements.namedItem("coupon_code").value = "SEGQUI";
  form.elements.namedItem("payment_method").value = "cash";

  // Blocking issue beats coupon schedule message.
  quoteIssues = ["delivery.below_minimum"];
  checkout.open();
  await new Promise(r => setTimeout(r, 0));
  assert.equal(c$id("sf-checkout-error").textContent, "delivery.below_minimum");

  // Without other blockers, schedule text is shown, localizes on language switch, and 409 drops coupon.
  quoteIssues = [];
  await checkout.refreshQuote();
  // The message sits beside the code field and is not repeated by the order button.
  assert.equal(c$id("sf-coupon-feedback").textContent, "Este cupom vale só para pedidos feitos em: Seg a qui, 18h às 22h.");
  assert.equal(c$id("sf-coupon-feedback").hidden, false);
  assert.equal(c$id("sf-checkout-error").textContent, "");
  assert.equal(c$id("sf-coupon-applied").hidden, true);
  curLocale = "en";
  checkout.localize();
  assert.equal(c$id("sf-coupon-feedback").textContent, "This coupon only applies to orders placed on: Mon to Thu, 18:00 to 22:00.");
  // Typing another code removes the old answer.
  c$id("sf-coupon-input").fire("input");
  assert.equal(c$id("sf-coupon-feedback").hidden, true);
  await checkout.refreshQuote();

  // Invalid cash change is NOT overwritten by coupon schedule text on localize().
  form.elements.namedItem("change_for").value = "1,00";
  await form.fire("submit");
  assert.equal(c$id("sf-checkout-error").textContent, "commerce.invalid_cash_change");
  checkout.localize();
  assert.equal(c$id("sf-checkout-error").textContent, "commerce.invalid_cash_change");

  // 409 with reason=schedule drops coupon so second submit succeeds without coupon_code!
  form.elements.namedItem("change_for").value = "";
  await form.fire("submit");
  assert.equal(sentOrders.length, 1);
  assert.equal(sentOrders[0].coupon_code, "SEGQUI");
  assert.equal(form.elements.namedItem("coupon_code").value, "");
  await form.fire("submit");
  assert.equal(sentOrders.length, 2);
  assert.equal(sentOrders[1].coupon_code, null);

  // An accepted code says what it takes off, beside the field.
  curLocale = "pt-BR";
  form.elements.namedItem("coupon_code").value = "BOM";
  form.elements.namedItem("payment_method").value = "cash";
  form.elements.namedItem("zone_id").value = "z1";
  cart.lines = [{ product_id: "p1", variation_id: null, quantity: 1, options: [] }];
  c$id("sf-checkout-section").hidden = false;
  checkout.open();
  await checkout.refreshQuote();
  await new Promise(r => setTimeout(r, 0));
  assert.equal(c$id("sf-coupon-applied").textContent, "Cupom aplicado: − 300");
  assert.equal(c$id("sf-coupon-applied").hidden, false);
  assert.equal(c$id("sf-coupon-feedback").hidden, true);
}

console.log("storefront_growth.mjs OK");
