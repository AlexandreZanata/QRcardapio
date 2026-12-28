// Minimal fake browser for notify_page.mjs and notify_courier.mjs: elements, storage, one push
// subscription and a server that answers from a list. Each `open` is a new visit to the page.
import { join } from "node:path";
import { pathToFileURL } from "node:url";

export const KEY = "AQID"; // bytes 1, 2, 3
export const flush = () => new Promise((resolve) => setTimeout(resolve, 5));

export class FakeEl {
  constructor(dataset = {}, found = {}) {
    this.dataset = dataset;
    this.found = found;
    this.hidden = false;
    this.disabled = false;
    this.open = false;
    this.textContent = "";
    this.children = [];
    this.submits = 0;
    this.classes = new Set();
    this.classList = { add: (name) => this.classes.add(name) };
    this.listeners = {};
  }
  querySelector(selector) { return this.found[selector]?.[0] ?? null; }
  querySelectorAll(selector) { return this.found[selector] ?? []; }
  addEventListener(type, fn) { this.listeners[type] = fn; }
  append(child) { this.children.push(child); }
  prepend(child) {
    this.children = [child, ...this.children.filter((el) => el !== child)];
  }
  tap() { return this.listeners.click(); }
  submit() { this.submits += 1; }
}

export class FakeBrowser {
  constructor() {
    this.storage = new Map();
    this.permission = "default";
    this.supported = true;
    this.subscription = null;
    this.subscriptions = 0;
    this.unsubscribed = [];
    this.log = [];
    this.answers = [];
    this.assigned = null;
    this.visits = 0;
  }

  subscribe(keyBytes = [1, 2, 3]) {
    this.subscriptions += 1;
    const endpoint = `https://push.example.test/${this.subscriptions}`;
    this.subscription = {
      endpoint,
      options: { applicationServerKey: new Uint8Array(keyBytes).buffer },
      toJSON: () => ({ endpoint, keys: { p256dh: "p", auth: "a" } }),
      unsubscribe: async () => {
        this.unsubscribed.push(endpoint);
        this.subscription = null;
      },
    };
    return this.subscription;
  }

  // The next answers of the server, in order. Without one the server answers 200 with a new id.
  // An answer with `after` comes when that promise ends.
  answer(...answers) { this.answers.push(...answers); }

  posts(part) { return this.log.filter((entry) => entry.url?.includes(part)); }

  install(document) {
    const browser = this;
    const registration = {
      active: { state: "activated" },
      pushManager: {
        getSubscription: async () => browser.subscription,
        subscribe: async () => browser.subscribe(),
      },
    };
    const Notification = {
      get permission() { return browser.permission; },
      requestPermission: async () => {
        browser.log.push({ permission: true });
        if (browser.permission === "default") browser.permission = "granted";
        return browser.permission;
      },
    };
    Object.defineProperty(globalThis, "navigator", {
      configurable: true,
      value: {
        serviceWorker: {
          register: async () => registration,
          getRegistration: async () => registration,
        },
      },
    });
    globalThis.localStorage = {
      get length() { return browser.storage.size; },
      key: (index) => [...browser.storage.keys()][index],
      getItem: (key) => browser.storage.get(key) ?? null,
      setItem: (key, value) => browser.storage.set(key, value),
      removeItem: (key) => browser.storage.delete(key),
    };
    // No window.QRI18n: the page must not need i18n.js, which starts later.
    globalThis.window = {
      Notification,
      ...(browser.supported ? { PushManager: class {} } : {}),
      location: { assign: (url) => { browser.assigned = url; } },
    };
    globalThis.Notification = Notification;
    globalThis.document = { readyState: "interactive", ...document };
    globalThis.fetch = async (url, options) => {
      const body = JSON.parse(options.body);
      browser.log.push({ url, body });
      const answer = browser.answers.shift() ?? {};
      await answer.after;
      if (answer.offline) throw new TypeError("network error");
      const status = answer.status ?? 200;
      return {
        status,
        ok: status >= 200 && status < 300,
        redirected: answer.redirected ?? false,
        json: async () => ({ id: answer.id ?? "new-id", replaced_oldest: answer.replaced ?? false }),
      };
    };
  }

  // The query makes Node run the script again for each visit.
  async visit(jsDir, script, document) {
    this.install(document);
    this.visits += 1;
    await import(`${pathToFileURL(join(jsDir, script)).href}?visit=${this.visits}-${Math.random()}`);
    await flush();
  }
}
