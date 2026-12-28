self.addEventListener("install", event => {
  event.waitUntil((async () => {
    const index = await fetch(SCOPE, { cache: "reload" });
    if (!index.ok || index.redirected) throw new Error("Storefront index unavailable");
    const digest = await crypto.subtle.digest("SHA-256", await index.clone().arrayBuffer());
    const hash = Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, "0")).join("");
    if (hash !== INDEX_SHA256) throw new Error("Storefront index changed during installation");

    const cache = await caches.open(CACHE_NAME);
    await cache.addAll(SHELL.map(url => new Request(url, { cache: "reload" })));
    await cache.put(SCOPE, index);
    await self.skipWaiting();
  })());
});

self.addEventListener("activate", event => {
  event.waitUntil((async () => {
    const stale = (await caches.keys()).filter(key => key.startsWith(CACHE_PREFIX) && key !== CACHE_NAME);
    await Promise.all(stale.map(key => caches.delete(key)));
    await self.clients.claim();
  })());
});

async function page(request) {
  let response;
  try {
    response = await fetch(request, { cache: "no-cache" });
  } catch {
    const cache = await caches.open(CACHE_NAME);
    return await cache.match(SCOPE) || Response.error();
  }
  if (response.status === 404 || response.status === 410) {
    await Promise.allSettled([caches.delete(CACHE_NAME), self.registration.unregister()]);
  }
  return response;
}

async function asset(request) {
  const cache = await caches.open(CACHE_NAME);
  const cached = await cache.match(request);
  if (cached) return cached;
  const response = await fetch(request);
  if (response.ok && !response.redirected) {
    try {
      await cache.put(request, response.clone());
    } catch {
      // A full cache must not block the online response.
    }
  }
  return response;
}

self.addEventListener("fetch", event => {
  const request = event.request;
  if (request.method !== "GET") return;
  const url = new URL(request.url);
  if (url.origin !== self.location.origin) return;

  if (request.mode === "navigate" && (url.pathname === SCOPE || url.pathname === SCOPE + "index.html")) {
    event.respondWith(page(request));
  } else if (SHELL.includes(url.pathname + url.search) ||
      (url.pathname.startsWith(SCOPE + "media/") && request.destination === "image")) {
    event.respondWith(asset(request));
  }
});

self.addEventListener("push", event => {
  try {
    const payload = event.data?.json();
    if (!payload || typeof payload.title !== "string" || typeof payload.body !== "string") return;
    const tag = typeof payload.tag === "string" && payload.tag.length > 0 ? payload.tag : undefined;
    const order = typeof payload.order === "string" && /^[0-9a-f]{32}$/i.test(payload.order)
      ? payload.order.toLowerCase()
      : "";
    event.waitUntil(self.registration.showNotification(payload.title, {
      body: payload.body,
      tag,
      renotify: Boolean(tag),
      icon: SCOPE + "icon-192.png",
      data: { order },
    }));
  } catch {
    // Ignore malformed payloads.
  }
});

self.addEventListener("notificationclick", event => {
  event.notification.close();
  event.waitUntil((async () => {
    const raw = event.notification.data?.order;
    const order = typeof raw === "string" && /^[0-9a-f]{32}$/i.test(raw) ? raw.toLowerCase() : "";
    const path = order ? SCOPE + "?order=" + order : SCOPE;
    const destination = new URL(path, self.location.origin).href;
    const tabs = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    const existing = tabs.find(tab => tab.url === destination);
    if (existing) await existing.focus();
    else await self.clients.openWindow(destination);
  })());
});
