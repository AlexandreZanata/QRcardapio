// Verifies tables-tickets.js pauses ETag polling while printing, stores ETag only after DOM swap,
// triggers the audio chime when a new unprinted order arrives, tracks printed entries across
// polls and reloads in sessionStorage, scopes print-one, and supports Ctrl+P (beforeprint).
// Usage: node tables_tickets.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const source = readFileSync(join(process.argv[2], "tables-tickets.js"), "utf8");

function createStorage() {
  const map = new Map();
  return {
    getItem: (k) => (map.has(k) ? map.get(k) : null),
    setItem: (k, v) => map.set(k, String(v)),
    removeItem: (k) => map.delete(k),
  };
}

function makeInput(name, value) {
  const node = {
    type: "hidden",
    name,
    value,
    removed: false,
    remove() {
      this.removed = true;
      if (this.parent) {
        this.parent.inputs = this.parent.inputs.filter((x) => x !== this);
      }
    },
  };
  return node;
}

function makeList(entries) {
  const markAllBtn = { disabled: false };
  const markAllForm = {
    inputs: entries.map((e) => makeInput("order_entry", e)),
    append(node) {
      node.parent = this;
      this.inputs.push(node);
    },
    querySelector(sel) {
      return sel === "[data-tables-mark-all-btn]" ? markAllBtn : null;
    },
    querySelectorAll(sel) {
      return sel === "input[name='order_entry']" ? [...this.inputs] : [];
    },
  };
  markAllForm.inputs.forEach((inp) => { inp.parent = markAllForm; });

  const cards = entries.map((entry) => {
    const orderId = entry.split(":")[0];
    return {
      dataset: { ticketOrderId: orderId, ticketEntry: entry },
      classList: { add() {}, remove() {} },
      querySelector: () => null,
    };
  });

  const list = {
    entries,
    markAllBtn,
    markAllForm,
    cards,
    replacedBy: null,
    contains: () => false,
    querySelector(sel) {
      return sel === "[data-tables-mark-all-form]" ? markAllForm : null;
    },
    querySelectorAll(sel) {
      return sel === "[data-ticket-unprinted='1']" ? cards : [];
    },
    replaceWith(next) {
      list.replacedBy = next;
    },
    submittedEntries() {
      return markAllForm.inputs.map((i) => i.value);
    },
  };
  return list;
}

function boot({ initialEntries, storage, fetchImpl }) {
  let chimeCount = 0;
  const bodyClasses = new Set();
  let intervalFn = null;
  const docListeners = {};
  const winListeners = {};
  let printCalls = 0;
  const list = makeList(initialEntries);
  const soundBtn = {
    attrs: {},
    setAttribute(k, v) { this.attrs[k] = v; },
    addEventListener(type, fn) { this[type] = fn; },
  };
  const context = {
    sessionStorage: storage,
    document: {
      hidden: false,
      activeElement: null,
      body: {
        classList: {
          add: (...cls) => cls.forEach((c) => bodyClasses.add(c)),
          remove: (...cls) => cls.forEach((c) => bodyClasses.delete(c)),
          contains: (c) => bodyClasses.has(c),
        },
      },
      createElement: () => makeInput("", ""),
      querySelector(sel) {
        if (sel === "[data-tables-sound]") return soundBtn;
        if (sel === "[data-tables-tickets-list]") return list;
        return null;
      },
      addEventListener(type, fn) {
        docListeners[type] = fn;
      },
    },
    window: {
      location: { reload() {} },
      print() {
        printCalls += 1;
        assert.equal(bodyClasses.has("is-printing-tables"), true);
      },
      setInterval(fn) { intervalFn = fn; },
      addEventListener(type, fn) { winListeners[type] = fn; },
    },
    location: { href: "https://menu.example.test/dashboard/tables/tickets" },
    AudioContext: class {
      constructor() { this.state = "suspended"; this.currentTime = 0; this.destination = {}; }
      async resume() { this.state = "running"; }
      async suspend() { this.state = "suspended"; }
      createOscillator() {
        chimeCount += 1;
        return { frequency: { value: 0 }, connect() { return this; }, start() {}, stop() {} };
      }
      createGain() {
        return {
          gain: { setValueAtTime() {}, exponentialRampToValueAtTime() {} },
          connect() { return this; },
        };
      }
    },
    DOMParser: class {
      parseFromString() {
        return { querySelector: () => fetchImpl.nextList };
      }
    },
    fetch: fetchImpl.fetch,
    Set,
    Array,
    Boolean,
    JSON,
  };
  vm.runInNewContext(source, context);
  return {
    list,
    soundBtn,
    bodyClasses,
    get chimeCount() { return chimeCount; },
    get printCalls() { return printCalls; },
    tick: () => intervalFn(),
    click: (ev) => docListeners.click(ev),
    submit: (ev) => docListeners.submit(ev),
    beforeprint: () => winListeners.beforeprint?.(),
  };
}

const storage = createStorage();
const fetchCalls = [];
const fetchState = {
  nextList: makeList(["ord-1:1", "ord-2:1"]),
  nextResponse: { status: 200, ok: true, redirected: false, headers: { get: () => '"tt-v2"' }, text: async () => "<html></html>" },
  fetch: async (_url, init) => {
    fetchCalls.push(init.headers["If-None-Match"] || "");
    return fetchState.nextResponse;
  },
};

const app = boot({ initialEntries: ["ord-1:1"], storage, fetchImpl: fetchState });
await app.soundBtn.click();
const afterEnable = app.chimeCount;

// Before printing, mark-all is disabled and carries no entries.
assert.equal(app.list.markAllBtn.disabled, true);
assert.deepEqual(app.list.submittedEntries(), []);

// Pause while printing: no fetch is sent.
app.bodyClasses.add("is-printing-tables");
await app.tick();
assert.equal(fetchCalls.length, 0);
app.bodyClasses.delete("is-printing-tables");

// Failed body read must not advance ETag.
fetchState.nextResponse = {
  status: 200,
  ok: true,
  redirected: false,
  headers: { get: () => '"tt-bad"' },
  text: async () => { throw new Error("cut stream"); },
};
await app.tick();
assert.equal(fetchCalls[0], "");

// Print-all records only ord-1:1 (what was on screen when printed).
app.click({ target: { closest: (sel) => (sel === "[data-tables-print-all]" ? {} : null) } });
assert.equal(app.printCalls, 1);
assert.equal(app.bodyClasses.has("is-printing-tables"), false);
assert.equal(app.list.markAllBtn.disabled, false);
assert.deepEqual(app.list.submittedEntries(), ["ord-1:1"]);

// Poll brings new order ord-2:1 -> chime plays, ETag advances, and mark-all EXCLUDES ord-2:1!
fetchState.nextResponse = {
  status: 200,
  ok: true,
  redirected: false,
  headers: { get: () => '"tt-v2"' },
  text: async () => "<html>ok</html>",
};
await app.tick();
assert.equal(fetchCalls[1], "");
assert.equal(app.list.replacedBy, fetchState.nextList);
assert.equal(app.chimeCount, afterEnable + 3);
assert.deepEqual(fetchState.nextList.submittedEntries(), ["ord-1:1"]);
assert.equal(fetchState.nextList.markAllBtn.disabled, false);

// Next poll sends the stored ETag.
fetchState.nextResponse = { status: 304, ok: false, redirected: false, headers: { get: () => "" } };
await app.tick();
assert.equal(fetchCalls[2], '"tt-v2"');

// Reload preserves printed ord-1:1 from sessionStorage and keeps newly arrived ord-2:1 excluded.
const afterReload = boot({ initialEntries: ["ord-1:1", "ord-2:1"], storage, fetchImpl: fetchState });
assert.deepEqual(afterReload.list.submittedEntries(), ["ord-1:1"]);
assert.equal(afterReload.list.markAllBtn.disabled, false);

// print-one records only that single card, never the other unprinted order.
const storageOne = createStorage();
const oneApp = boot({ initialEntries: ["ord-a:1", "ord-b:1"], storage: storageOne, fetchImpl: fetchState });
oneApp.click({
  target: {
    closest: (sel) => {
      if (sel === "[data-tables-print-one]") {
        return {
          closest: (inner) => (inner === "[data-ticket-order-id]" ? oneApp.list.cards[1] : null),
        };
      }
      return null;
    },
  },
});
assert.deepEqual(oneApp.list.submittedEntries(), ["ord-b:1"]);

// Ctrl+P (beforeprint without print button) records all entries currently on screen.
const storageCtrlP = createStorage();
const ctrlPApp = boot({ initialEntries: ["ord-x:1", "ord-y:1"], storage: storageCtrlP, fetchImpl: fetchState });
ctrlPApp.beforeprint();
assert.deepEqual(ctrlPApp.list.submittedEntries(), ["ord-x:1", "ord-y:1"]);

// Submit guard prevents submitting empty mark-all form.
const storageEmpty = createStorage();
const emptyApp = boot({ initialEntries: ["ord-z:1"], storage: storageEmpty, fetchImpl: fetchState });
let prevented = false;
emptyApp.submit({
  target: { closest: (sel) => (sel === "[data-tables-mark-all-form]" ? emptyApp.list.markAllForm : null) },
  preventDefault() { prevented = true; },
});
assert.equal(prevented, true);
