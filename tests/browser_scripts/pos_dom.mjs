// Fake storage and page elements of the QR POS browser tests, with the selectors that its scripts use.

export class MemStorage {
  constructor() { this.map = new Map(); this.failSet = false; }
  get length() { return this.map.size; }
  key(i) { return Array.from(this.map.keys())[i] ?? null; }
  getItem(k) { return this.map.has(k) ? this.map.get(k) : null; }
  setItem(k, v) { if (this.failSet) throw new Error("quota"); this.map.set(k, String(v)); }
  removeItem(k) { this.map.delete(k); }
}

export class FakeEl {
  constructor(tag = "div") {
    this.tagName = tag.toUpperCase();
    this.dataset = {};
    this.attrs = {};
    this.textContent = "";
    this.hidden = false;
    this.disabled = false;
    this.open = false;
    this.checked = false;
    this.type = "";
    this.name = "";
    this._value = "";
    this.className = "";
    this.classList = {
      add: () => {}, remove: () => {},
      contains: (c) => this.className.split(/\s+/).includes(c),
    };
    this.children = [];
    this.parentElement = null;
    this.listeners = {};
    this.focused = false;
    this.scrolled = false;
  }
  get value() {
    if (this.tagName === "SELECT") {
      const has = this.options.some((o) => o.value === this._value);
      return has || this.options.length === 0 ? this._value : "";
    }
    return this._value;
  }
  set value(v) {
    const s = String(v ?? "");
    if (this.tagName === "SELECT") {
      const has = this.options.some((o) => o.value === s);
      this._value = has || this.options.length === 0 ? s : "";
      return;
    }
    this._value = s;
  }
  get options() { return this.children.filter((c) => c.tagName === "OPTION"); }
  get selectedOptions() {
    const found = this.options.find((o) => o.value === this._value);
    return found ? [found] : [];
  }
  append(...nodes) { for (const n of nodes) { if (n) { n.parentElement = this; this.children.push(n); } } }
  appendChild(n) { this.append(n); return n; }
  replaceChildren(...nodes) { this.children = []; this.append(...nodes); }
  setAttribute(k, v) { this.attrs[k] = String(v); if (k === "open") this.open = true; if (k === "action") this.action = String(v); }
  getAttribute(k) { return this.attrs[k] ?? ""; }
  removeAttribute(k) { delete this.attrs[k]; if (k === "open") this.open = false; }
  addEventListener(t, fn, opts) { (this.listeners[t] ||= []).push({ fn, capture: Boolean(opts === true || opts?.capture) }); }
  dispatchEvent(ev) {
    ev.target = ev.target || this;
    let cur = this;
    while (cur) {
      for (const h of cur.listeners[ev.type] || []) h.fn.call(cur, ev);
      if (!ev.bubbles) break;
      cur = cur.parentElement;
    }
  }
  async emit(t, ev = {}) {
    const e = { preventDefault() { this.defaultPrevented = true; }, stopPropagation() { this.stopped = true; }, defaultPrevented: false, stopped: false, target: this, bubbles: true, ...ev };
    for (const h of this.listeners[t] || []) await h.fn.call(this, e);
    return e;
  }
  focus() { this.focused = true; }
  scrollIntoView() { this.scrolled = true; }
  showModal() { this.open = true; }
  close() { this.open = false; }
  click() { this.emit("click"); }
  closest(sel) {
    let cur = this;
    while (cur) {
      if (sel === "form" && cur.tagName === "FORM") return cur;
      if (sel === "[data-lang-btn]" && cur.dataset?.langBtn !== undefined) return cur;
      if (sel === "a[href]" && cur.tagName === "A" && cur.attrs.href !== undefined) return cur;
      if (sel === "[data-pos-group]" && cur.dataset?.posGroup !== undefined) return cur;
      cur = cur.parentElement;
    }
    return null;
  }
  matches(sel) {
    return sel.split(",").map((s) => s.trim()).some((s) => {
      if (s === "[data-pos-sale-form]") return this.dataset.posSaleForm !== undefined;
      if (s === "[data-pos-discard-form]") return this.dataset.posDiscardForm !== undefined;
      if (s === "[data-pos-switch-form]") return this.dataset.posSwitchForm !== undefined;
      return false;
    });
  }
  descendants() {
    return this.children.flatMap((c) => (c instanceof FakeEl ? [c, ...c.descendants()] : []));
  }
  querySelectorAll(sel) {
    const all = this.descendants();
    const matchOne = (el, s) => {
      if (s === "[data-pos-line]") return el.dataset.posLine !== undefined;
      if (s === "[data-pos-product]") return el.dataset.posProduct !== undefined;
      if (s === "[data-pos-half]") return el.dataset.posHalf !== undefined;
      if (s === "[data-pos-half-wrap]") return el.dataset.posHalfWrap !== undefined;
      if (s === "[data-pos-qty]") return el.dataset.posQty !== undefined;
      if (s === "[data-pos-group]") return el.dataset.posGroup !== undefined;
      if (s === "[data-pos-addons]") return el.dataset.posAddons !== undefined;
      if (s === "[data-pos-line-disc-kind]") return el.dataset.posLineDiscKind !== undefined;
      if (s === "[data-pos-line-disc-val]") return el.dataset.posLineDiscVal !== undefined;
      if (s === "[name='addon']") return el.name === "addon";
      if (s === "[name='addon']:checked") return el.name === "addon" && el.checked;
      if (s === "[data-pos-online-only]") return el.dataset.posOnlineOnly !== undefined;
      if (s === "[data-pos-reregister]") return el.dataset.posReregister !== undefined;
      if (s === "[data-pos-session-close-form]") return el.dataset.posSessionCloseForm !== undefined;
      if (s === "form input[name='_csrf']") return el.tagName === "INPUT" && el.name === "_csrf" && Boolean(el.closest("form"));
      if (s === "input") return el.tagName === "INPUT";
      if (s === "[data-pos-digit]") return el.dataset.posDigit !== undefined;
      return false;
    };
    return all.filter((el) => matchOne(el, sel));
  }
  querySelector(sel) {
    const map = {
      "select[name='cash_session_id']": (e) => e.tagName === "SELECT" && e.name === "cash_session_id",
      "select[name='complete_now']": (e) => e.tagName === "SELECT" && e.name === "complete_now",
      "input[name='idempotency_key']": (e) => e.tagName === "INPUT" && e.name === "idempotency_key",
      "input[name='_csrf']": (e) => e.tagName === "INPUT" && e.name === "_csrf",
      "[name='approver_email']": (e) => e.name === "approver_email",
      "[name='approver_password']": (e) => e.name === "approver_password",
      "[name='discount_reason']": (e) => e.name === "discount_reason",
      "input[name='reason']:checked": (e) => e.tagName === "INPUT" && e.name === "reason" && e.checked,
      "[data-pos-switch-form]": (e) => e.dataset.posSwitchForm !== undefined,
      "[data-pos-pin-input]": (e) => e.dataset.posPinInput !== undefined,
      "[data-pos-pin-error]": (e) => e.dataset.posPinError !== undefined,
      "#pos-switch-operator": (e) => e.attrs.id === "pos-switch-operator",
      "[data-pos-order-disc-kind]": (e) => e.dataset.posOrderDiscKind !== undefined,
      "[data-pos-order-disc-val]": (e) => e.dataset.posOrderDiscVal !== undefined,
      "[data-pos-cash-amt]": (e) => e.dataset.posCashAmt !== undefined,
      "[data-pos-cash-given]": (e) => e.dataset.posCashGiven !== undefined,
      "[data-pos-pix-amt]": (e) => e.dataset.posPixAmt !== undefined,
      "[data-pos-card-amt]": (e) => e.dataset.posCardAmt !== undefined,
      "[data-pos-lines]": (e) => e.dataset.posLines !== undefined,
      "[data-pos-add-line]": (e) => e.dataset.posAddLine !== undefined,
      "[data-pos-preview]": (e) => e.dataset.posPreview !== undefined,
      "[data-pos-total-out]": (e) => e.dataset.posTotalOut !== undefined,
      "[data-pos-change-out]": (e) => e.dataset.posChangeOut !== undefined,
      "[data-pos-sale-error]": (e) => e.dataset.posSaleError !== undefined,
      "[data-pos-restore-notice]": (e) => e.dataset.posRestoreNotice !== undefined,
      "[data-pos-mismatch-box]": (e) => e.dataset.posMismatchBox !== undefined,
      "[data-pos-mismatch-receipt]": (e) => e.dataset.posMismatchReceipt !== undefined,
      "[data-pos-new-sale]": (e) => e.dataset.posNewSale !== undefined,
      "[data-pos-price-box]": (e) => e.dataset.posPriceBox !== undefined,
      "[data-pos-price-reload]": (e) => e.dataset.posPriceReload !== undefined,
      "[data-pos-offline-banner]": (e) => e.dataset.posOfflineBanner !== undefined,
      "[data-pos-offline-text]": (e) => e.dataset.posOfflineText !== undefined,
      "[data-pos-flush-now]": (e) => e.dataset.posFlushNow !== undefined,
      "[data-pos-session-ended]": (e) => e.dataset.posSessionEnded !== undefined,
      "[data-pos-unit-changed]": (e) => e.dataset.posUnitChanged !== undefined,
      "[data-pos-unknown-banner]": (e) => e.dataset.posUnknownBanner !== undefined,
      "[data-pos-unknown-text]": (e) => e.dataset.posUnknownText !== undefined,
      "[data-pos-other-ops-banner]": (e) => e.dataset.posOtherOpsBanner !== undefined,
      "[data-pos-other-ops-text]": (e) => e.dataset.posOtherOpsText !== undefined,
      "[data-pos-other-ops-card]": (e) => e.dataset.posOtherOpsCard !== undefined,
      "[data-pos-other-ops-list]": (e) => e.dataset.posOtherOpsList !== undefined,
      "[data-pos-sent-banner]": (e) => e.dataset.posSentBanner !== undefined,
      "[data-pos-sent-heading]": (e) => e.dataset.posSentHeading !== undefined,
      "[data-pos-sent-list]": (e) => e.dataset.posSentList !== undefined,
      "[data-pos-queue-error]": (e) => e.dataset.posQueueError !== undefined,
      "[data-pos-blocked-notice]": (e) => e.dataset.posBlockedNotice !== undefined,
      "[data-pos-attention-card]": (e) => e.dataset.posAttentionCard !== undefined,
      "[data-pos-attention-list]": (e) => e.dataset.posAttentionList !== undefined,
      "[data-pos-prov-store]": (e) => e.dataset.posProvStore !== undefined,
      "[data-pos-prov-meta]": (e) => e.dataset.posProvMeta !== undefined,
      "[data-pos-prov-lines]": (e) => e.dataset.posProvLines !== undefined,
      "[data-pos-prov-totals]": (e) => e.dataset.posProvTotals !== undefined,
      "[data-pos-provisional-print]": (e) => e.dataset.posProvisionalPrint !== undefined,
      "[data-pos-provisional-close]": (e) => e.dataset.posProvisionalClose !== undefined,
      "[data-pos-session-warning-text]": (e) => e.dataset.posSessionWarningText !== undefined,
      "[data-pos-discard-form]": (e) => e.dataset.posDiscardForm !== undefined,
      "[data-pos-discard-error]": (e) => e.dataset.posDiscardError !== undefined,
      "[data-pos-discard-cancel]": (e) => e.dataset.posDiscardCancel !== undefined,
    };
    const pred = map[sel];
    if (pred) return this.descendants().find(pred) || null;
    return this.querySelectorAll(sel)[0] || null;
  }
  cloneNode() {
    const copy = new FakeEl(this.tagName);
    copy.dataset = { ...this.dataset };
    copy.name = this.name;
    copy.type = this.type;
    copy._value = this._value;
    copy.checked = this.checked;
    copy.hidden = this.hidden;
    copy.textContent = this.textContent;
    copy.className = this.className;
    for (const c of this.children) copy.append(c.cloneNode());
    return copy;
  }
}
