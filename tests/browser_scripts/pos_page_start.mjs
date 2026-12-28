// How the QR POS counter page starts in a browser: its module scripts run before i18n.js, start on
// DOMContentLoaded, and the dictionary arrives later. Nothing here calls an init function by hand.
// Usage: node pos_page_start.mjs <static/js>
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

import { MemStorage } from "./pos_dom.mjs";
import { makeFakeEnv, settle } from "./pos_page.mjs";

const root = process.argv[2];
const read = (path) => readFileSync(join(root, "../..", path), "utf8");
const { saveSale } = await import(pathToFileURL(join(root, "pos-queue.js")).href);

/** Runs the module scripts of the template in their order, each with `?v=`, as the served page does. */
async function loadScriptsOf(template, version) {
  const names = [...read(`templates/dashboard/pos/${template}`).matchAll(/type="module" src="\/static\/js\/([\w-]+\.js)"/g)];
  assert.ok(names.length > 0);
  for (const [, name] of names) await import(`${pathToFileURL(join(root, name)).href}?v=${version}`);
  return names.map(([, name]) => name);
}

// The texts that the server prints in the page, from the real list of keys and the real dictionary.
const dictionary = JSON.parse(read("i18n/pt-BR.json"));
const keyList = read("src/rendering/pos_terminal.rs").split("const TERMINAL_TEXT_KEYS")[1].split("];")[0];
const texts = Object.fromEntries([...keyList.matchAll(/"([\w.]+)"/g)].map(([, key]) => [key, dictionary[key]]));
assert.deepEqual(Object.keys(texts).filter((key) => !dictionary[key]), []);

const RAW_KEY = /\b(pos|error|commerce)\.[a-z_]+/;
const visibleTexts = (env) => env.root.descendants().map((el) => el.textContent).filter(Boolean);

function openPage(terminal, { stored = [], reload = "" } = {}) {
  const env = makeFakeEnv({
    includeForm: !terminal.locked,
    terminal: { establishment_id: "est1", idle_minutes: 10, token: "csrf.swA", by_pin: true, open_sessions: [], texts, ...terminal },
  });
  const calls = [];
  globalThis.window.localStorage = new MemStorage();
  globalThis.window.sessionStorage = new MemStorage();
  for (const [key, entry] of stored) {
    const saved = saveSale(globalThis.window.localStorage, "est1", "opA", key, entry);
    if (key === reload) globalThis.window.sessionStorage.setItem("qrc:pos:reload:est1", saved.storageKey);
  }
  globalThis.fetch = async (url) => {
    calls.push(url);
    return {
      ok: true, status: 200, type: "basic",
      json: async () => ({ token: "csrf.swA", establishment_id: "est1", operator_id: "opA", locked: Boolean(terminal.locked), open_sessions: [] }),
    };
  };
  return { env, calls };
}

/** i18n.js is deferred: it runs after the modules, and its dictionary is still on the way. */
function runDeferredI18n() {
  globalThis.window.QRI18n = {
    t: () => null,
    getActiveLocale: () => "pt-BR",
    formatPriceCentavos: (c) => `R$ ${new Intl.NumberFormat("pt-BR", { minimumFractionDigits: 2 }).format(c / 100)}`,
  };
  globalThis.document.fire("DOMContentLoaded", {});
}

const refused = (n, error, total, lines) => ({
  n, total, error, state: "attention", offline: true, sold_at: new Date().toISOString(),
  fields: [["cash_session_id", "s1"], ...lines, ["cash_amount", "40"]],
});

// 1. The counter page.
{
  const { env, calls } = openPage({ operator_id: "opA", operator_code: "ANA" }, {
    stored: [
      ["K-HALF", refused(1, "pos.error.tender_mismatch", 123450, [["product_id", "p1"], ["half_product_id", "p2"], ["quantity", "1"]])],
      ["K-GONE", refused(2, "pos.error.product_unavailable", 1000, [["product_id", "gone"], ["quantity", "1"]])],
    ],
    reload: "K-HALF",
  });
  const loaded = await loadScriptsOf("counter.html", "counter");
  assert.deepEqual(loaded, ["pos.js", "pos-operator.js", "pos-offline.js"]);
  await settle();
  // Nothing started yet: no listener on the keypad, no list, no restored sale and no request.
  assert.equal(env.digits[0].listeners.click, undefined);
  assert.equal(env.attentionList.children.length, 0);
  assert.equal(env.fields.keyInput.value, "K-INIT");
  assert.deepEqual(calls, []);

  runDeferredI18n();
  for (const key of env.digits) await key.emit("click");
  assert.equal(env.pinInput.value, "2580");
  assert.equal(env.fields.keyInput.value, "K-HALF");
  assert.equal(env.fields.row1.querySelector("[data-pos-half]").value, "p2");
  assert.equal(env.fields.totalOut.textContent, "R$ 50,00");
  // The first list already has its sentences and the money format of the page, without the dictionary.
  const shown = visibleTexts(env);
  assert.deepEqual(shown.filter((text) => RAW_KEY.test(text)), []);
  assert.ok(shown.includes("R$ 1.234,50"));
  assert.ok(shown.includes(dictionary["pos.error.product_unavailable"]));
  assert.ok(shown.includes(`1x ${dictionary["pos.offline.unknown_item"]}`));
  await settle();
  assert.deepEqual(visibleTexts(env).filter((text) => RAW_KEY.test(text)), []);
  assert.deepEqual(calls, ["/dashboard/pos/sales/context"]);
  env.restoreTimers();
}

// 2. The locked page opens its dialog with the sentence of the server.
{
  const { env } = openPage({ operator_id: "", operator_code: "", locked: true });
  env.pinError.textContent = dictionary["pos.pin.locked_body"];
  env.pinError.hidden = false;
  delete globalThis.window.QRI18n;
  const loaded = await loadScriptsOf("locked.html", "locked");
  assert.deepEqual(loaded, ["pos-operator.js", "pos-offline.js"]);
  assert.equal(env.operatorDialog.open, false);
  runDeferredI18n();
  await settle();
  assert.equal(env.operatorDialog.open, true);
  assert.equal(env.pinError.textContent, dictionary["pos.pin.locked_body"]);
  for (const key of env.digits) await key.emit("click");
  assert.equal(env.pinInput.value, "2580");
  env.restoreTimers();
}

process.exit(0);
