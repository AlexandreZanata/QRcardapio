const DEFAULT_PATH = "/dashboard/delivery/orders";
const ALLOWED_PATHS = new Set([DEFAULT_PATH, "/dashboard/integrations/orders"]);

function safePath(value) {
  return typeof value === "string" && ALLOWED_PATHS.has(value) ? value : DEFAULT_PATH;
}

self.addEventListener("push", (event) => {
  try {
    const { title, body, tag, path } = event.data.json();
    if (typeof title !== "string" || typeof body !== "string") return;
    event.waitUntil(self.registration.showNotification(title, {
      body,
      tag,
      icon: "/static/icons/favicon.svg",
      data: { path: safePath(path) },
    }));
  } catch {
    // Ignore malformed payloads.
  }
});

self.addEventListener("notificationclick", (event) => {
  event.notification.close();
  event.waitUntil((async () => {
    const destination = new URL(safePath(event.notification.data?.path), self.location.origin).href;
    const tabs = await self.clients.matchAll({ type: "window", includeUncontrolled: true });
    const openCenter = tabs.find((tab) => tab.url.startsWith(destination));
    if (openCenter) await openCenter.focus();
    else await self.clients.openWindow(destination);
  })());
});
