// Verifies QR Analytics locale re-formatting including durations and missing elements.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";

const jsDir = process.argv[2];
const source = fs.readFileSync(path.join(jsDir, "analytics.js"), "utf8");

const listeners = new Map();
const dates = [{ dateTime: "2026-12-25", textContent: "" }];
const months = [{ dateTime: "2026-12", textContent: "" }];
const datetimes = [{ dateTime: "2026-12-25T23:30", textContent: "" }];
const days = [{ dataset: { analyticsDay: "2026-12-25" }, textContent: "" }];
const rates = [{ dataset: { bps: "1250", signed: "" }, textContent: "" }];
const durations = [
  { dataset: { seconds: "0" }, textContent: "" },
  { dataset: { seconds: "1080" }, textContent: "" },
  { dataset: { seconds: "3900" }, textContent: "" },
  { dataset: { seconds: "-1" }, textContent: "" },
];

const document = {
  querySelectorAll(selector) {
    if (selector === "[data-analytics-date]") return dates;
    if (selector === "[data-analytics-month]") return months;
    if (selector === "[data-analytics-datetime]") return datetimes;
    if (selector === "[data-analytics-day]") return days;
    if (selector === "[data-bps]") return rates;
    if (selector === "[data-seconds]") return durations;
    return [];
  },
};

const window = {
  addEventListener(name, fn) {
    listeners.set(name, fn);
  },
};

vm.runInNewContext(source, { document, window, Number, Math, String });
const change = listeners.get("qr:langchange");
assert.ok(change, "qr:langchange listener registered");

change({ detail: { locale: "en" } });
assert.equal(dates[0].textContent, "2026-12-25");
assert.equal(months[0].textContent, "2026-12");
assert.equal(datetimes[0].textContent, "2026-12-25 23:30");
assert.equal(days[0].textContent, "12-25");
assert.equal(rates[0].textContent, "+12.5%");
assert.equal(durations[0].textContent, "< 1 min");
assert.equal(durations[1].textContent, "18 min");
assert.equal(durations[2].textContent, "1 h 05");
assert.equal(durations[3].textContent, "—");

change({ detail: { locale: "pt-BR" } });
assert.equal(dates[0].textContent, "25/12/2026");
assert.equal(months[0].textContent, "12/2026");
assert.equal(datetimes[0].textContent, "25/12/2026 23:30");
assert.equal(days[0].textContent, "25/12");
assert.equal(rates[0].textContent, "+12,5%");
assert.equal(durations[2].textContent, "1 h 05");

change({ detail: { locale: "es" } });
assert.equal(months[0].textContent, "12/2026");
assert.equal(datetimes[0].textContent, "25/12/2026 23:30");

// Old pages without [data-seconds] or charts must work without throwing.
const emptyDoc = { querySelectorAll: () => [] };
const emptyListeners = new Map();
vm.runInNewContext(source, {
  document: emptyDoc,
  window: { addEventListener: (n, f) => emptyListeners.set(n, f) },
  Number,
  Math,
  String,
});
emptyListeners.get("qr:langchange")({ detail: { locale: "es" } });
