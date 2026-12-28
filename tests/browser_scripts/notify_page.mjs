// Tests notify-page.js: the state shown, the card of this browser, the id sent again, the older
// alert that is only forgotten when the server confirms, and the hand over between people.
// Usage: node notify_page.mjs <static/js>
import assert from "node:assert/strict";
import { FakeBrowser, FakeEl, KEY, flush } from "./notify_browser.mjs";

const jsDir = process.argv[2];
const ID_KEY = "qrc-notify-unit1-ana";
const ADDRESS_KEY = "qrc-notify-address-unit1-ana";
const LEGACY_KEY = "qrc-delivery-push-unit1-ana";
const REGISTER = "/dashboard/notifications/devices";

function buildPage(deviceIds, knownIds, unit) {
  const badge = () => Object.assign(new FakeEl(), { hidden: true });
  const cards = deviceIds.map((id) => new FakeEl({ notifyDevice: id }, {
    "[data-device-current-badge]": [badge()],
    "[data-notify-remove]": [new FakeEl({}, { button: [new FakeEl()] })],
  }));
  const list = new FakeEl();
  list.children = [...cards];
  cards.forEach((card) => { card.parentElement = list; });
  const states = ["active", "inactive", "blocked", "unsupported"]
    .map((state) => Object.assign(new FakeEl({ notifyState: state }), { hidden: true, textContent: "from the server" }));
  const button = Object.assign(new FakeEl(), { hidden: true });
  const error = Object.assign(new FakeEl(), { hidden: true });
  const blockedHelp = new FakeEl();
  const iphoneHelp = new FakeEl();
  const root = new FakeEl({ unit, account: "ana", csrf: "csrf", publicKey: KEY, knownIds: knownIds.join(" ") }, {
    "[data-notify-activate]": [button],
    "[data-notify-error]": [error],
    "[data-notify-state]": states,
    "[data-notify-device]": cards,
    "[data-notify-blocked-help]": [blockedHelp],
    "[data-notify-iphone-help]": [iphoneHelp],
  });
  return {
    button, error, blockedHelp, iphoneHelp, list, cards,
    shown: () => states.filter((el) => !el.hidden).map((el) => el.dataset.notifyState),
    texts: () => new Set(states.map((el) => el.textContent)),
    document: { querySelector: (selector) => (selector === "[data-notify-page]" ? root : null) },
  };
}

async function visit(browser, deviceIds = [], knownIds = deviceIds, unit = "unit1") {
  const page = buildPage(deviceIds, knownIds, unit);
  await browser.visit(jsDir, "notify-page.js", page.document);
  return page;
}

// 1. Nothing registered: one state, the button, no question and no request on load.
{
  const browser = new FakeBrowser();
  const page = await visit(browser);
  assert.deepEqual(page.shown(), ["inactive"]);
  assert.deepEqual([...page.texts()], ["from the server"], "the script writes no text of its own");
  assert.equal(page.button.hidden, false);
  assert.deepEqual(browser.log, []);

  // The tap asks for the permission first and then registers.
  await page.button.tap();
  assert.equal(browser.log[0].permission, true);
  assert.equal(browser.log[1].url, REGISTER);
  assert.equal(browser.log[1].body.device_id, null);
  assert.equal(browser.storage.get(ID_KEY), "new-id");
  assert.equal(browser.assigned, "/dashboard/notifications");
}

// 2. Registered browser: its card opens and comes first, the others stay closed. The address is
//    sent again with the id, so a changed one does not become a second device.
{
  const browser = new FakeBrowser();
  browser.permission = "granted";
  browser.subscribe();
  browser.storage.set(ID_KEY, "d2");
  browser.answer({ id: "d2" });
  const page = await visit(browser, ["d1", "d2", "d3"]);
  assert.deepEqual(page.shown(), ["active"]);
  assert.equal(page.button.hidden, true);
  assert.deepEqual(page.cards.map((card) => card.open), [false, true, false]);
  assert.deepEqual(page.list.children.map((card) => card.dataset.notifyDevice), ["d2", "d1", "d3"]);
  assert.equal(page.cards[1].querySelector("[data-device-current-badge]").hidden, false);
  assert.deepEqual(browser.posts(REGISTER).map((post) => post.body.device_id), ["d2"]);
}

// 3. The browser lost the subscription: the id stays and goes with the next activation. The page
//    does not list the device any more once a notice found its address gone.
for (const [permission, listed] of [["default", ["d1"]], ["granted", []]]) {
  const browser = new FakeBrowser();
  browser.permission = permission;
  browser.storage.set(ID_KEY, "d1");
  const page = await visit(browser, listed);
  assert.deepEqual(page.shown(), ["inactive"]);
  await page.button.tap();
  assert.equal(browser.posts(REGISTER)[0].body.device_id, "d1");
}

// 3b. The server erased the address and kept the row: the page asks the browser for a new one, gives
//     it and opens once more. When that fails, the button is there. A removed row stays off.
for (const [knownIds, answer, assigned, shown] of [
  [["d1"], { id: "d1" }, "/dashboard/notifications", []],
  [["d1"], { status: 500 }, null, ["inactive"]],
  [["d1"], { offline: true }, null, ["inactive"]],
  [[], {}, null, ["inactive"]],
]) {
  const browser = new FakeBrowser();
  browser.permission = "granted";
  browser.storage.set(ADDRESS_KEY, browser.subscribe().endpoint);
  browser.storage.set(ID_KEY, "d1");
  browser.answer(answer);
  const page = await visit(browser, [], knownIds);
  assert.equal(browser.posts(REGISTER).length, knownIds.length);
  assert.equal(browser.unsubscribed.length, knownIds.length);
  assert.ok(browser.posts(REGISTER).every((post) => !browser.unsubscribed.includes(post.body.endpoint)));
  assert.equal(browser.assigned, assigned);
  assert.deepEqual(page.shown(), shown);
}

// 3c. Two stores in one browser share its subscription. After a new password the first one asks for a
//     new address and the second one takes the same, so the first keeps ringing.
{
  const browser = new FakeBrowser();
  for (const [unit, id] of [["unit1", "d1"], ["unit2", "d2"]]) {
    browser.answer({ id });
    await (await visit(browser, [], [], unit)).button.tap();
  }
  const sent = () => browser.posts(REGISTER).map((post) => [post.body.device_id, post.body.endpoint.at(-1)]);
  assert.deepEqual(sent(), [[null, "1"], [null, "1"]]);
  for (const [unit, id] of [["unit1", "d1"], ["unit2", "d2"]]) {
    browser.answer({ id });
    await visit(browser, [], [id], unit);
  }
  assert.deepEqual(sent().slice(2), [["d1", "2"], ["d2", "2"]]);
  assert.equal(browser.unsubscribed.length, 1);
}

// 4. Blocked and unsupported browsers open the right help and offer no button.
{
  const browser = new FakeBrowser();
  browser.permission = "denied";
  const page = await visit(browser);
  assert.deepEqual(page.shown(), ["blocked"]);
  assert.equal(page.button.hidden, true);
  assert.equal(page.blockedHelp.open, true);
  assert.equal(page.iphoneHelp.open, false);

  const old = new FakeBrowser();
  old.supported = false;
  const oldPage = await visit(old);
  assert.deepEqual(oldPage.shown(), ["unsupported"]);
  assert.equal(oldPage.button.hidden, true);
  assert.equal(oldPage.iphoneHelp.open, true);
}

// 5. The older alert of the order page is forgotten only when the server confirms.
for (const [answer, kept] of [
  [{ status: 204 }, false],
  [{ status: 404 }, false],
  [{ status: 429 }, true],
  [{ status: 500 }, true],
  [{ status: 200, redirected: true }, true],
  [{ offline: true }, true],
]) {
  const browser = new FakeBrowser();
  browser.storage.set(LEGACY_KEY, "old-id");
  const page = await visit(browser);
  browser.answer({ id: "d1" }, answer);
  await page.button.tap();
  assert.equal(browser.posts("/push-subscriptions/old-id/revoke").length, 1);
  assert.equal(browser.storage.has(LEGACY_KEY), kept, JSON.stringify(answer));
  assert.equal(browser.assigned, "/dashboard/notifications", "the new alert is on in any case");
}

// 6. A shared phone: after Ana activates, the ids of other people on this page are forgotten in
//    every unit. Her own ids, and those of the courier page, stay.
{
  const browser = new FakeBrowser();
  for (const key of ["qrc-notify-unit1-bia", "qrc-notify-unit2-bia", "qrc-notify-address-unit2-bia", "qrc-notify-unit2-ana", "qrc-courier-notify-unit1-bia"]) {
    browser.storage.set(key, "x");
  }
  const page = await visit(browser);
  assert.equal(browser.storage.has("qrc-notify-unit1-bia"), true, "a visit forgets nobody");
  await page.button.tap();
  assert.deepEqual([...browser.storage.keys()].sort(), ["qrc-courier-notify-unit1-bia", ID_KEY, ADDRESS_KEY, "qrc-notify-unit2-ana"].sort());
}

// 7. The address belongs to somebody else: a new one is made and sent, once.
{
  const browser = new FakeBrowser();
  const page = await visit(browser);
  browser.answer({ status: 409 }, { id: "d9" });
  await page.button.tap();
  const sent = browser.posts(REGISTER).map((post) => post.body.endpoint);
  assert.equal(sent.length, 2);
  assert.notEqual(sent[0], sent[1]);
  assert.deepEqual(browser.unsubscribed, [sent[0]]);
  assert.equal(browser.storage.get(ID_KEY), "d9");

  const again = new FakeBrowser();
  const refused = await visit(again);
  again.answer({ status: 409 }, { status: 409 });
  await refused.button.tap();
  assert.equal(again.posts(REGISTER).length, 2);
  assert.equal(refused.error.hidden, false);
  assert.equal(again.storage.has(ID_KEY), false);
}

// 8. The removal of this browser waits for the registration that the page sent on load, so the
//    server never handles that one last. The removal of another device does not wait.
{
  const browser = new FakeBrowser();
  browser.permission = "granted";
  browser.subscribe();
  browser.storage.set(ID_KEY, "d1");
  let arrive;
  browser.answer({ id: "d1", after: new Promise((resolve) => { arrive = resolve; }) });
  const page = await visit(browser, ["d1", "d2"]);
  const [form, otherForm] = page.cards.map((card) => card.querySelector("[data-notify-remove]"));
  let prevented = false;
  const removed = form.listeners.submit({ preventDefault: () => { prevented = true; } });
  await flush();
  assert.equal(prevented, true);
  assert.equal(form.submits, 0, "the removal does not overtake the registration");
  assert.equal(form.querySelector("button").disabled, true);
  arrive();
  await removed;
  assert.equal(form.submits, 1);
  assert.equal(form.querySelector("button").disabled, false);
  assert.equal(otherForm.listeners.submit, undefined);
}

console.log("notify page: ok");
