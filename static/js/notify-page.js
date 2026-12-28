// Team notifications page script. Loaded via <script type="module"> in the page content,
// so initialization waits for DOMContentLoaded (after deferred static/js/i18n.js).

function decodeBase64Url(raw) {
  const padded = raw.replaceAll("-", "+").replaceAll("_", "/").padEnd(Math.ceil(raw.length / 4) * 4, "=");
  return Uint8Array.from(atob(padded), (ch) => ch.charCodeAt(0));
}

function sameKeyBytes(existingKey, serverKey) {
  if (!existingKey) return false;
  const view = new Uint8Array(existingKey);
  if (view.length !== serverKey.length) return false;
  for (let i = 0; i < view.length; i += 1) {
    if (view[i] !== serverKey[i]) return false;
  }
  return true;
}

function waitForActive(registration) {
  if (registration.active) return Promise.resolve(registration);
  const candidate = registration.installing || registration.waiting;
  if (!candidate) return Promise.reject(new Error("worker unavailable"));
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("worker timeout")), 6000);
    candidate.addEventListener("statechange", () => {
      if (registration.active) {
        clearTimeout(timer);
        resolve(registration);
      } else if (candidate.state === "redundant") {
        clearTimeout(timer);
        reject(new Error("worker redundant"));
      }
    });
  });
}

function initNotifyPage() {
  const root = document.querySelector("[data-notify-page]");
  if (!root) return;

  const activateBtn = root.querySelector("[data-notify-activate]");
  const statusText = root.querySelector("[data-notify-status-text]");
  const statusPill = root.querySelector("[data-notify-status-pill]");
  const errorBox = root.querySelector("[data-notify-error]");
  const blockedHelp = root.querySelector("[data-notify-blocked-help]");
  const iphoneHelp = root.querySelector("[data-notify-iphone-help]");
  const scope = root.dataset.scope || "";
  const csrf = root.dataset.csrf || "";
  const publicKeyRaw = root.dataset.publicKey || "";
  const localKey = `qrc-notify-${scope}`;
  const legacyKey = `qrc-delivery-push-${scope}`;
  const swUrl = "/dashboard/notifications/sw.js";
  const swScope = "/dashboard/notifications/";

  const textFor = (i18nKey, fallback) => {
    const translated = window.QRI18n?.t(i18nKey);
    if (translated && translated !== i18nKey) return translated;
    return fallback || "";
  };

  const setStatus = (i18nKey, fallback, active) => {
    const text = textFor(i18nKey, fallback);
    if (statusText) {
      statusText.dataset.i18n = i18nKey;
      statusText.textContent = text;
    }
    if (statusPill) {
      statusPill.hidden = !text;
      statusPill.dataset.i18n = i18nKey;
      statusPill.textContent = text;
      statusPill.classList.toggle("is-active", Boolean(active));
    }
  };

  const showError = (msg) => {
    if (!errorBox) return;
    errorBox.hidden = !msg;
    errorBox.textContent = msg || "";
  };

  const storedId = () => {
    try {
      return localStorage.getItem(localKey);
    } catch {
      return null;
    }
  };

  const saveId = (id) => {
    try {
      localStorage.setItem(localKey, id);
    } catch {
      // Ignore storage failures.
    }
  };

  const markCurrentDevice = (deviceId) => {
    let found = false;
    root.querySelectorAll("[data-device-id]").forEach((card) => {
      if (!card.classList.contains("notify-device-card")) return;
      const match = Boolean(deviceId && card.dataset.deviceId === deviceId);
      card.classList.toggle("is-current", match);
      const badge = card.querySelector("[data-device-current-badge]");
      if (badge) badge.hidden = !match;
      if (match) found = true;
    });
    return found;
  };

  root.querySelectorAll("[data-notify-revoke-form]").forEach((form) => {
    form.addEventListener("submit", () => {
      if (form.dataset.deviceId && form.dataset.deviceId === storedId()) {
        try {
          localStorage.removeItem(localKey);
        } catch {
          // Ignore storage failures.
        }
      }
    });
  });

  const supported = "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;
  if (!supported) {
    setStatus("notify.status.unsupported", root.dataset.statusUnsupported, false);
    if (iphoneHelp) iphoneHelp.open = true;
    return;
  }

  const serverKey = decodeBase64Url(publicKeyRaw);

  const registerSubscription = async (subscription) => {
    const json = subscription.toJSON();
    const response = await fetch("/dashboard/notifications/devices", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ _csrf: csrf, endpoint: json.endpoint, ...json.keys }),
      credentials: "same-origin",
    });
    if (!response.ok || response.redirected) throw new Error("register failed");
    return response.json();
  };

  const retireLegacy = async () => {
    let oldId = null;
    try {
      oldId = localStorage.getItem(legacyKey);
    } catch {
      return;
    }
    if (!oldId) return;
    try {
      await fetch(`/dashboard/delivery/push-subscriptions/${encodeURIComponent(oldId)}/revoke`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ _csrf: csrf }),
        credentials: "same-origin",
      });
      localStorage.removeItem(legacyKey);
    } catch {
      // Keep the legacy key so the next activation can retry revocation.
    }
  };

  const syncCurrentState = async () => {
    if (Notification.permission === "denied") {
      setStatus("notify.status.blocked", root.dataset.statusBlocked, false);
      if (blockedHelp) blockedHelp.open = true;
      if (activateBtn) activateBtn.hidden = true;
      return;
    }
    if (activateBtn) activateBtn.hidden = false;
    const id = storedId();
    const inList = markCurrentDevice(id);
    if (Notification.permission !== "granted" || !id || !inList) {
      setStatus("notify.status.inactive", root.dataset.statusInactive, false);
      return;
    }
    try {
      const reg = await navigator.serviceWorker.getRegistration(swScope);
      const sub = await reg?.pushManager.getSubscription();
      if (!sub || !sameKeyBytes(sub.options?.applicationServerKey, serverKey)) {
        setStatus("notify.status.inactive", root.dataset.statusInactive, false);
        return;
      }
      setStatus("notify.status.active", root.dataset.statusActive, true);
      if (activateBtn) activateBtn.hidden = true;
      // Quietly re-register so a rotated browser endpoint repairs itself.
      const saved = await registerSubscription(sub);
      if (saved?.id) saveId(saved.id);
    } catch {
      setStatus("notify.status.active", root.dataset.statusActive, true);
    }
  };

  activateBtn?.addEventListener("click", async () => {
    showError("");
    activateBtn.disabled = true;
    try {
      const permission = await Notification.requestPermission();
      if (permission !== "granted") {
        if (permission === "denied") {
          setStatus("notify.status.blocked", root.dataset.statusBlocked, false);
          if (blockedHelp) blockedHelp.open = true;
          activateBtn.hidden = true;
        }
        return;
      }
      const registration = await navigator.serviceWorker.register(swUrl, { scope: swScope });
      const active = await waitForActive(registration);
      let subscription = await active.pushManager.getSubscription();
      if (subscription && !sameKeyBytes(subscription.options?.applicationServerKey, serverKey)) {
        await subscription.unsubscribe();
        subscription = null;
      }
      if (!subscription) {
        subscription = await active.pushManager.subscribe({
          userVisibleOnly: true,
          applicationServerKey: serverKey,
        });
      }
      const saved = await registerSubscription(subscription);
      saveId(saved.id);
      await retireLegacy();
      window.location.assign(saved.replaced_oldest ? "/dashboard/notifications?replaced=1" : "/dashboard/notifications");
    } catch {
      showError(textFor("notify.error.generic", root.dataset.errorGeneric));
    } finally {
      activateBtn.disabled = false;
    }
  });

  syncCurrentState();
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", initNotifyPage);
} else {
  initNotifyPage();
}
