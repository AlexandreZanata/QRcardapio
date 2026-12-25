// Runs the courier script against a minimal fake page. Usage: node script.mjs <fleet-courier.js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const source = readFileSync(process.argv[2], "utf8");

/** Loads the script in a fresh page whose courier shares a position every 20 seconds. */
function openPage({ answer, geolocationError = null }) {
  const page = { reads: 0, posts: [], timers: new Map(), listeners: new Map() };
  page.messages = ["blocked", "stopped"].map((name) => ({
    hidden: true,
    dataset: { locationMessage: name },
  }));
  const appRoot = {
    dataset: { locationCsrf: "token" },
    querySelectorAll: () => page.messages,
  };
  page.document = {
    visibilityState: "visible",
    querySelector: () => appRoot,
    querySelectorAll: () => [],
    addEventListener: (type, listener) => page.listeners.set(type, listener),
    removeEventListener: (type) => page.listeners.delete(type),
  };
  let nextTimer = 1;
  vm.runInNewContext(source, {
    document: page.document,
    URLSearchParams,
    navigator: {
      geolocation: {
        getCurrentPosition(onSuccess, onError) {
          page.reads += 1;
          if (geolocationError) onError(geolocationError);
          else onSuccess({ coords: { latitude: -23.561414, longitude: -46.655881, accuracy: 8 } });
        },
      },
    },
    window: {
      setInterval(callback) {
        page.timers.set(nextTimer, callback);
        return nextTimer++;
      },
      clearInterval: (id) => page.timers.delete(id),
    },
    fetch: async (url, options) => {
      page.posts.push(String(options.body));
      return { redirected: false, ...answer };
    },
  });
  page.tick = async () => {
    for (const callback of [...page.timers.values()]) callback();
    await new Promise((resolve) => setImmediate(resolve));
  };
  page.setVisible = (visible) => {
    page.document.visibilityState = visible ? "visible" : "hidden";
    page.listeners.get("visibilitychange")?.();
  };
  page.shown = () => page.messages.filter((m) => !m.hidden).map((m) => m.dataset.locationMessage);
  return page;
}

// Accepted positions keep flowing, pause in the background and resume in the foreground.
const sharing = openPage({ answer: { status: 204 } });
await sharing.tick();
await sharing.tick();
assert.equal(sharing.reads, 3);
assert.match(sharing.posts[0], /latitude_e6=-23561414&longitude_e6=-46655881&accuracy_m=8/);
sharing.setVisible(false);
await sharing.tick();
assert.equal(sharing.reads, 3);
sharing.setVisible(true);
assert.equal(sharing.reads, 4);
assert.deepEqual(sharing.shown(), []);

// A temporary refusal must not end sharing.
const limited = openPage({ answer: { status: 429 } });
await limited.tick();
await limited.tick();
assert.equal(limited.reads, 3);

// Delivery ended, consent or session gone: no further reading, not even after refocusing.
for (const answer of [{ status: 404 }, { status: 403 }, { status: 200, redirected: true }]) {
  const ended = openPage({ answer });
  await ended.tick();
  const reads = ended.reads;
  await ended.tick();
  ended.setVisible(false);
  ended.setVisible(true);
  await ended.tick();
  assert.equal(ended.reads, reads, JSON.stringify(answer));
  assert.equal(ended.timers.size, 0);
  assert.deepEqual(ended.shown(), ["stopped"]);
}

// Denied permission is shown and final; a timeout is shown but retried.
const denied = openPage({ answer: {}, geolocationError: { code: 1, PERMISSION_DENIED: 1 } });
await denied.tick();
assert.equal(denied.reads, 1);
assert.deepEqual(denied.shown(), ["blocked"]);
assert.equal(denied.posts.length, 0);
const timeout = openPage({ answer: {}, geolocationError: { code: 3, PERMISSION_DENIED: 1 } });
await timeout.tick();
assert.equal(timeout.reads, 2);
assert.deepEqual(timeout.shown(), ["blocked"]);
