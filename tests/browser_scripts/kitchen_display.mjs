// Runs the kitchen board script against a fake page, clock and server.
// Usage: node kitchen_display.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import vm from "node:vm";

const source = readFileSync(join(process.argv[2], "kitchen-display.js"), "utf8");
const settle = async () => { for (let i = 0; i < 20; i += 1) await Promise.resolve(); };

class Form {
  constructor(handoff) { this.handoff = handoff; this.dataset = {}; this.action = "/handoff"; this.native = 0; }
  hasAttribute(name) { return this.handoff && name === "data-kds-handoff"; }
  submit() { this.native += 1; }
}

/** Opens a board. `server(request)` answers each request or returns "hang". */
function open(server, { flash = false } = {}) {
  let now = Date.parse("2026-12-26T12:00:00Z");
  let timers = [];
  let nextId = 1;
  const requests = [];
  const listeners = {};
  const page = { reloads: 0, removedFlash: false, html: "BOARD v1", writes: 0 };
  const banner = () => ({ hidden: true });
  const region = {
    querySelectorAll: () => [],
    querySelector: () => null,
    contains: () => false,
    set innerHTML(html) { page.html = html; page.writes += 1; },
  };
  const parts = {
    "[data-kds-offline-banner]": banner(),
    "[data-kds-conflict-banner]": banner(),
    "[data-kds-paused-banner]": banner(),
    "[data-kds-live-indicator]": { hidden: false },
    "[data-kds-tickets-region]": region,
    ".kds-flash": flash ? { remove: () => { page.removedFlash = true; } } : null,
  };
  const attributes = { "data-poll-url": "/board", "data-etag-prefix": "krev-", "data-revision": "7" };
  const board = {
    getAttribute: name => attributes[name] ?? null,
    querySelector: selector => parts[selector] ?? null,
    querySelectorAll: () => [],
    addEventListener: (type, listener) => { listeners[type] = listener; },
  };
  class FakeDate extends Date { static now() { return now; } }
  const context = {
    AbortController,
    // Old tablets know AbortController only.
    AbortSignal: {},
    CSS: { escape: value => value },
    Date: FakeDate,
    FormData: class { *[Symbol.iterator]() { yield ["_csrf", "t"]; } },
    HTMLElement: class {},
    HTMLFormElement: Form,
    URLSearchParams,
    document: {
      hidden: false,
      querySelector: () => board,
      addEventListener: (type, listener) => { listeners[type] = listener; },
    },
    window: { location: { reload: () => { page.reloads += 1; } } },
    setTimeout: (run, ms) => { timers.push({ id: nextId, at: now + ms, run }); return nextId++; },
    setInterval: (run, ms) => { timers.push({ id: nextId, at: now + ms, run, every: ms }); return nextId++; },
    clearTimeout: id => { timers = timers.filter(timer => timer.id !== id); },
    fetch: (url, options) => {
      const request = { url, method: options.method ?? "GET", etag: options.headers["If-None-Match"] ?? null };
      requests.push(request);
      const answer = server(request, requests.length);
      const aborted = new Promise((_, reject) => {
        options.signal?.addEventListener("abort", () => reject(new Error("aborted")));
      });
      aborted.catch(() => {});
      if (answer === "hang") return aborted;
      const text = () => (answer.cut ? aborted : Promise.resolve(answer.body ?? ""));
      return Promise.resolve({
        status: answer.status,
        ok: answer.status >= 200 && answer.status < 300,
        redirected: Boolean(answer.redirected),
        headers: { get: () => answer.etag ?? null },
        text,
      });
    },
  };
  vm.runInNewContext(source, context);
  return {
    page,
    parts,
    requests,
    listeners,
    get offline() { return !parts["[data-kds-offline-banner]"].hidden; },
    get paused() { return !parts["[data-kds-paused-banner]"].hidden; },
    get live() { return !parts["[data-kds-live-indicator]"].hidden; },
    async advance(ms) {
      const end = now + ms;
      for (;;) {
        const due = timers.filter(timer => timer.at <= end).sort((a, b) => a.at - b.at || a.id - b.id)[0];
        if (!due) break;
        now = due.at;
        if (due.every) due.at += due.every;
        else timers = timers.filter(timer => timer !== due);
        due.run();
        await settle();
      }
      now = end;
      await settle();
    },
    async submit(form) {
      let prevented = false;
      const done = listeners.submit({ target: form, preventDefault: () => { prevented = true; } });
      await settle();
      return { prevented, done };
    },
  };
}

const V2 = { status: 200, etag: '"krev-8"', body: "BOARD v2" };
const SAME = { status: 304 };

// A new order whose page is cut halfway is asked for again with the old ETag.
{
  const seen = open((request, count) => {
    if (count === 1) return { ...V2, cut: true };
    return request.etag === '"krev-8"' ? SAME : V2;
  });
  await seen.advance(12000);
  assert.equal(seen.page.html, "BOARD v2");
  assert.deepEqual(seen.requests.slice(0, 3).map(r => r.etag), ['"krev-7"', '"krev-7"', '"krev-8"']);
  assert.equal(seen.page.writes, 1);
  assert.ok(!seen.offline && seen.live);
}

// A server that never answers shows the warning after 15 seconds and keeps one request at a time.
{
  const seen = open(() => "hang");
  await seen.advance(14000);
  assert.ok(!seen.offline);
  await seen.advance(7000);
  assert.ok(seen.offline && !seen.live);
  assert.ok(seen.requests.length <= 5, `${seen.requests.length} requests`);
}

// An ended module is not a connection problem, and the board returns after the renewal.
{
  let status = 403;
  const seen = open(() => (status === 403 ? { status } : V2));
  await seen.advance(20000);
  assert.ok(seen.paused && !seen.offline && !seen.live);
  assert.equal(seen.page.html, "BOARD v1");
  status = 200;
  await seen.advance(2000);
  assert.ok(!seen.paused && seen.live);
  assert.equal(seen.page.html, "BOARD v2");
}

// A disconnected screen reloads instead of showing the login page inside the board.
for (const answer of [{ status: 401 }, { ...V2, redirected: true }]) {
  const seen = open(() => answer);
  await seen.advance(1600);
  assert.equal(seen.page.reloads, 1);
  assert.equal(seen.page.writes, 0);
}

// A hand-off is sent once, a conflict shows its message for a while, and the board is asked for
// again without an ETag even when another request is waiting.
{
  const seen = open(request => {
    if (request.method === "POST") return { status: 409 };
    return request.etag ? "hang" : V2;
  });
  await seen.advance(1600);
  const form = new Form(true);
  form.dataset.submitting = "1";
  assert.ok((await seen.submit(form)).prevented);
  assert.equal(seen.requests.filter(r => r.method === "POST").length, 0);
  delete form.dataset.submitting;
  await (await seen.submit(form)).done;
  assert.deepEqual(seen.requests.map(r => [r.method, r.etag]), [["GET", '"krev-7"'], ["POST", null], ["GET", null]]);
  assert.equal(seen.page.html, "BOARD v2");
  assert.equal(seen.parts["[data-kds-conflict-banner]"].hidden, false);
  assert.equal(form.dataset.submitting, undefined);
  assert.equal(form.native, 0);
  await seen.advance(8100);
  assert.equal(seen.parts["[data-kds-conflict-banner]"].hidden, true);
}

// The answer to the last action leaves the screen by itself.
{
  const seen = open(() => SAME, { flash: true });
  await seen.advance(7000);
  assert.equal(seen.page.removedFlash, false);
  await seen.advance(1500);
  assert.equal(seen.page.removedFlash, true);
}
