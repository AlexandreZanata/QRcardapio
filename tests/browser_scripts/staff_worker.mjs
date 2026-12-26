// Sends notifications to the staff service worker and checks the page that a tap opens.
// Usage: node staff_worker.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const source = readFileSync(join(process.argv[2], "delivery-staff-worker.js"), "utf8");
const ORIGIN = "https://qr.example.test";
const DELIVERY = "/dashboard/delivery/orders";
const EXTERNAL = "/dashboard/integrations/orders";

/** Shows one notification, taps it and returns the opened address. */
async function tap(payload) {
  const listeners = {};
  const pending = [];
  let shown;
  let opened;
  const self = {
    location: { origin: ORIGIN },
    addEventListener: (type, listener) => { listeners[type] = listener; },
    registration: { showNotification: async (title, options) => { shown = { title, ...options, close() {} }; } },
    clients: { matchAll: async () => [], openWindow: async url => { opened = url; } },
  };
  vm.runInNewContext(source, { self, URL });
  const waitUntil = promise => pending.push(promise);
  listeners.push({ data: { json: () => payload }, waitUntil });
  await Promise.all(pending);
  listeners.notificationclick({ notification: shown, waitUntil });
  await Promise.all(pending);
  return opened;
}

const message = { title: "Novo pedido", body: "Pedido 1", tag: "event" };
for (const [path, expected] of [
  [EXTERNAL, EXTERNAL],
  [DELIVERY, DELIVERY],
  [undefined, DELIVERY],
  ["https://outside.example.test/", DELIVERY],
  [EXTERNAL + "?next=/logout", DELIVERY],
]) {
  assert.equal(await tap({ ...message, path }), ORIGIN + expected, String(path));
}
console.log("staff worker: ok");
