// Tests notify-courier.js: the button does what it says, a failed stop is not shown as off, and
// the place of the card. Usage: node notify_courier.mjs <static/js>
import assert from "node:assert/strict";
import { FakeBrowser, FakeEl, KEY, flush } from "./notify_browser.mjs";

const jsDir = process.argv[2];
const ID_KEY = "qrc-courier-notify-unit1-ana";
const ADDRESS_KEY = "qrc-courier-notify-address-unit1-ana";
const REGISTER = "/courier/notifications";
const TEXTS = {
  activate: "Turn on", disable: "Turn off", active: "On", inactive: "Off", blocked: "Blocked", unsupported: "None",
};

function buildPage(ids, knownIds) {
  const hidden = (dataset) => Object.assign(new FakeEl(dataset), { hidden: true });
  const button = hidden();
  const status = new FakeEl();
  const error = hidden();
  const replaced = hidden();
  const blockedHelp = new FakeEl();
  const others = hidden({ ids });
  const othersDone = hidden();
  const bottom = new FakeEl();
  const whenOff = new FakeEl({ courierNotifyWhen: "off" });
  const whenOn = hidden({ courierNotifyWhen: "on" });
  const root = new FakeEl({ unit: "unit1", account: "ana", csrf: "csrf", publicKey: KEY, knownIds }, {
    "[data-courier-notify-toggle]": [button],
    "[data-courier-notify-others]": [others],
    "[data-courier-notify-others-done]": [othersDone],
    "[data-courier-notify-status]": [status],
    "[data-courier-notify-replaced]": [replaced],
    "[data-courier-notify-error]": [error],
    "[data-courier-notify-blocked]": [blockedHelp],
    "[data-courier-notify-iphone]": [new FakeEl()],
  });
  return {
    root, button, status, error, bottom, blockedHelp, others, othersDone,
    hints: () => [whenOff, whenOn].filter((el) => !el.hidden).map((el) => el.dataset.courierNotifyWhen),
    document: {
      querySelector: (selector) => ({ "[data-courier-notify]": root, "[data-courier-notify-bottom]": bottom })[selector] ?? null,
      querySelectorAll: (selector) => (selector === "[data-courier-notify-when]" ? [whenOff, whenOn] : []),
      getElementById: (id) => (id === "qr-fleet-notify-i18n" ? { textContent: JSON.stringify(TEXTS) } : null),
    },
  };
}

async function visit(browser, ids = "d1", knownIds = "d1 d8 d9") {
  const page = buildPage(ids, knownIds);
  await browser.visit(jsDir, "notify-courier.js", page.document);
  return page;
}

const activeBrowser = () => {
  const browser = new FakeBrowser();
  browser.permission = "granted";
  browser.storage.set(ADDRESS_KEY, browser.subscribe().endpoint);
  browser.storage.set(ID_KEY, "d1");
  browser.answer({ id: "d1" });
  return browser;
};

// 1. An earlier activation left an id, but the browser has no working subscription any more. The
//    button says "Turn on", so one tap turns on: it asks first, revokes nothing and sends the id.
for (const prepare of [
  (browser) => { browser.permission = "default"; browser.subscribe(); },
  (browser) => { browser.permission = "granted"; },
  (browser) => { browser.permission = "granted"; browser.subscribe([9, 9, 9]); }, // the server key changed
]) {
  const browser = new FakeBrowser();
  browser.storage.set(ID_KEY, "d1");
  prepare(browser);
  const page = await visit(browser);
  assert.equal(page.button.textContent, TEXTS.activate);
  assert.deepEqual(page.hints(), ["off"]);
  assert.deepEqual(page.bottom.children, [], "the card stays after the new offers");
  assert.deepEqual(browser.log, []);

  browser.answer({ id: "d1" });
  await page.button.tap();
  assert.equal(browser.log[0].permission, true);
  assert.equal(browser.posts("/revoke").length, 0);
  assert.equal(browser.posts(REGISTER)[0].body.device_id, "d1");
  assert.equal(page.status.textContent, TEXTS.active);
  assert.equal(page.button.textContent, TEXTS.disable);
  assert.deepEqual(page.hints(), ["on"]);
  assert.deepEqual(page.bottom.children, [], "the card does not move under the finger");
}

// 2. Already on: the card goes to the end of the page and the button stops the notices.
{
  const browser = activeBrowser();
  const page = await visit(browser);
  assert.equal(page.button.textContent, TEXTS.disable);
  assert.deepEqual(page.hints(), ["on"]);
  assert.deepEqual(page.bottom.children, [page.root]);
  browser.answer({ status: 204 });
  await page.button.tap();
  assert.equal(browser.posts("/courier/notifications/d1/revoke").length, 1);
  assert.equal(page.status.textContent, TEXTS.inactive);
  assert.equal(browser.storage.has(ID_KEY), false);
  assert.equal(browser.storage.has(ADDRESS_KEY), false);
  assert.deepEqual(page.hints(), ["off"]);
}

// 3. A stop that the server did not confirm: still on, with a message. An expired session answers
//    with the login page, which is a 200 after a redirect.
for (const answer of [{ status: 200, redirected: true }, { status: 500 }, { offline: true }]) {
  const browser = activeBrowser();
  const page = await visit(browser);
  browser.answer(answer);
  await page.button.tap();
  assert.equal(page.status.textContent, TEXTS.active, JSON.stringify(answer));
  assert.equal(page.button.textContent, TEXTS.disable);
  assert.equal(page.error.hidden, false);
  assert.equal(browser.storage.get(ID_KEY), "d1");
}

// 4. Blocked by the browser: the help opens and there is no button.
{
  const browser = activeBrowser();
  browser.permission = "denied";
  const page = await visit(browser);
  assert.equal(page.status.textContent, TEXTS.blocked);
  assert.equal(page.button.hidden, true);
  assert.equal(page.blockedHelp.open, true);
}

// 5. The phone of another courier: activation forgets his id, and an address that the server has
//    for somebody else is replaced once.
{
  const browser = new FakeBrowser();
  browser.storage.set("qrc-courier-notify-unit1-bia", "x");
  browser.storage.set("qrc-notify-unit1-bia", "x");
  const page = await visit(browser);
  browser.answer({ status: 409 }, { id: "d5" });
  await page.button.tap();
  assert.equal(browser.posts(REGISTER).length, 2);
  assert.equal(browser.unsubscribed.length, 1);
  assert.deepEqual([...browser.storage.keys()].sort(), [ID_KEY, ADDRESS_KEY, "qrc-notify-unit1-bia"].sort());
  assert.equal(page.status.textContent, TEXTS.active);
}

// 6. A stop while the registration of the load has no answer yet waits for it, so the server never
//    handles the registration after the stop. What is stopped is the device of that answer.
for (const answer of [{ id: "d2" }, { offline: true }]) {
  const browser = activeBrowser();
  let arrive;
  browser.answers = [{ ...answer, after: new Promise((resolve) => { arrive = resolve; }) }, { status: 204 }];
  const page = await visit(browser);
  assert.equal(page.button.textContent, TEXTS.disable);
  const stopped = page.button.tap();
  await flush();
  assert.equal(browser.posts("/revoke").length, 0, "the stop does not overtake the registration");
  assert.equal(page.button.disabled, true);

  arrive();
  await stopped;
  assert.deepEqual(browser.posts("/revoke").map((post) => post.url), [`${REGISTER}/${answer.id ?? "d1"}/revoke`]);
  assert.equal(browser.storage.has(ID_KEY), false);
  assert.equal(page.status.textContent, TEXTS.inactive);
  assert.equal(page.button.disabled, false);
}

// 7. Phones no longer in hand: the button shows only when the server knows another one, keeps this
//    phone as it is, and stays with a message when the server did not confirm.
{
  const alone = await visit(activeBrowser(), "d1");
  assert.equal(alone.others.hidden, true);

  const browser = activeBrowser();
  const page = await visit(browser, "d1 d8 d9");
  assert.equal(page.others.hidden, false);
  browser.answer({ status: 200, redirected: true });
  await page.others.tap();
  assert.equal(page.error.hidden, false);
  assert.equal(page.others.hidden, false);
  assert.equal(page.othersDone.hidden, true);

  browser.answer({ status: 204 });
  await page.others.tap();
  const sent = browser.posts(`${REGISTER}/others/revoke`);
  assert.deepEqual(sent.map((post) => post.body), Array(2).fill({ _csrf: "csrf", device_id: "d1" }));
  assert.equal(page.error.hidden, true);
  assert.equal(page.others.hidden, true);
  assert.equal(page.othersDone.hidden, false);
  assert.equal(page.status.textContent, TEXTS.active);
  assert.equal(browser.storage.get(ID_KEY), "d1");

  // A phone that never turned the notices on stops all of them.
  const fresh = new FakeBrowser();
  const freshPage = await visit(fresh, "d1 d8");
  assert.equal(freshPage.others.hidden, false);
  fresh.answer({ status: 204 });
  await freshPage.others.tap();
  assert.equal(fresh.posts("/others/revoke")[0].body.device_id, null);
}

// 8. This phone was turned off from another one: it shows "off" and sends nothing on its own.
{
  const browser = activeBrowser();
  const page = await visit(browser, "d8", "d8");
  assert.equal(page.status.textContent, TEXTS.inactive);
  assert.equal(page.button.textContent, TEXTS.activate);
  assert.deepEqual(browser.log, []);
}

// 9. The server erased the address of this phone and kept its row: the page asks the browser for a new
//    one and says "on" only after the server confirmed it.
for (const [answer, state] of [[{ id: "d1" }, "active"], [{ status: 500 }, "inactive"], [{ offline: true }, "inactive"]]) {
  const browser = activeBrowser();
  const old = browser.subscription.endpoint;
  browser.answers = [answer];
  const page = await visit(browser, "", "d1");
  assert.equal(page.status.textContent, TEXTS[state]);
  assert.deepEqual(browser.unsubscribed, [old]);
  const sent = browser.posts(REGISTER);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].body.device_id, "d1");
  assert.notEqual(sent[0].body.endpoint, old);
  assert.equal(page.bottom.children.length, state === "active" ? 1 : 0);
}

console.log("notify courier: ok");
