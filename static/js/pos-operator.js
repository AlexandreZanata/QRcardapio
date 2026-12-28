// Quick operator switch dialog with touch/keyboard PIN keypad and online idle lock timer.

export function updatePosTokens(newToken) {
  if (!newToken) return;
  for (const input of document.querySelectorAll("form input[name='_csrf']")) {
    const form = input.closest?.("form");
    if (!form || form.classList?.contains("sidebar-logout")) continue;
    const action = form.getAttribute?.("action") || "";
    if (action.startsWith("/dashboard/pos")) input.value = newToken;
  }
}

function hasCartItems() {
  const form = document.querySelector("[data-pos-sale-form]");
  if (!form) return false;
  for (const sel of form.querySelectorAll("[data-pos-product]")) {
    if (sel.value) return true;
  }
  return false;
}

export function initOperator(options = {}) {
  const dialog = document.getElementById("pos-operator-dialog");
  const form = dialog?.querySelector("[data-pos-switch-form]");
  if (!dialog || !form) return null;

  const pinInput = dialog.querySelector("[data-pos-pin-input]");
  const opSelect = dialog.querySelector("#pos-switch-operator");
  const errBox = dialog.querySelector("[data-pos-pin-error]");
  const bar = document.querySelector("[data-pos-operator-bar]");
  const metaEl = document.getElementById("pos-terminal-data");
  const meta = options.meta || (metaEl ? JSON.parse(metaEl.textContent || "{}") : {});

  let currentOperatorId = meta.operator_id || bar?.dataset?.posOperatorId || "";
  let byPin = meta.by_pin !== undefined ? Boolean(meta.by_pin) : bar?.dataset?.posByPin === "1";
  let idleMinutes = Number(meta.idle_minutes || bar?.dataset?.posIdleMinutes || 10) || 10;
  let isOnline = options.isOnline || (() => navigator.onLine !== false);
  let locked = Boolean(meta.locked);
  let idleTimer = null;

  const fetchFn = options.fetch || ((...args) => fetch(...args));
  const t = options.t || ((key) => window.QRI18n?.t?.(key) || "");
  const confirmFn = options.confirm || ((msg) => window.confirm(msg));
  const reloadFn = options.reload || (() => window.location.reload());

  const showError = (msgOrKey, isKey = false) => {
    if (!errBox) return;
    if (isKey) errBox.dataset.i18n = msgOrKey;
    else delete errBox.dataset.i18n;
    errBox.textContent = isKey ? t(msgOrKey) || msgOrKey : msgOrKey;
    errBox.hidden = !errBox.textContent;
  };

  const openDialog = (messageKey = null) => {
    if (messageKey) showError(messageKey, true);
    else showError("");
    if (pinInput) pinInput.value = "";
    if (typeof dialog.showModal === "function" && !dialog.open) dialog.showModal();
    else dialog.setAttribute("open", "");
    pinInput?.focus?.();
  };

  const closeDialog = () => {
    if (locked) return;
    if (typeof dialog.close === "function" && dialog.open) dialog.close();
    else dialog.removeAttribute?.("open");
  };

  const resetIdleTimer = () => {
    if (idleTimer) clearTimeout(idleTimer);
    if (!byPin || idleMinutes <= 0) return;
    idleTimer = setTimeout(() => {
      // Never lock locally while offline: PIN verification requires the server.
      if (!isOnline()) return;
      openDialog("pos.error.pin_required");
    }, idleMinutes * 60 * 1000);
  };

  for (const btn of document.querySelectorAll("[data-pos-switch-open]")) {
    btn.addEventListener("click", () => {
      if (!isOnline()) {
        openDialog("pos.offline.switch_blocked");
        return;
      }
      openDialog();
    });
  }
  for (const btn of document.querySelectorAll("[data-pos-switch-close]")) {
    btn.addEventListener("click", closeDialog);
  }

  for (const btn of dialog.querySelectorAll("[data-pos-digit]")) {
    btn.addEventListener("click", () => {
      if (!pinInput || pinInput.value.length >= 6) return;
      pinInput.value += btn.dataset.posDigit || "";
      pinInput.focus?.();
    });
  }
  dialog.querySelector("[data-pos-key-clear]")?.addEventListener("click", () => {
    if (pinInput) pinInput.value = "";
    pinInput?.focus?.();
  });
  dialog.querySelector("[data-pos-key-back]")?.addEventListener("click", () => {
    if (pinInput) pinInput.value = pinInput.value.slice(0, -1);
    pinInput?.focus?.();
  });

  dialog.addEventListener("keydown", (event) => {
    if (event.key === "Escape" && locked) event.preventDefault();
  });

  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (!isOnline()) {
      showError("pos.offline.switch_blocked", true);
      if (pinInput) pinInput.value = "";
      return;
    }
    const csrf = form.querySelector("input[name='_csrf']")?.value || "";
    const operatorId = opSelect?.value || "";
    const pin = pinInput?.value || "";
    if (pinInput) pinInput.value = "";
    if (!operatorId || !pin) {
      showError("pos.error.pin_wrong", true);
      return;
    }

    const body = new URLSearchParams();
    body.set("_csrf", csrf);
    body.set("operator_id", operatorId);
    body.set("pin", pin);

    let res;
    try {
      res = await fetchFn("/dashboard/pos/operator/switch", {
        method: "POST",
        headers: {
          Accept: "application/json",
          "Content-Type": "application/x-www-form-urlencoded",
        },
        body: body.toString(),
        redirect: "manual",
      });
    } catch {
      showError("pos.offline.switch_blocked", true);
      return;
    }

    if (res.type === "opaqueredirect" || res.status === 0) {
      showError("pos.offline.session_ended", true);
      return;
    }
    let data = null;
    try {
      data = await res.json();
    } catch {
      showError("pos.error.pin_wrong", true);
      return;
    }
    if (!res.ok) {
      showError(data?.message || t(data?.key || "pos.error.pin_wrong") || "Erro");
      return;
    }

    if (data.operator_id === currentOperatorId && !locked) {
      updatePosTokens(data.token);
      showError("");
      byPin = true;
      closeDialog();
      resetIdleTimer();
      window.dispatchEvent(new CustomEvent("pos:operator-unlocked", { detail: data }));
      return;
    }

    if (hasCartItems() && !locked) {
      const msg = t("pos.pin.switch_cart_confirm") ||
        "Trocar de operador vai recarregar a tela e limpar o carrinho atual. Continuar?";
      if (!confirmFn(msg)) return;
    }
    reloadFn();
  });

  window.addEventListener("pos:open-pin", (event) => {
    const key = event?.detail?.key || "pos.error.pin_required";
    if (event?.detail?.token) updatePosTokens(event.detail.token);
    openDialog(key);
  });
  window.addEventListener("pos:network-state", (event) => {
    const online = Boolean(event?.detail?.online);
    isOnline = () => online;
    if (online) resetIdleTimer();
  });

  for (const ev of ["pointerdown", "keydown", "input"]) {
    document.addEventListener(ev, resetIdleTimer, { passive: true });
  }
  resetIdleTimer();

  if (locked) openDialog("pos.pin.locked_body");

  return { openDialog, closeDialog, resetIdleTimer };
}

if (typeof document !== "undefined" && document.getElementById("pos-operator-dialog")) {
  initOperator();
}
