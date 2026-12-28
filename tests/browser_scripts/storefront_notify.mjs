// Tests storefront-notify.js (no permission on load, legacy page/bundle safety, single-order off
// keeps subscription) and the push/click handlers in publishing/worker.js.
// Usage: node storefront_notify.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import vm from "node:vm";

const jsDir = process.argv[2];
const rootDir = dirname(dirname(jsDir));
const load = (name) =>
  import("data:text/javascript;base64," + readFileSync(join(jsDir, name)).toString("base64"));

const { createOrderNotifier } = await load("storefront-notify.js");

class FakeEl {
  constructor() {
    this.hidden = false;
    this.disabled = false;
    this.textContent = "";
    this.attrs = {};
    this.listeners = {};
  }
  setAttribute(k, v) { this.attrs[k] = v; }
  addEventListener(type, fn) { this.listeners[type] = fn; }
}

const storage = new Map();
globalThis.localStorage = {
  getItem: (k) => (storage.has(k) ? storage.get(k) : null),
  setItem: (k, v) => storage.set(k, v),
  removeItem: (k) => storage.delete(k),
};
globalThis.location = { pathname: "/s/demo/" };
globalThis.window = {};

let permissionCalls = 0;
let unsubscribes = 0;
let requests = [];
let installingState = "installed";
const fakeSub = {
  endpoint: "https://fcm.googleapis.com/fcm/send/cust-1",
  options: { applicationServerKey: new Uint8Array([1, 2, 3]).buffer },
  toJSON() {
    return {
      endpoint: this.endpoint,
      keys: { p256dh: "p256dh-val", auth: "auth-val" },
    };
  },
  async unsubscribe() { unsubscribes += 1; },
};
const fakeReg = {
  active: { state: "activated" },
  installing: null,
  async update() {
    if (installingState === "redundant") {
      this.installing = {
        state: "installing",
        addEventListener(_, cb) {
          this.state = "redundant";
          queueMicrotask(cb);
        },
      };
    }
  },
  pushManager: {
    getSubscription: async () => fakeSub,
    subscribe: async () => fakeSub,
  },
};

globalThis.window.PushManager = function PushManager() {};
globalThis.Notification = {
  permission: "default",
  requestPermission: async () => {
    permissionCalls += 1;
    globalThis.Notification.permission = "granted";
    return "granted";
  },
};
globalThis.window.Notification = globalThis.Notification;
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: {
    serviceWorker: {
      register: async () => fakeReg,
      getRegistration: async () => fakeReg,
    },
  },
});

const dict = {
  "storefront.notify_enable": "Avisar quando o pedido mudar",
  "storefront.notify_disable": "Parar avisos deste pedido",
  "storefront.notify_active": "Ativos",
  "storefront.notify_blocked": "Bloqueados",
  "storefront.notify_error": "Erro",
};
const safeT = (k) => dict[k] || "";
let refusal = 0;
const request = async (path, body) => {
  requests.push({ path, body });
  const status = refusal || (body.enabled ? 200 : 204);
  return { response: { ok: status < 400, status }, body: {} };
};

// 1. Old published bundle without notify keys keeps the block hidden and asks nothing.
{
  const box = new FakeEl(), btn = new FakeEl(), status = new FakeEl();
  const notifier = createOrderNotifier({ box, btn, status, safeT: () => "", locale: () => "pt-BR", request });
  notifier.update({ order_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", cancel_token: "tok" }, "AQID");
  assert.equal(box.hidden, true);
  assert.equal(permissionCalls, 0);
}

// 2. Old page without elements tolerates update/close.
{
  const notifier = createOrderNotifier({ box: null, btn: null, status: null, safeT, locale: () => "pt-BR", request });
  notifier.update({ order_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", cancel_token: "tok" }, "AQID");
  notifier.close();
  assert.equal(permissionCalls, 0);
}

// 3. Normal enable asks permission ONLY on tap, and turning off one order NEVER calls unsubscribe().
{
  const box = new FakeEl(), btn = new FakeEl(), status = new FakeEl();
  const notifier = createOrderNotifier({ box, btn, status, safeT, locale: () => "pt-BR", request });
  notifier.update({ order_id: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", cancel_token: "tok-a" }, "AQID");
  assert.equal(box.hidden, false);
  assert.equal(permissionCalls, 0);
  await btn.listeners.click();
  assert.equal(permissionCalls, 1);
  assert.equal(requests.at(-1).body.enabled, true);
  assert.equal(btn.textContent, dict["storefront.notify_disable"]);

  // The server refused to stop (too many requests, or an error): the notices are still on.
  for (refusal of [429, 500]) {
    await btn.listeners.click();
    assert.equal(requests.at(-1).body.enabled, false);
    assert.equal(btn.textContent, dict["storefront.notify_disable"]);
    assert.equal(status.textContent, dict["storefront.notify_error"]);
  }
  refusal = 0;

  await btn.listeners.click();
  assert.equal(btn.textContent, dict["storefront.notify_enable"]);
  assert.equal(requests.at(-1).body.enabled, false);
  assert.equal(requests.at(-1).body.endpoint, fakeSub.endpoint);
  assert.equal(unsubscribes, 0, "stopping one order must keep shared push subscription");
}

// 4. Redundant installing worker aborts with error and does not POST enabled: true.
{
  installingState = "redundant";
  const countBefore = requests.length;
  const box = new FakeEl(), btn = new FakeEl(), status = new FakeEl();
  const notifier = createOrderNotifier({ box, btn, status, safeT, locale: () => "pt-BR", request });
  notifier.update({ order_id: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", cancel_token: "tok-b" }, "AQID");
  await btn.listeners.click();
  assert.equal(requests.length, countBefore);
  assert.equal(status.textContent, "Erro");
}

// 5. Storefront service worker validates 32-hex order ids on notificationclick.
const swSource = readFileSync(join(rootDir, "src/application/delivery/publishing/worker.js"), "utf8");
const ORIGIN = "https://qr.example.test";
const SCOPE = "/s/demo/";
async function tapStore(order) {
  const listeners = {};
  const pending = [];
  let shown = null;
  let opened = null;
  const self = {
    location: { origin: ORIGIN },
    addEventListener: (type, fn) => { listeners[type] = fn; },
    registration: { showNotification: async (t, opts) => { shown = { t, ...opts, close() {} }; } },
    clients: { matchAll: async () => [], openWindow: async (url) => { opened = url; } },
  };
  const preamble = `const CACHE_PREFIX = "p";\nconst CACHE_NAME = "c";\nconst SCOPE = "${SCOPE}";\nconst INDEX_SHA256 = "0";\nconst SHELL = [];\n`;
  vm.runInNewContext(preamble + swSource, { self, URL });
  const waitUntil = (p) => pending.push(p);
  listeners.push({ data: { json: () => ({ title: "Demo", body: "Pronto", tag: "order-1", order }) }, waitUntil });
  await Promise.all(pending);
  assert.equal(shown.renotify, true);
  listeners.notificationclick({ notification: shown, waitUntil });
  await Promise.all(pending);
  return opened;
}

const validId = "0123456789abcdef0123456789abcdef";
assert.equal(await tapStore(validId), ORIGIN + SCOPE + "?order=" + validId);
assert.equal(await tapStore("../evil"), ORIGIN + SCOPE);
assert.equal(await tapStore("https://evil.test/"), ORIGIN + SCOPE);
assert.equal(await tapStore(undefined), ORIGIN + SCOPE);

console.log("storefront notify: ok");
