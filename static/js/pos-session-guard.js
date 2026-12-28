// Warns before counting/closing a drawer with waiting offline sales and blocks online-only actions offline.
import { entriesForSession, loadQueue } from "./pos-queue.js";

function replaceCount(text, count) {
  return String(text || "").replace(/\{count\}/g, String(count));
}

export function initSessionGuard(options = {}) {
  const banner = document.querySelector("[data-pos-session-warning]");
  const blockedNotice = document.querySelector("[data-pos-blocked-notice]");
  const storage = options.storage !== undefined ? options.storage : safeLocalStorage();
  const confirmFn = options.confirm || ((msg) => window.confirm(msg));
  let isOnline = options.initialOnline !== undefined ? options.initialOnline : navigator.onLine !== false;

  const t = options.t || ((key, fallback) => window.QRI18n?.t?.(key) || fallback || "");

  const applyOnlineState = (online) => {
    isOnline = online;
    for (const el of document.querySelectorAll("[data-pos-online-only]")) {
      el.disabled = !online;
    }
    if (blockedNotice) blockedNotice.hidden = online;
    window.dispatchEvent(new CustomEvent("pos:network-state", { detail: { online } }));
  };

  let refresh = () => {};
  if (banner) {
    const estId = banner.dataset?.posEst || "";
    const sessionId = banner.dataset?.posSessionId || "";
    const textEl = banner.querySelector("[data-pos-session-warning-text]");
    if (estId && sessionId) {
      let waitingCount = 0;
      refresh = () => {
        const { entries } = loadQueue(storage, estId);
        waitingCount = entriesForSession(entries, sessionId).length;
        if (waitingCount === 0) {
          banner.hidden = true;
          return;
        }
        const one = waitingCount === 1;
        const key = one ? "pos.offline.drawer_warning_one" : "pos.offline.drawer_warning_many";
        const fallback = one ? banner.dataset?.msgOne : banner.dataset?.msgMany;
        if (textEl) {
          textEl.dataset.i18n = key;
          textEl.dataset.i18nArgs = JSON.stringify({ count: waitingCount });
          textEl.textContent = replaceCount(t(key, fallback), waitingCount);
        }
        banner.hidden = false;
      };

      for (const form of document.querySelectorAll("[data-pos-session-close-form]")) {
        form.addEventListener("submit", (event) => {
          if (!isOnline) {
            event.preventDefault();
            if (blockedNotice) blockedNotice.hidden = false;
            return;
          }
          refresh();
          if (waitingCount === 0) return;
          const one = waitingCount === 1;
          const key = one ? "pos.offline.drawer_close_confirm_one" : "pos.offline.drawer_close_confirm_many";
          const fallback = one ? banner.dataset?.confirmOne : banner.dataset?.confirmMany;
          const msg = replaceCount(t(key, fallback), waitingCount);
          if (!confirmFn(msg)) event.preventDefault();
        });
      }
      window.addEventListener("qr:langchange", refresh);
      window.addEventListener("storage", (event) => {
        if (!event?.key || event.key.startsWith("qrc:pos:")) refresh();
      });
    }
  }

  window.addEventListener("offline", () => applyOnlineState(false));
  window.addEventListener("online", () => applyOnlineState(true));
  applyOnlineState(isOnline);
  refresh();

  return { refresh, applyOnlineState };
}

function safeLocalStorage() {
  try {
    return window.localStorage;
  } catch {
    return null;
  }
}

if (typeof document !== "undefined" && (document.querySelector("[data-pos-session-warning]") || document.querySelector("[data-pos-online-only]"))) {
  if (document.readyState === "complete") initSessionGuard();
  else document.addEventListener("DOMContentLoaded", () => initSessionGuard());
}
