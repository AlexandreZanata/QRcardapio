// Courier phone notifications on /courier. The page has no i18n.js: texts come from
// #qr-fleet-notify-i18n in the language of the page.

import { deviceMemory, postJson, pushDevice, pushSupported, wasRevoked } from "./notify-device.js";

function initCourierNotify() {
  const root = document.querySelector("[data-courier-notify]");
  const i18nEl = document.getElementById("qr-fleet-notify-i18n");
  if (!root || !i18nEl) return;

  let dict = {};
  try {
    dict = JSON.parse(i18nEl.textContent || "{}");
  } catch {
    return;
  }
  const t = (key) => (typeof dict[key] === "string" ? dict[key] : "");

  const toggleBtn = root.querySelector("[data-courier-notify-toggle]");
  const statusEl = root.querySelector("[data-courier-notify-status]");
  const replacedEl = root.querySelector("[data-courier-notify-replaced]");
  const errorEl = root.querySelector("[data-courier-notify-error]");
  const { unit, account, csrf, publicKey, knownIds } = root.dataset;
  const memory = deviceMemory("qrc-courier-notify-", unit, account);

  // Phones that this courier no longer has: the server names them, and this one stays as it is.
  const othersBtn = root.querySelector("[data-courier-notify-others]");
  const others = () => othersBtn.dataset.ids.split(" ").filter((id) => id && id !== memory.id());
  othersBtn.hidden = !others().length;
  othersBtn.addEventListener("click", async () => {
    errorEl.hidden = true;
    othersBtn.disabled = true;
    try {
      // A refresh of the page load may still give this phone its id.
      await refreshing;
      const answer = await postJson("/courier/notifications/others/revoke", { _csrf: csrf, device_id: memory.id() });
      if (!answer.ok || answer.redirected) throw new Error("revoke failed");
      othersBtn.hidden = true;
      root.querySelector("[data-courier-notify-others-done]").hidden = false;
    } catch {
      errorEl.hidden = false;
    } finally {
      othersBtn.disabled = false;
    }
  });

  // True only while this browser has a working subscription registered for this courier. The
  // button does what it says, whatever id an earlier activation left behind.
  let active = false;
  // The registration that the page sends on load, while it has no answer yet.
  let refreshing = Promise.resolve();

  const show = (state) => {
    active = state === "active";
    statusEl.textContent = t(state);
    toggleBtn.hidden = state === "blocked" || state === "unsupported";
    toggleBtn.textContent = t(active ? "disable" : "activate");
    document.querySelectorAll("[data-courier-notify-when]").forEach((el) => {
      el.hidden = (el.dataset.courierNotifyWhen === "on") !== active;
    });
    if (state === "blocked") root.querySelector("[data-courier-notify-blocked]").open = true;
    if (state === "unsupported") root.querySelector("[data-courier-notify-iphone]").open = true;
  };

  if (!pushSupported()) {
    show("unsupported");
    return;
  }

  const device = pushDevice({
    publicKey,
    workerUrl: "/courier/notifications/sw.js",
    workerScope: "/courier/notifications/",
    registerUrl: "/courier/notifications",
    csrf,
    memory,
  });

  const revoke = async () => {
    const url = `/courier/notifications/${encodeURIComponent(memory.id())}/revoke`;
    if (!wasRevoked(await postJson(url, { _csrf: csrf }))) throw new Error("revoke failed");
    memory.clear();
  };

  const sync = async () => {
    if (Notification.permission === "denied") {
      show("blocked");
      return;
    }
    let subscription = null;
    // A phone that was turned off from another one stays off until somebody turns it on here.
    if (Notification.permission === "granted" && memory.isIn(knownIds)) {
      subscription = await device.current().catch(() => null);
    }
    const ringing = memory.isIn(othersBtn.dataset.ids);
    if (subscription && !ringing) {
      // The server erased the address: "on" only after it confirms a new one.
      const renewed = device.renew(subscription).catch(() => null);
      refreshing = renewed;
      subscription = await renewed;
    }
    if (!subscription) {
      show("inactive");
      return;
    }
    show("active");
    // Already on: deliveries come first and the switch waits at the end of the page. It moves
    // only here, never under the finger of a courier who just turned it on.
    document.querySelector("[data-courier-notify-bottom]")?.append(root);
    // The address may have changed since the last visit. Offline, the next visit sends it.
    if (ringing) refreshing = device.refresh(subscription).catch(() => {});
  };

  toggleBtn.addEventListener("click", async () => {
    errorEl.hidden = true;
    replacedEl.hidden = true;
    toggleBtn.disabled = true;
    try {
      if (active) {
        // A registration that the server handles after the stop would turn this phone on again.
        await refreshing;
        await revoke();
        show("inactive");
        return;
      }
      const permission = await Notification.requestPermission();
      if (permission === "denied") show("blocked");
      if (permission !== "granted") return;
      const saved = await device.activate();
      show("active");
      replacedEl.hidden = !saved.replaced_oldest;
    } catch {
      errorEl.hidden = false;
    } finally {
      toggleBtn.disabled = false;
    }
  });

  sync();
}

initCourierNotify();
