// Loads storefront.js with an old release i18n bundle (missing cart_count_* and choose_zone)
// and a half-and-half product with no valid partner vs one with a valid partner.
// Usage: node storefront_legacy_and_halves.mjs <static/js>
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
  constructor(id = "", dataset = {}) {
    Object.assign(this, {
      id, dataset, value: "", checked: false, hidden: false, open: false, disabled: false,
      required: false, textContent: "", placeholder: "", listeners: {}, options: [], children: [],
      classList: { toggle() {} },
      elements: { namedItem: () => new El() },
      queried: new Map(),
    });
  }
  querySelector(sel) {
    if (!this.queried.has(sel)) this.queried.set(sel, new El(sel));
    return this.queried.get(sel);
  }
  get childElementCount() { return this.children.length; }
  replaceChildren(...c) { this.children = c; this.options = [...c]; }
  append(...c) { this.children.push(...c); }
  add(opt) { this.options.push(opt); if (this.options.length === 1) this.value = opt.value; }
  setAttribute() {}
  getAttribute() { return null; }
  addEventListener(type, fn) { this.listeners[type] = fn; }
  fire(type, ev = {}) { return this.listeners[type]?.({ preventDefault() {}, ...ev }); }
  showModal() { this.open = true; }
  close() { this.open = false; }
  focus() {}
  scrollIntoView() {}
  contains() { return false; }
  querySelectorAll() { return []; }
}

const byId = new Map();
const getEl = (id) => {
  if (!byId.has(id)) byId.set(id, new El(id));
  return byId.get(id);
};

const storefrontData = {
  establishment_id: "est-legacy",
  slug: "legacy",
  name: "Loja",
  catalog_version: 1,
  zones: [{ id: "z1", neighborhood: "Centro", city: "Manaus", fee_centavos: 0 }],
  payments: { accept_cash: true, accept_card_on_delivery: false, accept_pix_on_delivery: false },
  schedule: { delivery: true, pickup: true, scheduling_enabled: false },
  categories: [
    {
      id: "solo",
      products: [
        { id: "cake", name: "Bolo", is_available: true, half_and_half: true, price_centavos: 1000, variations: [], addon_groups: [] },
      ],
    },
    {
      id: "pair",
      products: [
        { id: "p1", name: "Calabresa", is_available: true, half_and_half: true, price_centavos: 3000, variations: [], addon_groups: [] },
        { id: "p2", name: "Mussarela", is_available: true, half_and_half: true, price_centavos: 3200, variations: [], addon_groups: [] },
      ],
    },
  ],
};

// Old bundle: intentionally omits storefront.cart_count_one, cart_count_other and choose_zone.
const oldBundle = {
  "pt-BR": {
    "error.internal": "Ocorreu um erro inesperado. Tente novamente.",
    "storefront.select_zone": "Bairro para entrega",
    "storefront.privacy_notice": "{establishment}",
    "delivery.payment.cash": "Dinheiro",
    "delivery.ordering_unavailable": "Indisponível",
    "storefront.offline": "Offline",
    "storefront.empty_cart": "Vazio",
    "storefront.half_title": "Meio a meio",
    "storefront.half_none": "Inteiro",
    "commerce.action.add": "Adicionar",
    "commerce.action.remove": "Remover",
  },
};

getEl("qr-storefront-data").textContent = JSON.stringify(storefrontData);
getEl("qr-storefront-i18n").textContent = JSON.stringify(oldBundle);
getEl("sf-checkout-section").hidden = true;
getEl("sf-tracking-section").hidden = true;

const soloBtn = new El("btn-cake", { sfOpenProduct: "cake" });
const pairBtn = new El("btn-p1", { sfOpenProduct: "p1" });

globalThis.localStorage = new Storage();
Object.defineProperty(globalThis, "navigator", { value: { onLine: true }, configurable: true });
globalThis.location = { search: "", hash: "", pathname: "/s/legacy" };
globalThis.history = { replaceState() {} };
globalThis.Option = class { constructor(text, value) { Object.assign(this, { text, value }); } };
globalThis.FormData = class {
  constructor() { this.entries = []; }
  get() { return null; }
  [Symbol.iterator]() { return this.entries[Symbol.iterator](); }
};
globalThis.window = { addEventListener() {}, dispatchEvent() {} };
globalThis.CustomEvent = class { constructor(type, init) { this.type = type; this.detail = init?.detail; } };
globalThis.document = {
  documentElement: { lang: "pt-BR" },
  activeElement: null,
  body: null,
  getElementById: getEl,
  createElement: () => new El(),
  addEventListener() {},
  querySelectorAll: (sel) => (sel === "[data-sf-open-product]" ? [soloBtn, pairBtn] : []),
};

await import(pathToFileURL(join(process.argv[2], "storefront.js")).href);

// Findings 8, 16 & 17: solo half-and-half product skips empty modal and cart bar falls back to "1"/"2".
soloBtn.fire("click");
assert.equal(getEl("sf-product-modal").open, false, "solo half-and-half must not open an empty dialog");
assert.equal(getEl("sf-cart-summary").textContent, "1");
soloBtn.fire("click");
assert.equal(getEl("sf-cart-summary").textContent, "2");

// Finding 16: missing storefront.choose_zone falls back to storefront.select_zone in select and error.
assert.equal(getEl("sf-zone-select").options[0].text, "Bairro para entrega");
getEl("sf-open-checkout").fire("click");
await new Promise((r) => setTimeout(r, 0));
assert.equal(getEl("sf-checkout-error").textContent, "Bairro para entrega");

// Finding 17: product with an available half-and-half partner still opens the dialog.
pairBtn.fire("click");
assert.equal(getEl("sf-product-modal").open, true, "product with a valid partner must open the dialog");

console.log("storefront legacy and halves: ok");
