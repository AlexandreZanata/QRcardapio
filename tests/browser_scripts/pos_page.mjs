// The QR POS counter page for the browser tests: sale form, queue, PIN and discard elements, document and
// window. It holds no assertions.

import { FakeEl } from "./pos_dom.mjs";

export const sampleCatalog = {
  half_and_half_pricing: "highest",
  categories: [{
    id: "cat1",
    products: [
      { id: "p1", name: "Calabresa", price_centavos: 4000, is_available: true, half_and_half: true, variations: [], addon_groups: [] },
      { id: "p2", name: "Portuguesa", price_centavos: 5000, is_available: true, half_and_half: true, variations: [], addon_groups: [] },
      { id: "p3", name: "Refrigerante", price_centavos: 1000, is_available: true, half_and_half: false, variations: [], addon_groups: [] },
    ],
  }],
};

export function makeOption(val, label, attrs = {}) {
  const o = new FakeEl("option");
  o.value = val;
  o.textContent = label;
  o.dataset = { ...attrs };
  return o;
}

export function makeFakeEnv({ includeForm = true, initialOnline = true, texts = {}, terminal = null } = {}) {
  const root = new FakeEl("div");
  const queueWrap = new FakeEl("section");
  queueWrap.dataset.posQueueWrap = "";
  const makeChild = (tag, key, hidden = false) => {
    const e = new FakeEl(tag);
    e.dataset[key] = "";
    e.hidden = hidden;
    return e;
  };
  const banner = makeChild("div", "posOfflineBanner", true);
  const bannerText = makeChild("span", "posOfflineText");
  const retryBtn = makeChild("button", "posFlushNow", true);
  banner.append(bannerText, retryBtn);
  const sessionEnded = makeChild("div", "posSessionEnded", true);
  const unitChanged = makeChild("div", "posUnitChanged", true);
  const unknownBox = makeChild("div", "posUnknownBanner", true);
  unknownBox.append(makeChild("span", "posUnknownText"));
  const otherBanner = makeChild("div", "posOtherOpsBanner", true);
  const otherText = makeChild("span", "posOtherOpsText");
  otherBanner.append(otherText);
  const otherCard = makeChild("section", "posOtherOpsCard", true);
  const otherList = makeChild("div", "posOtherOpsList");
  otherCard.append(otherList);
  const sentBanner = makeChild("div", "posSentBanner", true);
  const sentHeading = makeChild("span", "posSentHeading");
  const sentList = makeChild("div", "posSentList");
  sentBanner.append(sentHeading, sentList);
  const queueErr = makeChild("p", "posQueueError", true);
  const blockedNotice = makeChild("p", "posBlockedNotice", true);
  const attentionCard = makeChild("section", "posAttentionCard", true);
  const attentionList = makeChild("div", "posAttentionList");
  attentionCard.append(attentionList);
  queueWrap.append(banner, sessionEnded, unitChanged, unknownBox, otherBanner, sentBanner, blockedNotice, queueErr, attentionCard, otherCard);
  root.append(queueWrap);

  const openDrawerBtn = new FakeEl("button");
  openDrawerBtn.dataset.posOnlineOnly = "";
  const openDrawerForm = new FakeEl("form");
  openDrawerForm.setAttribute("action", "/dashboard/pos/sessions");
  const openDrawerCsrf = new FakeEl("input");
  openDrawerCsrf.name = "_csrf";
  openDrawerCsrf.value = "csrf.swA";
  openDrawerForm.append(openDrawerCsrf, openDrawerBtn);
  root.append(openDrawerForm);

  const provisionalBox = makeChild("section", "posProvisionalBox", true);
  provisionalBox.append(
    makeChild("h3", "posProvStore"),
    makeChild("p", "posProvMeta"),
    makeChild("ul", "posProvLines"),
    makeChild("dl", "posProvTotals"),
  );
  root.append(provisionalBox);

  let form = null;
  let fields = null;
  if (includeForm) {
    form = new FakeEl("form");
    form.setAttribute("action", "/dashboard/pos/sales");
    form.dataset.posSaleForm = "";
    form.dataset.posDiscountBps = "1000";
    const csrfInput = new FakeEl("input"); csrfInput.name = "_csrf"; csrfInput.value = "csrf.swA";
    const keyInput = new FakeEl("input"); keyInput.name = "idempotency_key"; keyInput.value = "K-INIT";
    const sessSel = new FakeEl("select"); sessSel.name = "cash_session_id";
    sessSel.append(makeOption("s1", "Caixa 1"), makeOption("s2", "Caixa 2"));
    sessSel.value = "s1";

    const linesWrap = makeChild("div", "posLines");
    const makeRow = () => {
      const row = makeChild("div", "posLine");
      const prod = new FakeEl("select"); prod.name = "product_id"; prod.dataset.posProduct = "";
      prod.append(
        makeOption("", "Selecione"),
        makeOption("p1", "Calabresa — R$ 40,00", { posPrice: "4000" }),
        makeOption("p2", "Portuguesa — R$ 50,00", { posPrice: "5000" }),
        makeOption("p3", "Refrigerante — R$ 10,00", { posPrice: "1000" }),
      );
      const halfWrap = makeChild("label", "posHalfWrap", true);
      const half = new FakeEl("select"); half.name = "half_product_id"; half.dataset.posHalf = "";
      half.append(makeOption("", "Inteira"));
      halfWrap.append(half);
      const qty = new FakeEl("input"); qty.name = "quantity"; qty.dataset.posQty = ""; qty.value = "1";
      const dk = new FakeEl("select"); dk.name = "line_discount_kind"; dk.dataset.posLineDiscKind = "";
      dk.append(makeOption("none", "Sem"), makeOption("fixed", "R$"), makeOption("percent", "%"));
      dk.value = "none";
      const dv = new FakeEl("input"); dv.name = "line_discount_value"; dv.dataset.posLineDiscVal = ""; dv.value = "";
      row.append(prod, halfWrap, qty, dk, dv);
      return row;
    };
    const row1 = makeRow();
    linesWrap.append(row1);
    const addLineBtn = makeChild("button", "posAddLine");
    const ordKind = new FakeEl("select"); ordKind.name = "order_discount_kind"; ordKind.dataset.posOrderDiscKind = "";
    ordKind.append(makeOption("none", "Sem"), makeOption("fixed", "R$"), makeOption("percent", "%"));
    ordKind.value = "none";
    const ordVal = new FakeEl("input"); ordVal.name = "order_discount_value"; ordVal.dataset.posOrderDiscVal = ""; ordVal.value = "";
    const discReason = new FakeEl("input"); discReason.name = "discount_reason"; discReason.value = "";
    const appEmail = new FakeEl("input"); appEmail.name = "approver_email"; appEmail.value = "";
    const appPw = new FakeEl("input"); appPw.name = "approver_password"; appPw.value = "";
    const cashAmt = new FakeEl("input"); cashAmt.name = "cash_amount"; cashAmt.dataset.posCashAmt = "";
    const cashGiven = new FakeEl("input"); cashGiven.name = "cash_tendered"; cashGiven.dataset.posCashGiven = "";
    const pixAmt = new FakeEl("input"); pixAmt.name = "pix_amount"; pixAmt.dataset.posPixAmt = "";
    const cardAmt = new FakeEl("input"); cardAmt.name = "card_amount"; cardAmt.dataset.posCardAmt = "";
    const modeSel = new FakeEl("select"); modeSel.name = "complete_now";
    modeSel.append(makeOption("1", "Concluir"), makeOption("0", "Manter aberta"));
    modeSel.value = "1";
    const preview = makeChild("div", "posPreview", true);
    const totalOut = makeChild("strong", "posTotalOut");
    const changeOut = makeChild("strong", "posChangeOut");
    preview.append(totalOut, changeOut);
    const saleErr = makeChild("p", "posSaleError", true);
    const restoreNotice = makeChild("p", "posRestoreNotice", true);
    const mismatchBox = makeChild("div", "posMismatchBox", true);
    const mismatchLink = makeChild("a", "posMismatchReceipt");
    mismatchBox.append(mismatchLink);
    const newSaleBtn = makeChild("button", "posNewSale");
    mismatchBox.append(newSaleBtn);
    const priceBox = makeChild("div", "posPriceBox", true);
    const priceReloadBtn = makeChild("button", "posPriceReload");
    priceBox.append(priceReloadBtn);
    form.append(csrfInput, keyInput, sessSel, linesWrap, addLineBtn, ordKind, ordVal, discReason, appEmail, appPw, cashAmt, cashGiven, pixAmt, cardAmt, modeSel, preview, saleErr, restoreNotice, mismatchBox, priceBox);
    form.reset = () => {
      for (const el of [ordVal, discReason, appEmail, appPw, cashAmt, cashGiven, pixAmt, cardAmt, dv1()]) el.value = "";
      row1.querySelector("[data-pos-product]").value = "";
      row1.querySelector("[data-pos-qty]").value = "1";
      row1.querySelector("[data-pos-line-disc-kind]").value = "none";
      ordKind.value = "none";
      modeSel.value = "1";
    };
    const dv1 = () => row1.querySelector("[data-pos-line-disc-val]");
    Object.defineProperty(form, "elements", {
      get: () => form.descendants().filter((e) => ["INPUT", "SELECT"].includes(e.tagName)),
    });
    root.append(form);
    fields = { csrfInput, keyInput, sessSel, row1, linesWrap, addLineBtn, ordKind, ordVal, discReason, appEmail, appPw, cashAmt, cashGiven, pixAmt, cardAmt, modeSel, totalOut, changeOut, saleErr, restoreNotice, mismatchBox, priceBox, priceReloadBtn };
  }

  const discardDialog = new FakeEl("dialog");
  const discardForm = makeChild("form", "posDiscardForm");
  const reasons = ["not_paid", "registered_again"].map((value) => {
    const radio = new FakeEl("input");
    radio.name = "reason";
    radio.value = value;
    return radio;
  });
  discardForm.append(...reasons);
  discardDialog.append(makeChild("p", "posDiscardError", true), discardForm);

  const operatorDialog = new FakeEl("dialog");
  const switchForm = makeChild("form", "posSwitchForm");
  const switchOperator = new FakeEl("select");
  switchOperator.setAttribute("id", "pos-switch-operator");
  const pinInput = makeChild("input", "posPinInput");
  const digits = ["2", "5", "8", "0"].map((digit) => {
    const key = new FakeEl("button");
    key.dataset.posDigit = digit;
    return key;
  });
  const pinError = makeChild("p", "posPinError", true);
  switchForm.append(switchOperator, pinInput, ...digits);
  operatorDialog.append(pinError, switchForm);
  root.append(discardDialog, operatorDialog);

  const byId = {
    "pos-catalog-data": { textContent: JSON.stringify(sampleCatalog) },
    "pos-terminal-data": terminal && { textContent: JSON.stringify(terminal) },
    "pos-discard-dialog": discardDialog,
    "pos-operator-dialog": operatorDialog,
  };
  const docListeners = [];
  const winListeners = [];
  const events = [];
  const timers = [];
  const clearedTimers = [];
  const origSetTimeout = globalThis.setTimeout;
  const origClearTimeout = globalThis.clearTimeout;
  globalThis.setTimeout = (fn, ms) => {
    const id = timers.length + 1;
    timers.push({ id, fn, ms });
    return id;
  };
  globalThis.clearTimeout = (id) => { clearedTimers.push(id); };

  globalThis.Event = class { constructor(type, init = {}) { this.type = type; this.bubbles = Boolean(init.bubbles); } };
  globalThis.CustomEvent = class { constructor(type, init = {}) { this.type = type; this.detail = init.detail; } };
  globalThis.URL = URL;
  globalThis.document = {
    readyState: "interactive",
    body: new FakeEl("body"),
    createElement: (tag) => new FakeEl(tag),
    getElementById: (id) => byId[id] || null,
    querySelector: (sel) => {
      if (sel === "[data-pos-queue-wrap]") return queueWrap;
      if (sel === "[data-pos-sale-form]") return form;
      if (sel === "[data-pos-provisional-box]") return provisionalBox;
      return root.querySelector(sel);
    },
    querySelectorAll: (sel) => root.querySelectorAll(sel),
    addEventListener: (t, fn, capture) => docListeners.push({ t, fn, capture: Boolean(capture) }),
    fire: (t, ev) => {
      for (const h of docListeners.filter((l) => l.t === t)) h.fn(ev);
    },
  };
  globalThis.window = {
    location: { href: "http://localhost/dashboard/pos", origin: "http://localhost", reload() {} },
    addEventListener: (t, fn) => winListeners.push({ t, fn }),
    dispatchEvent: (ev) => {
      events.push(ev);
      for (const h of winListeners.filter((l) => l.t === ev.type)) h.fn(ev);
    },
    fire: (t, ev = {}) => {
      const e = { type: t, preventDefault() { this.defaultPrevented = true; }, defaultPrevented: false, ...ev };
      for (const h of winListeners.filter((l) => l.t === t)) h.fn(e);
      return e;
    },
    print() {},
  };
  Object.defineProperty(globalThis, "navigator", { value: { onLine: initialOnline }, configurable: true });
  return {
    root, queueWrap, form, fields, openDrawerCsrf, openDrawerBtn, banner, bannerText, retryBtn,
    sessionEnded, unitChanged, otherBanner, otherText, otherList, sentList, queueErr, blockedNotice,
    attentionCard, attentionList, provisionalBox, events, timers, clearedTimers,
    discardForm, reasons, operatorDialog, pinInput, digits, pinError,
    restoreTimers: () => { globalThis.setTimeout = origSetTimeout; globalThis.clearTimeout = origClearTimeout; },
    texts,
  };
}

const flushMicro = () => new Promise((r) => queueMicrotask(() => queueMicrotask(() => queueMicrotask(r))));
export async function settle() {
  for (let i = 0; i < 6; i += 1) await flushMicro();
}
