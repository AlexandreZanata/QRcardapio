// Exercises tables-consumer.js cart building, storefront-cart.js reuse, retry idempotency,
// 409 repriced message, and textContent-only XSS safety.
// Usage: node tables_consumer.mjs <static/js>
import assert from "node:assert/strict";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

class Storage {
  constructor() { return new Proxy(this, {}); }
  getItem(k) { return Object.hasOwn(this, k) ? this[k] : null; }
  setItem(k, v) { this[k] = String(v); }
  removeItem(k) { delete this[k]; }
}

class El {
  constructor(tag = "div", attrs = {}) {
    Object.assign(this, {
      tagName: tag.toUpperCase(),
      attrs: { ...attrs },
      dataset: {},
      value: "",
      type: "",
      name: "",
      checked: false,
      hidden: false,
      open: false,
      disabled: false,
      textContent: "",
      children: [],
      listeners: {},
      className: "",
    });
  }
  getAttribute(k) { return Object.hasOwn(this.attrs, k) ? this.attrs[k] : null; }
  setAttribute(k, v) { this.attrs[k] = String(v); }
  addEventListener(type, fn) { (this.listeners[type] ||= []).push(fn); }
  async fire(type, ev = {}) {
    for (const fn of this.listeners[type] || []) {
      await fn({ preventDefault() {}, ...ev });
    }
  }
  append(...nodes) { this.children.push(...nodes); }
  replaceChildren(...nodes) { this.children = [...nodes]; }
  querySelector(sel) {
    if (sel === "form") return this.form || null;
    if (sel === "#sf-modal-title") return this.title || null;
    if (sel === "#sf-modal-options") return this.options || null;
    if (sel === "#sf-modal-error") return this.error || null;
    if (sel === "[data-table-feedback]") return feedback;
    if (sel === "[data-table-dialog-cancel]") return cancelBtn;
    return null;
  }
  querySelectorAll(sel) {
    if (sel === "[data-option-id]") return this.optionInputs || [];
    return [];
  }
  showModal() { this.open = true; }
  close() { this.open = false; }
}

const catalogData = {
  catalog_version: 2,
  locale: "pt-BR",
  half_and_half_pricing: "average",
  categories: [{
    id: "cat-pz",
    products: [
      {
        id: "p1", name: "Calabresa", name_en: "", name_es: "",
        price_centavos: 4000, is_available: true, half_and_half: true,
        variations: [{ id: "v1", name: "Grande", name_en: "", name_es: "", price_centavos: 4000, is_available: true }],
        addon_groups: [],
      },
      {
        id: "p2", name: "Portuguesa", name_en: "", name_es: "",
        price_centavos: 4501, is_available: true, half_and_half: true,
        variations: [{ id: "v2", name: "Grande", name_en: "", name_es: "", price_centavos: 4501, is_available: true }],
        addon_groups: [],
      },
    ],
  }],
};

const i18nData = {
  "commerce.catalog.variations": "Tamanhos",
  "storefront.option_range": "Escolha {min}–{max}",
  "storefront.invalid_options": "Opções inválidas",
  "storefront.whole_item": "Inteira",
  "storefront.half_and_half_label": "Meio a meio",
  "tables.public.cart_items_one": "1 item",
  "tables.public.cart_items_many": "{count} itens",
  "tables.public.cart_note_label": "Observação do item",
  "tables.public.cart_remove": "Remover",
  "tables.public.msg_order_ok": "Pedido #{num} enviado.",
  "tables.public.msg_order_err": "Erro ao enviar.",
  "tables.public.msg_order_repriced": "Preços mudaram.",
};

const sessionBox = new El("section", {
  "data-table-session": "sess-1",
  "data-table-tab": "tab-1",
  "data-catalog-version": "2",
});
const feedback = new El("p");
const cartSection = new El("section");
cartSection.hidden = true;
const cartCount = new El("span");
const cartItems = new El("ul");
const cartTotal = new El("strong");
const cartSend = new El("button");
const orderNoteInput = new El("textarea");
const qtyInput = new El("input");
qtyInput.value = "1";
const itemNoteInput = new El("input");
const cancelBtn = new El("button");
const openBtn = new El("button", { "data-open-product": "p1" });
const dialogForm = new El("form");
const dialogTitle = new El("h2");
const dialogOptions = new El("div");
dialogOptions.optionInputs = [];
const dialogError = new El("p");
const dialog = new El("dialog");
dialog.form = dialogForm;
dialog.title = dialogTitle;
dialog.options = dialogOptions;
dialog.error = dialogError;

const catalogEl = new El("script");
catalogEl.textContent = JSON.stringify(catalogData);
const i18nEl = new El("script");
i18nEl.textContent = JSON.stringify(i18nData);

const byId = {
  "table-catalog-data": catalogEl,
  "table-i18n-data": i18nEl,
  "table-item-dialog": dialog,
  "table-item-qty": qtyInput,
  "table-item-note": itemNoteInput,
};
const bySel = {
  "[data-table-session]": sessionBox,
  "[data-table-cart]": cartSection,
  "[data-table-cart-count]": cartCount,
  "[data-table-cart-items]": cartItems,
  "[data-table-cart-total]": cartTotal,
  "[data-table-cart-send]": cartSend,
  "[data-table-order-note]": orderNoteInput,
};

let reloaded = false;
const sent = [];
let mode = "fail";

globalThis.localStorage = new Storage();
globalThis.FormData = class {
  get(name) { return name === "variation" ? "v1" : null; }
};
globalThis.window = { location: { reload() { reloaded = true; } } };
globalThis.document = {
  createElement: (tag) => new El(tag),
  createTextNode: (text) => ({ textContent: String(text) }),
  getElementById: (id) => byId[id] || null,
  querySelector: (sel) => bySel[sel] || null,
  querySelectorAll: (sel) => (sel === "[data-open-product]" ? [openBtn] : []),
};
globalThis.fetch = async (url, init) => {
  sent.push({ url, key: init.headers["Idempotency-Key"], body: JSON.parse(init.body) });
  if (mode === "fail") throw new Error("network down");
  if (mode === "409") return { ok: false, status: 409, json: async () => ({}) };
  return { ok: true, status: 201, json: async () => ({ order_number: 42 }) };
};

const scriptUrl = pathToFileURL(join(process.argv[2], "tables-consumer.js")).href;
await import(scriptUrl);

// Open product, set qty 2 and XSS-looking note, submit into cart.
await openBtn.fire("click");
assert.equal(dialog.open, true);
const halfSelect = dialogOptions.children.find((el) => el.children.some((c) => c.name === "half_product"))?.children.find((c) => c.name === "half_product");
assert.ok(halfSelect, "half select rendered");
halfSelect.value = "p2";
qtyInput.value = "2";
itemNoteInput.value = "<img src=x onerror=alert(1)>";
dialogForm.onsubmit({ preventDefault() {} });

assert.equal(cartSection.hidden, false);
assert.equal(cartCount.textContent, "2 itens");
// Average of 4000 and 4501 = 4251; x 2 = 8502 -> R$ 85,02
assert.equal(cartTotal.textContent, "R$ 85,02");
// XSS note stayed strictly textContent inside the detail node.
const liSub = cartItems.children[0].children[0].children[1];
assert.equal(liSub.textContent, "Grande · Observação do item: <img src=x onerror=alert(1)>");

// First send fails (network down), second returns 409, third succeeds — ALL keep the SAME key!
await cartSend.fire("click");
assert.equal(feedback.textContent, "Erro ao enviar.");
mode = "409";
await cartSend.fire("click");
assert.equal(feedback.textContent, "Preços mudaram.");
mode = "ok";
await cartSend.fire("click");

assert.equal(sent.length, 3);
assert.equal(sent[0].key, sent[1].key);
assert.equal(sent[1].key, sent[2].key);
assert.deepEqual(sent[2].body.items[0].half, { product_id: "p2", variation_id: "v2" });
assert.equal(sent[2].body.items[0].quantity, 2);
assert.equal(reloaded, true);
assert.equal(cartSection.hidden, true);
