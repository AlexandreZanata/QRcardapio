// Exercises tables-consumer.js cart building, storefront-cart.js reuse, retry idempotency,
// 409 repriced message, catalog-version cart migration, send-time locking, post-reload order
// confirmation, and textContent-only XSS safety.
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
    if (sel === "button[type='submit']") return this.submitBtn || null;
    if (sel === "[data-table-feedback]") return this.feedback || null;
    if (sel === "[data-table-dialog-cancel]") return this.cancelBtn || null;
    return null;
  }
  querySelectorAll(sel) {
    if (sel === "[data-option-id]") return this.optionInputs || [];
    if (sel === "button") {
      const out = [];
      const walk = (node) => {
        for (const ch of node.children || []) {
          if (ch.tagName === "BUTTON") out.push(ch);
          walk(ch);
        }
      };
      walk(this);
      return out;
    }
    return [];
  }
  showModal() { this.open = true; }
  close() { this.open = false; }
}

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
  "tables.public.msg_cart_updated": "Alguns itens foram removidos.",
  "tables.public.msg_order_ok": "Pedido #{num} enviado.",
  "tables.public.msg_order_err": "Erro ao enviar.",
  "tables.public.msg_order_repriced": "Preços mudaram.",
};

function makeCatalog(version, p2Available = true) {
  return {
    catalog_version: version,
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
          price_centavos: 4501, is_available: p2Available, half_and_half: true,
          variations: [{ id: "v2", name: "Grande", name_en: "", name_es: "", price_centavos: 4501, is_available: p2Available }],
          addon_groups: [],
        },
      ],
    }],
  };
}

const baseScriptUrl = pathToFileURL(join(process.argv[2], "tables-consumer.js")).href;
let importSeq = 0;

async function bootPage({ sessionId, catalog, localStorage, sessionStorage, fetchImpl }) {
  const feedback = new El("p");
  const sessionBox = new El("section", {
    "data-table-session": sessionId,
    "data-table-tab": "tab-1",
    "data-catalog-version": String(catalog.catalog_version),
  });
  sessionBox.feedback = feedback;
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
  const dialogSubmit = new El("button");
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
  dialog.cancelBtn = cancelBtn;
  dialog.submitBtn = dialogSubmit;

  const catalogEl = new El("script");
  catalogEl.textContent = JSON.stringify(catalog);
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
  globalThis.localStorage = localStorage;
  globalThis.sessionStorage = sessionStorage;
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
  globalThis.fetch = fetchImpl;

  importSeq += 1;
  await import(`${baseScriptUrl}?run=${importSeq}`);
  return {
    feedback, cartSection, cartCount, cartItems, cartTotal, cartSend,
    orderNoteInput, qtyInput, itemNoteInput, openBtn, dialog, dialogForm,
    dialogOptions, dialogSubmit,
    get reloaded() { return reloaded; },
  };
}

// Scenario 1: Cart building, XSS safety, send-time locking, retry key stability, and reload confirmation.
const ls1 = new Storage();
const ss1 = new Storage();
const sent = [];
let mode = "slow-fail";
let releaseSlow = null;

const page1 = await bootPage({
  sessionId: "sess-1",
  catalog: makeCatalog(2, true),
  localStorage: ls1,
  sessionStorage: ss1,
  fetchImpl: async (url, init) => {
    sent.push({ url, key: init.headers["Idempotency-Key"], body: JSON.parse(init.body) });
    if (mode === "slow-fail") {
      await new Promise((resolve) => { releaseSlow = resolve; });
      throw new Error("network down");
    }
    if (mode === "409") return { ok: false, status: 409, json: async () => ({}) };
    return { ok: true, status: 201, json: async () => ({ order_number: 42 }) };
  },
});

await page1.openBtn.fire("click");
assert.equal(page1.dialog.open, true);
const halfSelect = page1.dialogOptions.children
  .find((el) => el.children.some((c) => c.name === "half_product"))
  ?.children.find((c) => c.name === "half_product");
assert.ok(halfSelect, "half select rendered");
halfSelect.value = "p2";
page1.qtyInput.value = "2";
page1.itemNoteInput.value = "<img src=x onerror=alert(1)>";
page1.dialogForm.onsubmit({ preventDefault() {} });

assert.equal(page1.cartSection.hidden, false);
assert.equal(page1.cartCount.textContent, "2 itens");
// Average of 4000 and 4501 = 4251; x 2 = 8502 -> R$ 85,02
assert.equal(page1.cartTotal.textContent, "R$ 85,02");
const liSub = page1.cartItems.children[0].children[0].children[1];
assert.equal(liSub.textContent, "Grande · Observação do item: <img src=x onerror=alert(1)>");

// Start slow send: cart controls are locked and mutation attempts are ignored.
const inflight = page1.cartSend.fire("click");
assert.equal(page1.cartSend.disabled, true);
assert.equal(page1.orderNoteInput.disabled, true);
assert.equal(page1.openBtn.disabled, true);
assert.equal(page1.dialogSubmit.disabled, true);
const removeBtn = page1.cartItems.children[0].children[1].children[1];
assert.equal(removeBtn.disabled, true);
await removeBtn.fire("click");
assert.equal(page1.cartItems.children.length, 1);
releaseSlow();
await inflight;

assert.equal(page1.cartSend.disabled, false);
assert.equal(page1.openBtn.disabled, false);
assert.equal(page1.feedback.textContent, "Erro ao enviar.");

// 409 and final retry keep the exact same idempotency key.
mode = "409";
await page1.cartSend.fire("click");
assert.equal(page1.feedback.textContent, "Preços mudaram.");
mode = "ok";
await page1.cartSend.fire("click");

assert.equal(sent.length, 3);
assert.equal(sent[0].key, sent[1].key);
assert.equal(sent[1].key, sent[2].key);
assert.deepEqual(sent[2].body.items[0].half, { product_id: "p2", variation_id: "v2" });
assert.equal(sent[2].body.items[0].quantity, 2);
assert.equal(page1.reloaded, true);
assert.equal(page1.cartSection.hidden, true);
assert.equal(ss1.getItem("qrc:table-order-sent:sess-1"), "42");

// Reloaded page shows the saved confirmation once and clears sessionStorage.
const page1After = await bootPage({
  sessionId: "sess-1",
  catalog: makeCatalog(2, true),
  localStorage: ls1,
  sessionStorage: ss1,
  fetchImpl: async () => ({ ok: true, status: 201, json: async () => ({ order_number: 99 }) }),
});
assert.equal(page1After.feedback.textContent, "Pedido #42 enviado.");
assert.equal(ss1.getItem("qrc:table-order-sent:sess-1"), null);

// Scenario 2: Catalog version 2 -> 3 with all lines still valid preserves lines, note AND idempotency key.
const ls2 = new Storage();
ls2.setItem("qrc:table-cart:sess-2:v2", JSON.stringify({
  lines: [{ product_id: "p1", variation_id: "v1", quantity: 1, options: [], note: "Sem sal" }],
  note: "Trazer junto",
  idempotency_key: "keep-me-v2",
}));
const page2 = await bootPage({
  sessionId: "sess-2",
  catalog: makeCatalog(3, true),
  localStorage: ls2,
  sessionStorage: new Storage(),
  fetchImpl: async () => ({ ok: true, status: 201, json: async () => ({ order_number: 1 }) }),
});
assert.equal(page2.cartSection.hidden, false);
assert.equal(page2.orderNoteInput.value, "Trazer junto");
assert.equal(page2.feedback.textContent, "");
assert.equal(ls2.getItem("qrc:table-cart:sess-2:v2"), null);
const migrated2 = JSON.parse(ls2.getItem("qrc:table-cart:sess-2:v3"));
assert.equal(migrated2.idempotency_key, "keep-me-v2");
assert.equal(migrated2.lines.length, 1);

// Scenario 3: Catalog version 2 -> 3 drops unavailable half line, renews key, and notifies guest.
const ls3 = new Storage();
ls3.setItem("qrc:table-cart:sess-3:v2", JSON.stringify({
  lines: [
    { product_id: "p1", variation_id: "v1", quantity: 1, options: [], note: "" },
    { product_id: "p1", variation_id: "v1", quantity: 1, options: [], half: { product_id: "p2", variation_id: "v2" }, note: "" },
  ],
  note: "",
  idempotency_key: "old-key-v2",
}));
const page3 = await bootPage({
  sessionId: "sess-3",
  catalog: makeCatalog(3, false),
  localStorage: ls3,
  sessionStorage: new Storage(),
  fetchImpl: async () => ({ ok: true, status: 201, json: async () => ({ order_number: 2 }) }),
});
assert.equal(page3.cartSection.hidden, false);
assert.equal(page3.cartItems.children.length, 1);
assert.equal(page3.feedback.textContent, "Alguns itens foram removidos.");
assert.equal(ls3.getItem("qrc:table-cart:sess-3:v2"), null);
const migrated3 = JSON.parse(ls3.getItem("qrc:table-cart:sess-3:v3"));
assert.notEqual(migrated3.idempotency_key, "old-key-v2");
assert.equal(migrated3.lines.length, 1);
