// Tests notify-worker.js path allowlists, foreign URLs, malformed payloads, renotify, and focus/open.
// Usage: node notify_worker.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const workerBody = readFileSync(join(process.argv[2], "notify-worker.js"), "utf8");
const ORIGIN = "https://qr.example.test";
const TEAM_PATHS = [
  "/dashboard/notifications",
  "/dashboard/delivery/orders",
  "/dashboard/integrations/orders",
  "/dashboard/tables",
  "/dashboard/pos",
  "/dashboard/delivery/ratings",
];
const COURIER_PATHS = ["/courier"];

async function runWorker(paths, home, payload, existingTabs = []) {
  const listeners = {};
  const pending = [];
  let shown = null;
  let opened = null;
  let focused = null;
  const self = {
    location: { origin: ORIGIN },
    addEventListener: (type, fn) => { listeners[type] = fn; },
    registration: {
      showNotification: async (title, options) => {
        shown = { title, ...options, close() {} };
      },
    },
    clients: {
      matchAll: async (opts) => {
        assert.equal(opts.includeUncontrolled, true);
        return existingTabs.map((url) => ({
          url,
          focus: async () => { focused = url; },
          navigate: () => { throw new Error("must not call navigate"); },
        }));
      },
      openWindow: async (url) => { opened = url; },
    },
  };
  const source = `const PATHS = ${JSON.stringify(paths)};\nconst HOME = ${JSON.stringify(home)};\n${workerBody}`;
  vm.runInNewContext(source, { self, URL });
  assert.equal(listeners.fetch, undefined, "notify-worker must not register a fetch handler");
  const waitUntil = (p) => pending.push(p);
  listeners.push({ data: { json: () => payload }, waitUntil });
  await Promise.all(pending);
  if (shown) {
    listeners.notificationclick({ notification: shown, waitUntil });
    await Promise.all(pending);
  }
  return { shown, opened, focused };
}

for (const path of TEAM_PATHS) {
  const res = await runWorker(TEAM_PATHS, "/dashboard/notifications", {
    title: "Loja",
    body: "Novo pedido #1",
    tag: "order-1",
    path,
  });
  assert.equal(res.shown.renotify, true);
  assert.equal(res.shown.icon, "/static/icons/icon-192.png");
  assert.equal(res.opened, ORIGIN + path);
}

for (const bad of ["https://evil.test/", "/courier", "/dashboard/delivery/orders?next=/x", undefined]) {
  const res = await runWorker(TEAM_PATHS, "/dashboard/notifications", {
    title: "Loja",
    body: "Aviso",
    tag: "t1",
    path: bad,
  });
  assert.equal(res.opened, ORIGIN + "/dashboard/notifications", String(bad));
}

// Focuses matching open tab without calling navigate().
const focusedRes = await runWorker(
  TEAM_PATHS,
  "/dashboard/notifications",
  { title: "Loja", body: "Pedido #2", tag: "order-2", path: "/dashboard/delivery/orders" },
  [ORIGIN + "/dashboard/delivery/orders.csv", ORIGIN + "/dashboard/delivery/orders"],
);
assert.equal(focusedRes.focused, ORIGIN + "/dashboard/delivery/orders");
assert.equal(focusedRes.opened, null);

// Courier worker restricts taps to /courier only.
const courierBad = await runWorker(COURIER_PATHS, "/courier", {
  title: "Loja",
  body: "Nova entrega",
  tag: "delivery-1",
  path: "/dashboard/delivery/orders",
});
assert.equal(courierBad.opened, ORIGIN + "/courier");

// Malformed message shows nothing.
const badPayload = await runWorker(TEAM_PATHS, "/dashboard/notifications", { title: 123, body: null });
assert.equal(badPayload.shown, null);

console.log("notify worker: ok");
