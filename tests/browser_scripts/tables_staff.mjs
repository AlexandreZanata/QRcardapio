// Verifies tables-staff.js validates visible add-on groups on submit (ignoring hidden groups),
// keeps the idempotency key on an unchanged double click, and renews it when edited after submit.
// Usage: node tables_staff.mjs <static/js>
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

class El {
  constructor(tag = "div") {
    Object.assign(this, {
      tagName: tag.toUpperCase(),
      dataset: {},
      value: "",
      type: "",
      checked: false,
      hidden: false,
      open: false,
      textContent: "",
      children: [],
      options: [],
      listeners: {},
      focused: false,
    });
  }
  getAttribute(k) { return this.attrs?.[k] ?? null; }
  append(node) { this.children.push(node); if (this.tagName === "SELECT") this.options.push(node); }
  replaceChildren(...nodes) { this.children = [...nodes]; if (this.tagName === "SELECT") this.options = [...nodes]; }
  focus() { this.focused = true; }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  fire(type, ev = {}) {
    for (const fn of this.listeners[type] || []) fn({ preventDefault() {}, target: this, ...ev });
  }
  querySelector(sel) { return this.map?.[sel] || null; }
  querySelectorAll(sel) { return this.allMap?.[sel] || []; }
  closest(sel) { return sel === "[data-table-addon-group]" ? this.group : null; }
}

const keyInput = new El("input");
keyInput.value = "initial-server-key";

const prodOpt = new El("option");
prodOpt.value = "p1";
prodOpt.dataset = { unitPrice: "4000", addonGroups: "g-req" };

const productSelect = new El("select");
productSelect.value = "p1";
productSelect.options = [prodOpt];
productSelect.selectedOptions = [prodOpt];

const qtyInput = new El("input");
qtyInput.value = "1";

const halfWrap = new El("label");
const halfSelect = new El("select");
halfSelect.selectedOptions = [];

const reqCheck = new El("input");
reqCheck.type = "checkbox";
reqCheck.dataset = { unitPrice: "500" };
const reqErr = new El("p");
reqErr.hidden = true;
const reqGroup = new El("fieldset");
reqGroup.dataset = { tableAddonGroup: "g-req", minSelect: "1", maxSelect: "1" };
const reqRule = new El("p");
reqRule.textContent = "Escolha 1 opção.";
reqRule.dataset = { i18n: "storefront.option_exact_one", i18nArgs: '{"min":1,"max":1}' };
const otherCheck = new El("input");
otherCheck.type = "checkbox";
otherCheck.dataset = { unitPrice: "700" };
otherCheck.group = reqGroup;
reqGroup.map = { "[data-table-addon-error]": reqErr, "[data-choice-rule]": reqRule, input: reqCheck };
reqGroup.allMap = { input: [reqCheck, otherCheck] };
reqCheck.group = reqGroup;

const hiddenCheck = new El("input");
hiddenCheck.type = "checkbox";
hiddenCheck.dataset = { unitPrice: "900" };
const hiddenErr = new El("p");
hiddenErr.hidden = true;
const hiddenGroup = new El("fieldset");
hiddenGroup.dataset = { tableAddonGroup: "g-other", minSelect: "1", maxSelect: "1" };
hiddenGroup.map = { "[data-table-addon-error]": hiddenErr };
hiddenGroup.allMap = { input: [hiddenCheck] };
hiddenCheck.group = hiddenGroup;

const addonsBox = new El("details");
addonsBox.allMap = {
  "[data-table-addon-group]": [reqGroup, hiddenGroup],
  input: [reqCheck, otherCheck, hiddenCheck],
};

const totalOut = new El("span");

const form = new El("form");
form.attrs = { "data-whole-label": "Inteira" };
form.map = {
  "[data-table-staff-product]": productSelect,
  "[data-table-staff-qty]": qtyInput,
  "[data-table-staff-half-wrap]": halfWrap,
  "[data-table-staff-half]": halfSelect,
  "[data-table-staff-addons]": addonsBox,
  "[data-table-staff-total]": totalOut,
  "input[name='idempotency_key']": keyInput,
};

const catalogEl = new El("script");
catalogEl.textContent = JSON.stringify({
  locale: "pt-BR",
  half_and_half_pricing: "highest",
  categories: [{
    id: "c1",
    products: [{
      id: "p1", name: "Pizza", price_centavos: 4000, is_available: true,
      half_and_half: false, variations: [], addon_groups: [],
    }],
  }],
});

const windowListeners = {};
globalThis.window = { addEventListener: (type, fn) => { windowListeners[type] = fn; } };

globalThis.document = {
  createElement: (tag) => new El(tag),
  getElementById: (id) => (id === "tables-staff-catalog" ? catalogEl : null),
  querySelector: (sel) => (sel === "[data-tables-staff-order-form]" ? form : null),
};

await import(pathToFileURL(join(process.argv[2], "tables-staff.js")).href);

// Hidden group is hidden; visible required group blocks submit with inline error.
assert.equal(hiddenGroup.hidden, true);
assert.equal(reqGroup.hidden, false);
assert.equal(halfWrap.hidden, true);

let blocked = false;
form.fire("submit", { preventDefault() { blocked = true; } });
assert.equal(blocked, true);
assert.equal(reqErr.hidden, false);
assert.equal(reqErr.textContent, "Escolha 1 opção.");
// The message carries its key and numbers, so i18n.js can translate it without a reload.
assert.equal(reqErr.dataset.i18n, "storefront.option_exact_one");
assert.equal(reqErr.dataset.i18nArgs, '{"min":1,"max":1}');
assert.equal(hiddenErr.hidden, true);
assert.equal(reqCheck.focused, true);

// Satisfy required group -> error clears and submit succeeds while keeping the key.
reqCheck.checked = true;
form.fire("change", { target: reqCheck });
assert.equal(reqErr.hidden, true);

blocked = false;
form.fire("submit", { preventDefault() { blocked = true; } });
assert.equal(blocked, false);
assert.equal(keyInput.value, "initial-server-key");

// Plain double-click without edits keeps the same key.
form.fire("submit", { preventDefault() {} });
assert.equal(keyInput.value, "initial-server-key");

// Editing a field after submit generates a new key.
qtyInput.value = "2";
form.fire("input", { target: qtyInput });
assert.notEqual(keyInput.value, "initial-server-key");
assert.equal(totalOut.textContent, "R$ 90,00");

// A group that takes one option: choosing another one replaces the first.
otherCheck.checked = true;
form.fire("change", { target: otherCheck });
assert.equal(reqCheck.checked, false);
assert.equal(otherCheck.checked, true);
assert.equal(totalOut.textContent, "R$ 94,00");

// Switching the language rewrites what the script built: the half choice and the preview.
windowListeners["qr:langchange"]({ detail: { locale: "en", dict: { "storefront.whole_item": "Whole" } } });
assert.equal(halfSelect.options[0].textContent, "Whole · R$ 40.00");
assert.equal(totalOut.textContent, "R$ 94.00");
