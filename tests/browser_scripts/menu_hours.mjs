import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";

const jsDir = process.argv[2];
const fixturePath = path.resolve(jsDir, "../../tests/fixtures/menu_hours_cases.json");
const source = fs.readFileSync(path.join(jsDir, "menu.js"), "utf8");
const cases = JSON.parse(fs.readFileSync(fixturePath, "utf8"));

const LABELS = {
  "pt-BR": {
    open_until: "Aberto agora · fecha às {time}",
    open_24h: "Aberto agora · 24h",
    closed: "Fechado",
    closed_opens_today: "Fechado · abre hoje às {time}",
    closed_opens_tomorrow: "Fechado · abre amanhã às {time}",
    closed_opens_day: "Fechado · abre {day} às {time}",
    special_heading: "Datas especiais",
    weekdays: ["Segunda", "Terça", "Quarta", "Quinta", "Sexta", "Sábado", "Domingo"],
  },
  en: {
    open_until: "Open now · closes at {time}",
    open_24h: "Open now · 24h",
    closed: "Closed",
    closed_opens_today: "Closed · opens today at {time}",
    closed_opens_tomorrow: "Closed · opens tomorrow at {time}",
    closed_opens_day: "Closed · opens {day} at {time}",
    special_heading: "Special dates",
    weekdays: ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"],
  },
  es: {
    open_until: "Abierto ahora · cierra a las {time}",
    open_24h: "Abierto ahora · 24h",
    closed: "Cerrado",
    closed_opens_today: "Cerrado · abre hoy a las {time}",
    closed_opens_tomorrow: "Cerrado · abre mañana a las {time}",
    closed_opens_day: "Cerrado · abre {day} a las {time}",
    special_heading: "Fechas especiales",
    weekdays: ["Lunes", "Martes", "Miércoles", "Jueves", "Viernes", "Sábado", "Domingo"],
  },
};

function makeClassList() {
  const set = new Set();
  return {
    add: (...c) => c.forEach((x) => set.add(x)),
    remove: (...c) => c.forEach((x) => set.delete(x)),
    contains: (x) => set.has(x),
    toggle: (x, force) => (force === undefined ? (set.has(x) ? set.delete(x) : set.add(x)) : force ? set.add(x) : set.delete(x)),
  };
}

function makeEl(tag = "div") {
  return {
    tagName: tag.toUpperCase(),
    textContent: "",
    hidden: false,
    dataset: {},
    children: [],
    classList: makeClassList(),
    get firstChild() {
      return this.children[0] || null;
    },
    appendChild(child) {
      this.children.push(child);
    },
    removeChild(child) {
      const idx = this.children.indexOf(child);
      if (idx >= 0) this.children.splice(idx, 1);
    },
    setAttribute() {},
    addEventListener() {},
  };
}

function runMenu(hoursPayload, instantIso, initialLocale = "pt-BR") {
  const listeners = new Map();
  const statusEl = makeEl("span");
  statusEl.hidden = true;
  const specialBox = makeEl("div");
  specialBox.hidden = true;
  const specialList = makeEl("ul");
  const hoursEl = hoursPayload ? { textContent: JSON.stringify(hoursPayload) } : null;

  const FakeDate = class extends Date {
    constructor(...args) {
      if (args.length === 0) super(instantIso);
      else super(...args);
    }
    static now() {
      return new Date(instantIso).getTime();
    }
  };

  const doc = {
    documentElement: { lang: initialLocale },
    hidden: false,
    readyState: "complete",
    referrer: "",
    getElementById(id) {
      if (id === "qr-menu-hours") return hoursEl;
      return null;
    },
    querySelector(sel) {
      if (sel === "[data-menu-hours-status]") return statusEl;
      if (sel === "[data-menu-hours-special]") return specialBox;
      if (sel === "[data-menu-hours-special-list]") return specialList;
      return null;
    },
    querySelectorAll() {
      return [];
    },
    createElement: (tag) => makeEl(tag),
    addEventListener() {},
  };

  const win = {
    location: { protocol: "https:", origin: "https://qrcardapio.com.br", pathname: "/c/teste", search: "" },
    addEventListener(name, fn) {
      if (!listeners.has(name)) listeners.set(name, []);
      listeners.get(name).push(fn);
    },
    dispatchEvent(ev) {
      for (const fn of listeners.get(ev.type) || []) fn(ev);
    },
  };

  const ctx = {
    window: win,
    document: doc,
    location: win.location,
    URL,
    URLSearchParams,
    Intl,
    Date: FakeDate,
    CustomEvent: class {
      constructor(type, init) {
        this.type = type;
        this.detail = init?.detail;
      }
    },
    localStorage: { getItem: () => null, setItem() {} },
    sessionStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    performance: { getEntriesByType: () => [] },
    setInterval: () => 0,
    requestAnimationFrame: (fn) => fn(),
  };

  vm.runInNewContext(source, ctx);
  return { statusEl, specialBox, specialList, win };
}

// Shared parity cases with Rust Schedule::service_at.
for (const c of cases) {
  const { statusEl } = runMenu(
    { timeZone: c.timeZone, weekly: c.weekly, exceptions: c.exceptions, labels: LABELS },
    c.instant
  );
  assert.equal(statusEl.hidden, false, c.name);
  assert.equal(statusEl.classList.contains("is-open"), c.expectedOpen, c.name);
  assert.equal(statusEl.classList.contains("is-closed"), !c.expectedOpen, c.name);
  if (c.expectedClosePt) {
    assert.ok(statusEl.textContent.includes(c.expectedClosePt), `${c.name}: got ${statusEl.textContent}`);
  }
  if (c.expectedTextPt) {
    assert.equal(statusEl.textContent, c.expectedTextPt, c.name);
  }
}

// Tomorrow label, language switch without reload, and upcoming special days.
const langRun = runMenu(
  {
    timeZone: "America/Sao_Paulo",
    weekly: [[[1080, 1380]], [[1080, 1380]], [[1080, 1380]], [[1080, 1380]], [[1080, 1380]], [[1080, 1380]], [[1080, 1380]]],
    exceptions: { "2026-12-01": [], "2026-12-10": [[720, 1080]] },
    labels: LABELS,
  },
  "2026-12-08T02:30:00Z" // 2026-12-07 23:30 BRT -> closed, opens tomorrow at 18h!
);
assert.equal(langRun.statusEl.textContent, "Fechado · abre amanhã às 18h");
assert.equal(langRun.specialBox.hidden, false);
assert.equal(langRun.specialList.children.length, 1);
assert.equal(langRun.specialList.children[0].textContent, "10/12: 12:00–18:00");

langRun.win.dispatchEvent({ type: "qr:langchange", detail: { locale: "en" } });
assert.equal(langRun.statusEl.textContent, "Closed · opens tomorrow at 18:00");
assert.equal(langRun.specialList.children[0].textContent, "2026-12-10: 12:00–18:00");

// Page without #qr-menu-hours stays completely untouched.
const noHours = runMenu(null, "2026-12-08T02:30:00Z");
assert.equal(noHours.statusEl.hidden, true);
assert.equal(noHours.statusEl.textContent, "");

console.log("menu_hours.mjs passed");
