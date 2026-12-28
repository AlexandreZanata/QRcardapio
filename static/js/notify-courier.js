// Courier Web Push opt-in script for /courier.
// Standalone page: reads translated strings from #qr-fleet-notify-i18n (no i18n.js).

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
  const blockedDetails = root.querySelector("[data-courier-notify-blocked]");
  const iphoneDetails = root.querySelector("[data-courier-notify-iphone]");

  const csrf = root.dataset.csrf || "";
  const scope = root.dataset.scope || "";
  const publicKeyRaw = root.dataset.publicKey || "";
  const localKey = `qrc-courier-notify-${scope}`;
  const swUrl = "/courier/notifications/sw.js";
  const swScope = "/courier/notifications/";

  const setStatus = (key) => {
    if (statusEl) statusEl.textContent = t(key);
  };
  const setError = (show) => {
    if (!errorEl) return;
    errorEl.hidden = !show;
    errorEl.textContent = show ? t("error") : "";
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
      // Ignore storage errors.
    }
  };
  const clearId = () => {
    try {
      localStorage.removeItem(localKey);
    } catch {
      // Ignore storage errors.
    }
  };

  const supported = "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;
  if (!supported) {
    setStatus("unsupported");
    if (iphoneDetails) iphoneDetails.open = true;
    return;
  }

  const serverKey = decodeBase64Url(publicKeyRaw);

  const postRegister = async (subscription) => {
    const json = subscription.toJSON();
    const response = await fetch("/courier/notifications", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ _csrf: csrf, endpoint: json.endpoint, ...json.keys }),
      credentials: "same-origin",
    });
    if (!response.ok || response.redirected) throw new Error("register failed");
    return response.json();
  };

  const postRevoke = async (id) => {
    const response = await fetch(`/courier/notifications/${encodeURIComponent(id)}/revoke`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ _csrf: csrf }),
      credentials: "same-origin",
    });
    if (!response.ok && response.status !== 404) throw new Error("revoke failed");
  };

  const sync = async () => {
    if (Notification.permission === "denied") {
      setStatus("blocked");
      if (blockedDetails) blockedDetails.open = true;
      if (toggleBtn) toggleBtn.hidden = true;
      return;
    }
    if (toggleBtn) toggleBtn.hidden = false;
    const id = storedId();
    if (Notification.permission !== "granted" || !id) {
      setStatus("inactive");
      if (toggleBtn) toggleBtn.textContent = t("activate");
      return;
    }
    try {
      const reg = await navigator.serviceWorker.getRegistration(swScope);
      const sub = await reg?.pushManager.getSubscription();
      if (!sub || !sameKeyBytes(sub.options?.applicationServerKey, serverKey)) {
        setStatus("inactive");
        if (toggleBtn) toggleBtn.textContent = t("activate");
        return;
      }
      setStatus("active");
      if (toggleBtn) toggleBtn.textContent = t("disable");
      const saved = await postRegister(sub);
      if (saved?.id) saveId(saved.id);
    } catch {
      setStatus("active");
      if (toggleBtn) toggleBtn.textContent = t("disable");
    }
  };

  toggleBtn?.addEventListener("click", async () => {
    setError(false);
    if (replacedEl) replacedEl.hidden = true;
    toggleBtn.disabled = true;
    try {
      const existingId = storedId();
      if (existingId) {
        await postRevoke(existingId);
        clearId();
        setStatus("inactive");
        toggleBtn.textContent = t("activate");
        return;
      }
      const permission = await Notification.requestPermission();
      if (permission !== "granted") {
        if (permission === "denied") {
          setStatus("blocked");
          if (blockedDetails) blockedDetails.open = true;
          toggleBtn.hidden = true;
        }
        return;
      }
      const reg = await navigator.serviceWorker.register(swUrl, { scope: swScope });
      const active = await waitForActive(reg);
      let sub = await active.pushManager.getSubscription();
      if (sub && !sameKeyBytes(sub.options?.applicationServerKey, serverKey)) {
        await sub.unsubscribe();
        sub = null;
      }
      if (!sub) {
        sub = await active.pushManager.subscribe({
          userVisibleOnly: true,
          applicationServerKey: serverKey,
        });
      }
      const saved = await postRegister(sub);
      saveId(saved.id);
      setStatus("active");
      toggleBtn.textContent = t("disable");
      if (replacedEl) replacedEl.hidden = !saved.replaced_oldest;
    } catch {
      setError(true);
    } finally {
      toggleBtn.disabled = false;
    }
  });

  sync();
}

if (document.readyState === "loading") {
  document.addEventListener("DOMContentLoaded", initCourierNotify);
} else {
  initCourierNotify();
}
