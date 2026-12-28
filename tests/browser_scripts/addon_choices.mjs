// Add-on groups that take one option behave as a single choice in the guest dialog and the POS,
// the dialog explains each group's rule (and stays quiet on menus published without the new
// texts), and dates marked with data-local-date follow the language.
// Usage: node addon_choices.mjs <static/js>
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const load = (name) => import(pathToFileURL(join(process.argv[2], name)).href);

class El {
  constructor(tag = "div") {
    Object.assign(this, {
      tagName: tag.toUpperCase(), dataset: {}, type: "", value: "", checked: false, hidden: false,
      textContent: "", className: "", children: [], listeners: {},
    });
  }
  append(...nodes) { this.children.push(...nodes); }
  replaceChildren(...nodes) { this.children = [...nodes]; }
  addEventListener(type, fn) { this.listeners[type] = fn; }
  descendants() {
    return this.children.filter((c) => c instanceof El).flatMap((c) => [c, ...c.descendants()]);
  }
  querySelectorAll(sel) {
    if (sel === "input") return this.descendants().filter((c) => c.tagName === "INPUT");
    if (sel === "[data-option-id]") return this.descendants().filter((c) => c.dataset.optionId);
    return [];
  }
}

globalThis.document = {
  createElement: (tag) => new El(tag),
  createTextNode: (text) => ({ textContent: String(text) }),
};

const { showProductOptions } = await load("storefront-cart.js");

const texts = {
  "storefront.option_exact_one": "Escolha 1 opção.",
  "storefront.option_exact_many": "Escolha {min} opções.",
  "storefront.option_upto_one": "Escolha até 1 opção.",
  "storefront.option_upto_many": "Escolha até {max} opções.",
  "storefront.option_range": "Escolha de {min} a {max} opções.",
  "storefront.required_badge": "Obrigatório",
};
const option = (id, max_quantity = 1) => ({ id, name: id, price_centavos: 100, max_quantity, is_available: true });
const group = (id, min_select, max_select, options) => ({ id, name: id, min_select, max_select, options });
const product = {
  id: "p", name: "Pizza", price_centavos: 1000, variations: [], half_and_half: false,
  addon_groups: [
    group("one", 1, 1, [option("a"), option("b")]),
    group("maybe", 0, 1, [option("c"), option("d", 3)]),
    group("two", 2, 2, [option("e"), option("f"), option("g")]),
    group("upto", 0, 3, [option("h"), option("i")]),
    group("range", 1, 3, [option("j"), option("k")]),
  ],
};

function open(labels) {
  const parts = {
    form: new El("form"), "#sf-modal-options": new El(), "#sf-modal-error": new El("p"),
    "#sf-modal-title": new El("h2"),
  };
  const dialog = { querySelector: (sel) => parts[sel], showModal() {}, close() {} };
  let line = null;
  showProductOptions(dialog, product, { localized: (i) => i.name, money: String, ...labels }, (chosen) => {
    line = chosen;
    return true;
  });
  const sets = parts["#sf-modal-options"].children;
  return {
    sets,
    error: parts["#sf-modal-error"],
    submit: () => parts.form.onsubmit({ preventDefault() {} }),
    line: () => line,
    input: (id) => parts["#sf-modal-options"].querySelectorAll("[data-option-id]").find((f) => f.dataset.optionId === id),
  };
}

const t = (key) => texts[key] || "missing";
globalThis.FormData = class { get() { return null; } };
const dialog = open({ t });
const hints = dialog.sets.map((set) => set.children.find((c) => c.tagName === "SMALL").textContent);
assert.deepEqual(hints, [
  "Escolha 1 opção.", "Escolha até 1 opção.", "Escolha 2 opções.", "Escolha até 3 opções.",
  "Escolha de 1 a 3 opções.",
]);
const badges = dialog.sets.map((set) => set.children[0].children.some((c) => c.className === "choice-badge"));
assert.deepEqual(badges, [true, false, true, false, true]);

const choose = (id) => {
  const field = dialog.input(id);
  field.checked = true;
  field.listeners.change?.();
  return field;
};
// Choosing another option replaces the first one.
const a = choose("a");
choose("b");
assert.equal(a.checked, false);
assert.equal(dialog.input("b").checked, true);
// With no minimum the choice can be undone, and a quantity field replaces a checkbox.
const c = choose("c");
const d = dialog.input("d");
d.value = "2";
d.listeners.input();
assert.equal(c.checked, false);
choose("c");
assert.equal(d.value, "0");
c.checked = false;
c.listeners.change();
// A group that takes more than one keeps every choice.
choose("e");
choose("f");
assert.equal(dialog.input("e").checked, true);
choose("j");
dialog.submit();
assert.equal(dialog.error.hidden, true);
assert.deepEqual(dialog.line().options.map((o) => o.option_id), ["b", "e", "f", "j"]);

// A menu published before the new texts shows the old range sentence and no badge.
const old = open({
  t,
  optional: (key) => (key === "storefront.option_range" ? texts[key] : ""),
});
assert.equal(old.sets[0].children.find((x) => x.tagName === "SMALL").textContent, "Escolha de 1 a 1 opções.");
assert.equal(old.sets[0].children[0].children.length, 0);

// POS: the same single choice on the counter form.
const form = new El("form");
form.querySelector = () => null;
globalThis.document = {
  querySelector: (sel) => (sel === "[data-pos-sale-form]" ? form : null),
  getElementById: () => null,
  addEventListener() {},
};
globalThis.window = { addEventListener() {} };
await load("pos.js");
const posGroup = new El("fieldset");
posGroup.dataset.maxSelect = "1";
const [first, second] = [new El("input"), new El("input")];
for (const box of [first, second]) {
  box.type = "checkbox";
  box.checked = true;
  box.closest = () => posGroup;
  posGroup.append(box);
}
form.listeners.change({ target: second });
assert.equal(first.checked, false);
assert.equal(second.checked, true);

// Dates follow the language without reloading.
const date = new El("option");
date.dataset = { localDate: "2026-12-27", datePrefix: "Caixa 1 (", dateSuffix: ")" };
globalThis.document = {
  documentElement: { lang: "pt-BR", dataset: {} },
  body: { dataset: {} },
  querySelector: () => null,
  querySelectorAll: (sel) => (sel === "[data-local-date]" ? [date] : []),
  addEventListener() {},
};
globalThis.window = { location: { protocol: "http:" }, dispatchEvent() {} };
globalThis.localStorage = { setItem() {} };
globalThis.fetch = async () => ({ ok: true, json: async () => ({}) });
await load("i18n.js");
await window.QRI18n.switchLanguage("es");
assert.equal(date.textContent, "Caixa 1 (27/12/2026)");
await window.QRI18n.switchLanguage("en");
assert.equal(date.textContent, "Caixa 1 (2026-12-27)");
