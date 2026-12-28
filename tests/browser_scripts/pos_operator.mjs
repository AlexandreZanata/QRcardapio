// Browser tests for POS operator quick-switch keypad, token updates, cart confirm, and locked dialog.
// Usage: node pos_operator.mjs <static/js>
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const load = (name) => import(pathToFileURL(join(process.argv[2], name)).href);

class El {
  constructor(tag = "div") {
    this.tagName = tag.toUpperCase();
    this.dataset = {};
    this.attrs = {};
    this.value = "";
    this.hidden = false;
    this.open = false;
    this.textContent = "";
    this.className = "";
    this.classList = {
      contains: (c) => this.className.split(/\s+/).includes(c),
    };
    this.listeners = {};
    this.children = [];
  }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  async emit(type, ev = {}) {
    for (const fn of this.listeners[type] || []) {
      await fn({ preventDefault() {}, ...ev });
    }
  }
  setAttribute(k, v) { this.attrs[k] = v; if (k === "open") this.open = true; }
  getAttribute(k) { return this.attrs[k] ?? ""; }
  removeAttribute(k) { delete this.attrs[k]; if (k === "open") this.open = false; }
  showModal() { this.open = true; }
  close() { this.open = false; }
  focus() {}
  querySelector() { return null; }
  querySelectorAll() { return []; }
}

function makeHarness({ cartProduct = "", locked = false, byPin = true, opId = "op-1", serverText = "" } = {}) {
  const dialog = new El("dialog");
  const form = new El("form");
  const pinInput = new El("input");
  const opSelect = new El("select");
  opSelect.value = opId;
  const errBox = new El("p");
  errBox.textContent = serverText;
  errBox.hidden = !serverText;
  const csrfSwitch = new El("input");
  csrfSwitch.value = "csrf.sw1";
  const posCsrf = new El("input");
  const posForm = new El("form");
  posForm.setAttribute("action", "/dashboard/pos/sales");
  posCsrf.closest = () => posForm;
  posCsrf.value = "csrf.sw1";
  const logoutCsrf = new El("input");
  const logoutForm = new El("form");
  logoutForm.className = "sidebar-logout";
  logoutForm.setAttribute("action", "/logout");
  logoutCsrf.closest = () => logoutForm;
  logoutCsrf.value = "csrf";
  const cartProd = new El("select");
  cartProd.value = cartProduct;
  const saleForm = new El("form");
  saleForm.querySelectorAll = (sel) => (sel === "[data-pos-product]" ? [cartProd] : []);

  const d1 = new El("button"); d1.dataset.posDigit = "4";
  const d2 = new El("button"); d2.dataset.posDigit = "8";
  const clearBtn = new El("button");
  const backBtn = new El("button");
  const openBtn = new El("button");
  const closeBtn = new El("button");

  dialog.querySelector = (sel) => ({
    "[data-pos-switch-form]": form,
    "[data-pos-pin-input]": pinInput,
    "#pos-switch-operator": opSelect,
    "[data-pos-pin-error]": errBox,
    "[data-pos-key-clear]": clearBtn,
    "[data-pos-key-back]": backBtn,
  }[sel] || null);
  dialog.querySelectorAll = (sel) => (sel === "[data-pos-digit]" ? [d1, d2] : []);
  form.querySelector = (sel) => (sel === "input[name='_csrf']" ? csrfSwitch : null);

  const winListeners = {};
  const dispatched = [];
  globalThis.window = {
    addEventListener: (t, fn) => { (winListeners[t] ||= []).push(fn); },
    dispatchEvent: (ev) => {
      dispatched.push(ev.type);
      for (const fn of winListeners[ev.type] || []) fn(ev);
    },
    location: { reload() {} },
  };
  globalThis.CustomEvent = class { constructor(type, init = {}) { this.type = type; this.detail = init.detail; } };
  globalThis.document = {
    readyState: "loading",
    getElementById: (id) => (id === "pos-operator-dialog" ? dialog : null),
    querySelector: (sel) => ({
      "[data-pos-sale-form]": saleForm,
      "[data-pos-switch-form] input[name='_csrf']": csrfSwitch,
    }[sel] || null),
    querySelectorAll: (sel) => ({
      "[data-pos-switch-open]": [openBtn],
      "[data-pos-switch-close]": [closeBtn],
      "form input[name='_csrf']": [posCsrf, logoutCsrf],
    }[sel] || []),
    addEventListener() {},
  };
  return { dialog, form, pinInput, opSelect, errBox, csrfSwitch, posCsrf, logoutCsrf, d1, d2, clearBtn, backBtn, openBtn, closeBtn, dispatched, winListeners };
}

// 1. Keypad, tokens and lock with `initOperator` called by hand. That the page starts it once, after
// DOMContentLoaded, is checked in pos_page_start.mjs.
const { initOperator } = await load("pos-operator.js");

const h1 = makeHarness();
let reloaded = false;
let confirmed = false;
let online = true;
const ctrl = initOperator({
  meta: { operator_id: "op-1", by_pin: true, idle_minutes: 10, locked: false },
  isOnline: () => online,
  t: (k) => k,
  confirm: () => { confirmed = true; return true; },
  reload: () => { reloaded = true; },
  fetch: async (_url, init) => {
    const params = new URLSearchParams(init.body);
    assert.equal(params.get("pin"), "48");
    return { ok: true, status: 200, type: "basic", json: async () => ({ operator_id: "op-1", token: "csrf.sw2" }) };
  },
});
// Second init on the same dialog is a no-op (guard against double registration).
assert.equal(initOperator({ meta: { operator_id: "op-1", by_pin: true, locked: false } }), null);

await h1.openBtn.emit("click");
assert.equal(h1.dialog.open, true);
await h1.d1.emit("click");
assert.equal(h1.pinInput.value, "4");
await h1.d2.emit("click");
assert.equal(h1.pinInput.value, "48");
await h1.backBtn.emit("click");
assert.equal(h1.pinInput.value, "4");
await h1.clearBtn.emit("click");
assert.equal(h1.pinInput.value, "");
// pos:open-pin updates ONLY the switch form token, leaving open POS forms untouched (finding 1 note #1).
globalThis.window.dispatchEvent(new CustomEvent("pos:open-pin", { detail: { key: "pos.pin.dialog_operator_changed", token: "csrf.opB" } }));
assert.equal(h1.csrfSwitch.value, "csrf.opB");
assert.equal(h1.posCsrf.value, "csrf.sw1");

await h1.d1.emit("click");
await h1.d2.emit("click");

// Same-operator unlock when byPin=true keeps page without reload and updates POS tokens (not logout).
await h1.form.emit("submit");
assert.equal(h1.pinInput.value, "");
assert.equal(h1.posCsrf.value, "csrf.sw2");
assert.equal(h1.logoutCsrf.value, "csrf");
assert.equal(h1.dialog.open, false);
assert.equal(reloaded, false);
assert.equal(confirmed, false);

// Offline blocks switching.
online = false;
await h1.openBtn.emit("click");
assert.equal(h1.errBox.hidden, false);
assert.equal(h1.errBox.textContent, "pos.offline.switch_blocked");
ctrl.closeDialog();

// 2. Cart confirm runs BEFORE POST when switching operator; cancel sends NO fetch (finding 4).
const h2 = makeHarness({ cartProduct: "p1", opId: "op-2" });
let fetchCalls = 0;
let confirmAnswer = false;
let h2Reloaded = false;
initOperator({
  meta: { operator_id: "op-1", by_pin: true, idle_minutes: 10, locked: false },
  isOnline: () => true,
  t: (k) => k,
  confirm: () => confirmAnswer,
  reload: () => { h2Reloaded = true; },
  fetch: async () => {
    fetchCalls += 1;
    return { ok: true, status: 200, type: "basic", json: async () => ({ operator_id: "op-2", token: "csrf.swB" }) };
  },
});
h2.pinInput.value = "4829";
await h2.form.emit("submit");
assert.equal(fetchCalls, 0);
assert.equal(h2Reloaded, false);

confirmAnswer = true;
h2.pinInput.value = "4829";
await h2.form.emit("submit");
assert.equal(fetchCalls, 1);
assert.equal(h2Reloaded, true);
assert.equal(h2.dispatched.includes("pos:internal-nav"), true);

// 3. Manager signed in without PIN (byPin=false) entering own PIN must confirm and reload (finding 5).
const h3 = makeHarness({ cartProduct: "p1", byPin: false, opId: "op-mgr" });
let h3Confirmed = false;
let h3Reloaded = false;
let h3Fetched = 0;
initOperator({
  meta: { operator_id: "op-mgr", by_pin: false, idle_minutes: 10, locked: false },
  isOnline: () => true,
  t: (k) => k,
  confirm: () => { h3Confirmed = true; return true; },
  reload: () => { h3Reloaded = true; },
  fetch: async () => {
    h3Fetched += 1;
    return { ok: true, status: 200, type: "basic", json: async () => ({ operator_id: "op-mgr", token: "csrf.mgrPin" }) };
  },
});
h3.pinInput.value = "4829";
await h3.form.emit("submit");
assert.equal(h3Confirmed, true);
assert.equal(h3Fetched, 1);
assert.equal(h3Reloaded, true);

// 4. Locked page keeps server-rendered error text (no raw key) and allows closing dialog (findings 24, 25).
const h4 = makeHarness({ locked: true, serverText: "A sessão do operador expirou." });
const lockedCtrl = initOperator({
  meta: { operator_id: "", by_pin: true, idle_minutes: 10, locked: true },
  isOnline: () => true,
  t: () => "",
});
assert.equal(h4.dialog.open, true);
assert.equal(h4.errBox.textContent, "A sessão do operador expirou.");
lockedCtrl.closeDialog();
assert.equal(h4.dialog.open, false);

process.exit(0);
