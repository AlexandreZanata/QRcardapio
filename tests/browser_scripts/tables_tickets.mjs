// Verifies tables-tickets.js pauses ETag polling while printing, stores ETag only after DOM swap,
// and triggers the audio chime when a new unprinted order arrives.
// Usage: node tables_tickets.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const source = readFileSync(join(process.argv[2], "tables-tickets.js"), "utf8");

let chimeCount = 0;
const bodyClasses = new Set();
let intervalFn = null;
const docListeners = {};
let clickHandler = null;
let printCalls = 0;

function makeList(ids) {
  const list = {
    ids,
    replacedBy: null,
    contains: () => false,
    querySelectorAll: (sel) =>
      sel === "[data-ticket-unprinted='1']"
        ? ids.map((id) => ({ dataset: { ticketOrderId: id } }))
        : [],
    replaceWith(next) {
      list.replacedBy = next;
    },
  };
  return list;
}

const initialList = makeList(["ord-1"]);
const updatedList = makeList(["ord-1", "ord-2"]);
const soundBtn = {
  attrs: {},
  setAttribute(k, v) { this.attrs[k] = v; },
  addEventListener(type, fn) { this[type] = fn; },
};

const fetchCalls = [];
let nextResponse = { status: 200, ok: true, redirected: false, headers: { get: () => '"tt-v2"' }, text: async () => "<html></html>" };
let parsedNext = updatedList;

const context = {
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
    querySelector(sel) {
      if (sel === "[data-tables-sound]") return soundBtn;
      if (sel === "[data-tables-tickets-list]") return initialList;
      return null;
    },
    addEventListener(type, fn) {
      docListeners[type] = fn;
      if (type === "click") clickHandler = fn;
    },
  },
  window: {
    location: { reload() {} },
    print() {
      printCalls += 1;
      assert.equal(bodyClasses.has("is-printing-tables"), true);
    },
    setInterval(fn) { intervalFn = fn; },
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
      return { querySelector: () => parsedNext };
    }
  },
  fetch: async (_url, init) => {
    fetchCalls.push(init.headers["If-None-Match"] || "");
    return nextResponse;
  },
  Set,
  Array,
  Boolean,
};

vm.runInNewContext(source, context);
await soundBtn.click();
const afterEnable = chimeCount;

// Pause while printing: no fetch is sent.
bodyClasses.add("is-printing-tables");
await intervalFn();
assert.equal(fetchCalls.length, 0);
bodyClasses.delete("is-printing-tables");

// Failed body read must not advance ETag.
nextResponse = {
  status: 200,
  ok: true,
  redirected: false,
  headers: { get: () => '"tt-bad"' },
  text: async () => { throw new Error("cut stream"); },
};
await intervalFn();
assert.equal(fetchCalls[0], "");

// Valid response with new order updates DOM, plays chime (3 tones), and stores ETag.
nextResponse = {
  status: 200,
  ok: true,
  redirected: false,
  headers: { get: () => '"tt-v2"' },
  text: async () => "<html>ok</html>",
};
await intervalFn();
assert.equal(fetchCalls[1], "");
assert.equal(initialList.replacedBy, updatedList);
assert.equal(chimeCount, afterEnable + 3);

// Next poll sends the stored ETag.
nextResponse = { status: 304, ok: false, redirected: false, headers: { get: () => "" } };
await intervalFn();
assert.equal(fetchCalls[2], '"tt-v2"');

// Print-all sets and clears printing class around window.print().
clickHandler({ target: { closest: (sel) => (sel === "[data-tables-print-all]" ? {} : null) } });
assert.equal(printCalls, 1);
assert.equal(bodyClasses.has("is-printing-tables"), false);
