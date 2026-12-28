// Warns before counting or closing a drawer when this browser still holds offline sales for it.
import { entriesForSession, loadQueue } from "./pos-queue.js";

(() => {
  const banner = document.querySelector("[data-pos-session-warning]");
  if (!banner) return;
  const estId = banner.dataset.posEst || "";
  const sessionId = banner.dataset.posSessionId || "";
  const textEl = banner.querySelector("[data-pos-session-warning-text]");
  if (!estId || !sessionId) return;

  const t = (key, args) => {
    const raw = window.QRI18n?.t?.(key) || "";
    if (!args) return raw;
    return raw.replace(/\{([a-zA-Z0-9_]+)\}/g, (_, k) =>
      Object.prototype.hasOwnProperty.call(args, k) ? String(args[k]) : `{${k}}`,
    );
  };

  let waitingCount = 0;
  const refresh = () => {
    const { entries } = loadQueue(window.localStorage, estId);
    waitingCount = entriesForSession(entries, sessionId).length;
    if (waitingCount === 0) {
      banner.hidden = true;
      return;
    }
    const key = waitingCount === 1
      ? "pos.offline.drawer_warning_one"
      : "pos.offline.drawer_warning_many";
    if (textEl) {
      textEl.dataset.i18n = key;
      textEl.dataset.i18nArgs = JSON.stringify({ count: waitingCount });
      textEl.textContent = t(key, { count: waitingCount }) ||
        `${waitingCount} venda(s) deste caixa aguardam envio neste navegador.`;
    }
    banner.hidden = false;
  };

  for (const form of document.querySelectorAll("[data-pos-session-close-form]")) {
    form.addEventListener("submit", (event) => {
      refresh();
      if (waitingCount === 0) return;
      const msg = t("pos.offline.drawer_close_confirm", { count: waitingCount }) ||
        "Existem vendas deste caixa aguardando envio neste navegador. Continuar?";
      if (!window.confirm(msg)) event.preventDefault();
    });
  }

  window.addEventListener("qr:langchange", refresh);
  document.addEventListener("DOMContentLoaded", refresh);
  refresh();
})();
