// Side-effect-free token update helpers shared between pos-operator.js and pos-offline*.js.

/** Updates the bound `_csrf` input of every QR POS form, leaving logout and non-POS forms untouched. */
export function updatePosTokens(newToken) {
  if (!newToken) return;
  for (const input of document.querySelectorAll("form input[name='_csrf']")) {
    const form = input.closest?.("form");
    if (!form || form.classList?.contains("sidebar-logout")) continue;
    const action = form.getAttribute?.("action") || "";
    if (action.startsWith("/dashboard/pos")) input.value = newToken;
  }
}

/** Updates only the PIN switch dialog form token, leaving all other POS forms bound to the rendered operator. */
export function updateSwitchFormToken(newToken) {
  if (!newToken) return;
  const input = document.querySelector("[data-pos-switch-form] input[name='_csrf']");
  if (input) input.value = newToken;
}
