// Lazy-loaded customer notification controller for one tracked storefront order.
// Never requests notification permission on load; never calls subscription.unsubscribe()
// when turning off a single order because one storefront worker shares one endpoint across orders.

function decodeBase64Url(raw) {
  const padded = raw.replaceAll("-", "+").replaceAll("_", "/").padEnd(Math.ceil(raw.length / 4) * 4, "=");
  return Uint8Array.from(atob(padded), ch => ch.charCodeAt(0));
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

function waitInstalled(registration) {
  const candidate = registration.installing;
  if (!candidate) {
    return registration.active ? Promise.resolve(registration) : Promise.reject(new Error("no active worker"));
  }
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("worker timeout")), 6000);
    candidate.addEventListener("statechange", () => {
      if (candidate.state === "redundant") {
        clearTimeout(timer);
        reject(new Error("worker redundant"));
      } else if (registration.active && !registration.installing) {
        clearTimeout(timer);
        resolve(registration);
      }
    });
  });
}

function readMap(storageKey) {
  try {
    const parsed = JSON.parse(localStorage.getItem(storageKey) || "{}");
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : {};
  } catch {
    return {};
  }
}

function writeMap(storageKey, value) {
  try {
    localStorage.setItem(storageKey, JSON.stringify(value));
  } catch {
    // Ignore storage failures.
  }
}

export function createOrderNotifier({ box, btn, status, safeT, locale, request }) {
  const storageKey = "qrc:notify-orders:" + location.pathname.replace(/index\.html$/, "");
  let currentOrder;
  let notifyKey = "";
  let busy = false;
  let statusKey = "";

  const supported = () =>
    typeof navigator !== "undefined" &&
    typeof window !== "undefined" &&
    "serviceWorker" in navigator &&
    "PushManager" in window &&
    "Notification" in window;

  const labels = () => ({
    enable: safeT("storefront.notify_enable"),
    disable: safeT("storefront.notify_disable"),
    active: safeT("storefront.notify_active"),
    blocked: safeT("storefront.notify_blocked"),
    error: safeT("storefront.notify_error"),
  });

  function render() {
    if (!box || !btn || !status) return;
    const l = labels();
    const hasKeys = Boolean(l.enable && l.disable);
    if (!currentOrder?.cancel_token || !notifyKey || !supported() || !hasKeys) {
      box.hidden = true;
      btn.hidden = true;
      status.hidden = true;
      return;
    }
    const enabledMap = readMap(storageKey);
    const isEnabled = Boolean(enabledMap[currentOrder.order_id]);
    box.hidden = false;
    btn.hidden = Notification.permission === "denied" && !isEnabled;
    btn.disabled = busy;
    btn.textContent = isEnabled ? l.disable : l.enable;
    btn.setAttribute("aria-pressed", String(isEnabled));
    const shownKey = statusKey || (Notification.permission === "denied" ? "blocked" : isEnabled ? "active" : "");
    const shownText = shownKey ? l[shownKey] || "" : "";
    status.hidden = !shownText;
    status.textContent = shownText;
  }

  async function toggle() {
    if (busy || !currentOrder?.cancel_token || !notifyKey || !supported()) return;
    const order = currentOrder;
    const enabledMap = readMap(storageKey);
    const turningOff = Boolean(enabledMap[order.order_id]);
    busy = true;
    statusKey = "";
    render();
    try {
      if (turningOff) {
        const endpoint = typeof enabledMap[order.order_id] === "string" ? enabledMap[order.order_id] : "";
        const reg = await navigator.serviceWorker.getRegistration("./").catch(() => null);
        const sub = await reg?.pushManager.getSubscription().catch(() => null);
        const targetEndpoint = endpoint || sub?.endpoint || "";
        if (targetEndpoint) {
          const { response } = await request("/orders/" + encodeURIComponent(order.order_id) + "/notifications", {
            cancel_token: order.cancel_token,
            enabled: false,
            endpoint: targetEndpoint,
          });
          if (!response.ok) {
            // The server still sends them, so the button keeps offering to stop.
            statusKey = "error";
            return;
          }
        }
        delete enabledMap[order.order_id];
        writeMap(storageKey, enabledMap);
        return;
      }

      // Ask permission directly on the tap gesture for Safari.
      const permission = await Notification.requestPermission();
      if (permission !== "granted") {
        statusKey = permission === "denied" ? "blocked" : "";
        return;
      }
      const reg = await navigator.serviceWorker.register("./sw.js");
      await reg.update?.().catch(() => {});
      const active = await waitInstalled(reg);
      const serverKey = decodeBase64Url(notifyKey);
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
      const json = sub.toJSON();
      const { response } = await request("/orders/" + encodeURIComponent(order.order_id) + "/notifications", {
        cancel_token: order.cancel_token,
        enabled: true,
        endpoint: json.endpoint,
        p256dh: json.keys?.p256dh || "",
        auth: json.keys?.auth || "",
        locale: typeof locale === "function" ? locale() : "pt-BR",
      });
      if (!response.ok) {
        statusKey = "error";
        return;
      }
      enabledMap[order.order_id] = json.endpoint;
      writeMap(storageKey, enabledMap);
      statusKey = "active";
    } catch {
      statusKey = "error";
    } finally {
      busy = false;
      if (currentOrder === order) render();
    }
  }

  btn?.addEventListener("click", toggle);

  return {
    update(order, key) {
      if (currentOrder?.order_id !== order?.order_id) statusKey = "";
      currentOrder = order;
      notifyKey = typeof key === "string" ? key : "";
      render();
    },
    close() {
      currentOrder = undefined;
      notifyKey = "";
      statusKey = "";
      if (box) box.hidden = true;
    },
    render,
  };
}
