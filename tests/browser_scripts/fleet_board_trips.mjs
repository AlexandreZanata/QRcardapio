// Runs fleet-board-trips.js against a fake board: order labels, the submit button and refreshes.
// Usage: node fleet_board_trips.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const source = readFileSync(join(process.argv[2], "fleet-board-trips.js"), "utf8");

class El {
  constructor(props = {}) {
    Object.assign(this, { textContent: "", hidden: false, disabled: false, children: [], listeners: {},
      dataset: {}, value: "", checked: false }, props);
  }
  replaceChildren(...c) { this.children = c; }
  append(...c) { this.children.push(...c); }
  addEventListener(type, fn) { this.listeners[type] = fn; }
}

function board({ boxCount = 0, waiting = false, selects = [], store = {} } = {}) {
  const tags = Array.from({ length: boxCount }, () => new El({ hidden: true }));
  const boxes = tags.map((tag, i) => new El({ value: `d${i}:1`, parentElement: { querySelector: () => tag } }));
  const hosts = new El();
  const submit = new El();
  const summary = new El({ hidden: true });
  const templates = { nth: new El({ textContent: "{number}ª parada" }),
    one: new El({ textContent: "1 entrega escolhida" }),
    other: new El({ textContent: "{count} entregas escolhidas" }) };
  const form = new El({
    querySelector: (selector) => {
      if (selector === "[data-trip-ordered-inputs]") return hosts;
      if (selector === "[data-trip-submit]") return submit;
      if (selector === "[data-trip-summary]") return summary;
      return templates[/data-trip-template="(\w+)"/.exec(selector)?.[1]] ?? null;
    },
  });
  const timers = [];
  const windowListeners = {};
  let reloads = 0;
  vm.runInNewContext(source, {
    document: {
      activeElement: null,
      visibilityState: "visible",
      createElement: () => new El(),
      querySelector: (selector) => {
        if (selector === "[data-trip-create-form]") return boxCount ? form : null;
        if (selector === "[data-board-offer-waiting]") return waiting ? new El() : null;
        if (selector === "input[data-trip-stop]:checked") return boxes.find((b) => b.checked) ?? null;
        return null;
      },
      querySelectorAll: (selector) => {
        if (selector === "input[data-trip-stop]") return boxes;
        if (selector === "select") return selects;
        return [];
      },
    },
    window: {
      addEventListener: (type, fn) => { windowListeners[type] = fn; },
      setTimeout: (fn, ms) => { timers.push({ fn, ms }); return timers.length; },
      setInterval: () => 1,
      clearInterval() {},
      location: { reload: () => { reloads += 1; } },
    },
    sessionStorage: { getItem: (k) => store[k] ?? null, setItem: (k, v) => { store[k] = v; } },
  });
  const check = (i, on) => { boxes[i].checked = on; boxes[i].listeners.change(); };
  return { tags, submit, summary, templates, timers, windowListeners, check, reloads: () => reloads, store };
}

// Order labels follow the order of choosing, and renumber when one is removed.
const page = board({ boxCount: 3 });
assert.equal(page.submit.disabled, true);
assert.equal(page.summary.textContent, "0 entregas escolhidas");
page.check(2, true);
assert.equal(page.summary.textContent, "1 entrega escolhida");
page.check(0, true);
page.check(1, true);
assert.deepEqual(page.tags.map((t) => t.textContent), ["2ª parada", "3ª parada", "1ª parada"]);
assert.equal(page.summary.textContent, "3 entregas escolhidas");
assert.equal(page.submit.disabled, false);
page.check(2, false);
assert.deepEqual(page.tags.map((t) => [t.hidden, t.textContent]),
  [[false, "1ª parada"], [false, "2ª parada"], [true, ""]]);

// A language switch re-reads the translated templates.
page.templates.nth.textContent = "Stop {number}";
page.windowListeners["qr:langchange"]();
assert.equal(page.tags[0].textContent, "Stop 1");

// More than ten cannot be sent.
const many = board({ boxCount: 11 });
for (let i = 0; i < 11; i += 1) many.check(i, true);
assert.equal(many.submit.disabled, true);
many.check(0, false);
assert.equal(many.submit.disabled, false);

// A delivery still waiting for an offer refreshes the board, a limited number of times.
const store = {};
for (let i = 0; i < 6; i += 1) {
  const waitingPage = board({ waiting: true, store });
  assert.equal(waitingPage.timers.length, 1);
  waitingPage.timers[0].fn();
  assert.equal(waitingPage.reloads(), 1);
}
assert.equal(board({ waiting: true, store }).timers.length, 0);
assert.equal(board({ store }).timers.length, 0);
assert.equal(board({ waiting: true, store }).timers.length, 1);

// A select the manager changed keeps the page.
const changed = { selectedIndex: 1, options: [{}, {}] };
const busy = board({ waiting: true, selects: [changed] });
busy.timers[0].fn();
assert.equal(busy.reloads(), 0);

console.log("fleet_board_trips.mjs OK");
