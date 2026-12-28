// Tests coupon schedule formatting, first-order/schedule UX, and tracking rating UI.
// Usage: node storefront_growth.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const load = name => import("data:text/javascript;base64," +
  readFileSync(join(process.argv[2], name)).toString("base64"));

const { formatCouponSchedule } = await load("storefront-checkout.js");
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
  constructor() {
    this.hidden = false;
    this.textContent = "";
    this.value = "";
    this.disabled = false;
    this.open = false;
    this.children = [];
    this.listeners = {};
    this.classes = new Set();
    this.classList = {
      toggle: (name, on) => on ? this.classes.add(name) : this.classes.delete(name),
    };
  }
  setAttribute() {}
  replaceChildren(...c) { this.children = c; }
  append(...c) { this.children.push(...c); }
  addEventListener(type, fn) { this.listeners[type] = fn; }
  focus() {}
  reset() { this.value = ""; }
  querySelector(sel) {
    if (sel.includes("rating_stars")) return this.checkedRadio || null;
    return null;
  }
  querySelectorAll() { return []; }
}

globalThis.window = { setTimeout: () => 1, clearTimeout() {} };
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

const dict = {
  "storefront.rating_sent_score": "Você avaliou com {stars} de 5 estrelas.",
  "storefront.state_completed": "Concluído",
  "commerce.hours.delivery": "Entrega",
};
const tracking = setupTracking({
  $id,
  t: k => dict[k] || k,
  locale: () => "pt-BR",
  localized: i => i.name || "",
  money: c => `R$ ${(c / 100).toFixed(2)}`,
  request,
  orders: () => [],
  show() {},
});

tracking.open({ order_id: trackingState.order_id, cancel_token: "secret-cancel" });
await new Promise(r => setTimeout(r, 0));
assert.equal($id("sf-track-rating").hidden, false);
assert.equal($id("sf-rating-form").hidden, false);
assert.equal($id("sf-rating-submitted").hidden, true);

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

console.log("storefront_growth.mjs OK");
