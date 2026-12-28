// Browser side of phone notifications, shared by the team page and the courier page.
// Importing this module starts nothing.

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

export function pushSupported() {
  return "serviceWorker" in navigator && "PushManager" in window && "Notification" in window;
}

// Sends a JSON POST. An expired session answers with a redirect that ends in 200, so callers
// check `redirected` too.
export function postJson(url, body) {
  return fetch(url, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
    credentials: "same-origin",
  });
}

// `true` when the server no longer has what was revoked.
export function wasRevoked(response) {
  return !response.redirected && (response.ok || response.status === 404);
}

// Device id that the server gave to this browser and the push address it confirmed, kept per unit
// and account under `<prefix><unit>-<account>` and `<prefix>address-<unit>-<account>`.
export function deviceMemory(prefix, unit, account) {
  const key = `${prefix}${unit}-${account}`;
  const addressKey = `${prefix}address-${unit}-${account}`;
  let current = null;
  let address = null;
  try {
    current = localStorage.getItem(key);
    address = localStorage.getItem(addressKey);
  } catch {
    // Storage is blocked: the id lives only while the page is open.
  }
  return {
    id: () => current,
    // `true` when the id is one of `ids`, separated by spaces: the server still has this browser.
    isIn: (ids) => Boolean(current) && ids.split(" ").includes(current),
    address: () => address,
    save(id, endpoint) {
      current = id;
      address = endpoint;
      try {
        localStorage.setItem(key, id);
        localStorage.setItem(addressKey, endpoint);
      } catch {
        // Storage is blocked.
      }
    },
    clear() {
      current = null;
      address = null;
      try {
        localStorage.removeItem(key);
        localStorage.removeItem(addressKey);
      } catch {
        // Storage is blocked.
      }
    },
    // The server hands this browser over to the person who registers it, in every unit.
    forgetOtherAccounts() {
      try {
        Array.from({ length: localStorage.length }, (_, index) => localStorage.key(index))
          .filter((name) => name.startsWith(prefix) && !name.endsWith(`-${account}`))
          .forEach((name) => localStorage.removeItem(name));
      } catch {
        // Storage is blocked.
      }
    },
  };
}

export function pushDevice({ publicKey, workerUrl, workerScope, registerUrl, csrf, memory }) {
  const serverKey = decodeBase64Url(publicKey);

  // `device_id` lets the server keep the row and the choices when the browser changed the address.
  const register = (subscription) => {
    const { endpoint, keys } = subscription.toJSON();
    return postJson(registerUrl, { _csrf: csrf, device_id: memory.id(), endpoint, ...keys });
  };

  const remember = async (response, subscription) => {
    if (!response.ok || response.redirected) throw new Error("register failed");
    const saved = await response.json();
    memory.save(saved.id, subscription.endpoint);
    memory.forgetOtherAccounts();
    return saved;
  };

  const subscribe = (worker) =>
    worker.pushManager.subscribe({ userVisibleOnly: true, applicationServerKey: serverKey });

  // Call it after the permission was granted.
  const activate = async () => {
    const worker = await waitForActive(await navigator.serviceWorker.register(workerUrl, { scope: workerScope }));
    let subscription = await worker.pushManager.getSubscription();
    if (subscription && !sameKeyBytes(subscription.options?.applicationServerKey, serverKey)) {
      await subscription.unsubscribe();
      subscription = null;
    }
    subscription ??= await subscribe(worker);
    let response = await register(subscription);
    if (response.status === 409) {
      // The server has this address for somebody else: ask the browser for a new one, once.
      await subscription.unsubscribe();
      subscription = await subscribe(worker);
      response = await register(subscription);
    }
    return remember(response, subscription);
  };

  return {
    activate,

    // Subscription of this browser made with the current server key, or null.
    async current() {
      const registration = await navigator.serviceWorker.getRegistration(workerScope);
      const subscription = await registration?.pushManager.getSubscription();
      return subscription && sameKeyBytes(subscription.options?.applicationServerKey, serverKey) ? subscription : null;
    },

    // Tells the server the current address of a subscription that is already on.
    async refresh(subscription) {
      return remember(await register(subscription), subscription);
    },

    // The server erased the address: after a new password, or because the push service said that it
    // is gone. The browser may still show a gone one, so this asks for another. All units share the
    // subscription of the browser: when another unit already renewed it, this one takes the same.
    async renew(subscription) {
      if (subscription.endpoint !== memory.address()) return this.refresh(subscription);
      await subscription.unsubscribe();
      return activate();
    },
  };
}
