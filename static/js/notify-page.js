// Team notifications page. Every text is already in the page, so nothing here waits for i18n.js.

import { deviceMemory, postJson, pushDevice, pushSupported, wasRevoked } from "./notify-device.js";

function initNotifyPage() {
  const root = document.querySelector("[data-notify-page]");
  if (!root) return;

  const activateBtn = root.querySelector("[data-notify-activate]");
  const errorBox = root.querySelector("[data-notify-error]");
  const { unit, account, csrf, publicKey, knownIds } = root.dataset;
  const memory = deviceMemory("qrc-notify-", unit, account);
  const legacyKey = `qrc-delivery-push-${unit}-${account}`;

  const show = (state) => {
    root.querySelectorAll("[data-notify-state]").forEach((el) => {
      el.hidden = el.dataset.notifyState !== state;
    });
    activateBtn.hidden = state !== "inactive";
    if (state === "blocked") root.querySelector("[data-notify-blocked-help]").open = true;
    if (state === "unsupported") root.querySelector("[data-notify-iphone-help]").open = true;
  };

  // Opens the card of this browser and puts it first. Nothing when the server does not list it.
  const openCurrentCard = () => {
    const id = memory.id();
    const card = [...root.querySelectorAll("[data-notify-device]")].find((el) => el.dataset.notifyDevice === id);
    if (!card) return null;
    card.open = true;
    card.classList.add("is-current");
    card.querySelector("[data-device-current-badge]").hidden = false;
    card.parentElement.prepend(card);
    return card;
  };

  // A registration that the server handles after the removal would turn this browser on again, so
  // the removal waits for the one that the page sent on load.
  const removeAfter = (refreshed) => {
    const form = currentCard.querySelector("[data-notify-remove]");
    form.addEventListener("submit", async (event) => {
      event.preventDefault();
      const button = form.querySelector("button");
      button.disabled = true;
      await refreshed;
      button.disabled = false;
      form.submit();
    });
  };

  // Turns off the older new-order alert of this browser. The key stays when the server did not
  // confirm, so the order page still offers to turn it off and the next activation tries again.
  const retireLegacy = async () => {
    try {
      const oldId = localStorage.getItem(legacyKey);
      if (!oldId) return;
      const url = `/dashboard/delivery/push-subscriptions/${encodeURIComponent(oldId)}/revoke`;
      if (wasRevoked(await postJson(url, { _csrf: csrf }))) localStorage.removeItem(legacyKey);
    } catch {
      // Offline or storage blocked: same as not confirmed.
    }
  };

  const currentCard = openCurrentCard();
  if (!pushSupported()) {
    show("unsupported");
    return;
  }

  const device = pushDevice({
    publicKey,
    workerUrl: "/dashboard/notifications/sw.js",
    workerScope: "/dashboard/notifications/",
    registerUrl: "/dashboard/notifications/devices",
    csrf,
    memory,
  });

  const sync = async () => {
    if (Notification.permission === "denied") {
      show("blocked");
      return;
    }
    let subscription = null;
    if (Notification.permission === "granted" && memory.isIn(knownIds)) {
      subscription = await device.current().catch(() => null);
    }
    // The server lost the address, after a new password for example, and kept the choices.
    if (subscription && !currentCard) {
      const given = await device.refresh(subscription).catch(() => null);
      if (given) {
        window.location.assign("/dashboard/notifications");
        return;
      }
      subscription = null;
    }
    if (!subscription) {
      show("inactive");
      return;
    }
    show("active");
    // The address may have changed since the last visit. Offline, the next visit sends it.
    removeAfter(device.refresh(subscription).catch(() => {}));
  };

  activateBtn.addEventListener("click", async () => {
    errorBox.hidden = true;
    activateBtn.disabled = true;
    try {
      const permission = await Notification.requestPermission();
      if (permission === "denied") show("blocked");
      if (permission !== "granted") return;
      const saved = await device.activate();
      await retireLegacy();
      window.location.assign(saved.replaced_oldest ? "/dashboard/notifications?replaced=1" : "/dashboard/notifications");
    } catch {
      errorBox.hidden = false;
    } finally {
      activateBtn.disabled = false;
    }
  });

  sync();
}

initNotifyPage();
