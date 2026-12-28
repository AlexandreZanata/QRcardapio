// Capture-phase offline navigation/submit guards and beforeunload protection for QR POS counter.
import { loadQueue } from "./pos-queue.js";

function isLoginHref(href) {
  if (href === "/login" || href.startsWith("/login?")) return true;
  if (typeof window.location?.origin !== "string") return false;
  try {
    return new URL(href, window.location.href).pathname === "/login";
  } catch {
    return false;
  }
}

function isSameOriginHref(href) {
  if (!href || href.startsWith("#")) return false;
  if (href.startsWith("/") && !href.startsWith("//")) return true;
  if (typeof window.location?.origin !== "string") return false;
  try {
    return new URL(href, window.location.href).origin === window.location.origin;
  } catch {
    return false;
  }
}

/** Registers offline guards: blocks language switch, same-origin links (except /login), and non-sale forms. */
export function attachOfflineGuards({ form, state, storage, estId, ui }) {
  const block = () => {
    ui.setQueueError("pos.offline.blocked_actions");
    ui.showSaleError("pos.offline.blocked_actions");
  };

  document.addEventListener(
    "click",
    (event) => {
      if (state.isOnline) return;
      if (event.target?.closest?.("[data-lang-btn]")) {
        event.preventDefault();
        event.stopPropagation();
        block();
        return;
      }
      const anchor = event.target?.closest?.("a[href]");
      if (!anchor) return;
      const href = anchor.getAttribute?.("href") || "";
      if (!href || isLoginHref(href)) return;
      if (isSameOriginHref(href)) {
        event.preventDefault();
        event.stopPropagation();
        block();
      }
    },
    true,
  );

  document.addEventListener(
    "submit",
    (event) => {
      if (state.isOnline) return;
      const target = event.target;
      if (!target || target === form) return;
      if (target.matches?.("[data-pos-sale-form], [data-pos-discard-form], [data-pos-switch-form]")) {
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      block();
    },
    true,
  );

  window.addEventListener("beforeunload", (event) => {
    // Only warn while offline, and never on script-initiated navigations (receipt, reload, PIN switch).
    if (state.isOnline || state.navigatingInternally) return;
    const { entries } = loadQueue(storage, estId);
    if (entries.length > 0) {
      event.preventDefault();
      event.returnValue = "";
    }
  });
}
