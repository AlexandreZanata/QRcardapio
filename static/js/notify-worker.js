// Shared Web Push service worker for team and courier surfaces.
// The server prepends `const PATHS = [...]; const HOME = "...";` before this file.
// No fetch handler and no cache: this worker only displays notifications and opens fixed paths.

function safePath(value) {
  return typeof value === "string" && Array.isArray(PATHS) && PATHS.includes(value) ? value : HOME;
}

function sameDestination(tabUrl, destination) {
  try {
    const a = new URL(tabUrl);
    const b = new URL(destination);
    return a.origin === b.origin && a.pathname === b.pathname;
  } catch {
    return false;
  }
}

self.addEventListener("push", (event) => {
  try {
    const payload = event.data?.json();
    if (!payload || typeof payload.title !== "string" || typeof payload.body !== "string") return;
    const tag = typeof payload.tag === "string" && payload.tag.length > 0 ? payload.tag : undefined;
    event.waitUntil(self.registration.showNotification(payload.title, {
      body: payload.body,
      tag,
      renotify: Boolean(tag),
      icon: "/static/icons/icon-192.png",
      data: { path: safePath(payload.path) },
    }));
  } catch {
    // Ignore malformed payloads.
  }
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil((async () => {
    const path = safePath(event.notification.data?.path);
    const destination = new URL(path, self.location.origin).href;
    const tabs = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    const existing = tabs.find((tab) => sameDestination(tab.url, destination));
    if (existing) await existing.focus();
    else await self.clients.openWindow(destination);
  })());
});
