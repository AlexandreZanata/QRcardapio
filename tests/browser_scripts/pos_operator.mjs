// Browser tests for POS operator quick-switch keypad, token updates, and idle timer.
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
  addEventListener(type, fn) {
    (this.listeners[type] ||= []).push(fn);
  }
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

const { initOperator } = await load("pos-operator.js");

const dialog = new El("dialog");
const form = new El("form");
const pinInput = new El("input");
const opSelect = new El("select");
opSelect.value = "op-1";
const errBox = new El("p");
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
globalThis.window = {
  addEventListener: (t, fn) => { (winListeners[t] ||= []).push(fn); },
  dispatchEvent: (ev) => {
    for (const fn of winListeners[ev.type] || []) fn(ev);
  },
  location: { reload() {} },
};
globalThis.CustomEvent = class { constructor(type, init = {}) { this.type = type; this.detail = init.detail; } };
globalThis.document = {
  getElementById: (id) => (id === "pos-operator-dialog" ? dialog : null),
  querySelector: () => null,
  querySelectorAll: (sel) => ({
    "[data-pos-switch-open]": [openBtn],
    "[data-pos-switch-close]": [closeBtn],
    "form input[name='_csrf']": [posCsrf, logoutCsrf],
  }[sel] || []),
  addEventListener() {},
};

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
    return {
      ok: true,
      status: 200,
      type: "basic",
      json: async () => ({ operator_id: "op-1", token: "csrf.sw2" }),
    };
  },
});

// Keypad builds PIN, backspace removes digit, clear empties it.
await openBtn.emit("click");
assert.equal(dialog.open, true);
await d1.emit("click");
await d2.emit("click");
assert.equal(pinInput.value, "48");
await backBtn.emit("click");
assert.equal(pinInput.value, "4");
await clearBtn.emit("click");
assert.equal(pinInput.value, "");
await d1.emit("click");
await d2.emit("click");

// Same-operator unlock clears PIN input, updates POS form tokens, leaves logout CSRF alone.
await form.emit("submit");
assert.equal(pinInput.value, "");
assert.equal(posCsrf.value, "csrf.sw2");
assert.equal(logoutCsrf.value, "csrf");
assert.equal(dialog.open, false);
assert.equal(reloaded, false);
assert.equal(confirmed, false);

// Offline blocks switching with message.
online = false;
await openBtn.emit("click");
assert.equal(errBox.hidden, false);
assert.equal(errBox.textContent, "pos.offline.switch_blocked");
ctrl.closeDialog();
process.exit(0);
