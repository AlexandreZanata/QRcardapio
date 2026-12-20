// Isolated Courier PWA helper: registers establishment-scoped service worker and sets idempotency keys.
const appRoot = document.querySelector("[data-courier-app]");
if (appRoot) {
  if ("serviceWorker" in navigator) {
    navigator.serviceWorker.register("/courier/sw.js", { scope: "/courier" }).catch(() => {
      // Offline shell caching is progressive enhancement only.
    });
  }

  document.querySelectorAll("form[data-courier-transition-form]").forEach((form) => {
    const keyInput = form.querySelector('input[name="idempotency_key"]');
    if (keyInput && !keyInput.value) {
      keyInput.value = crypto.randomUUID
        ? crypto.randomUUID()
        : `${Date.now()}-${Math.random().toString(36).slice(2)}`;
    }
  });
}
