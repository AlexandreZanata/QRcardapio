// Pure HTTP answer classification and fetch timeout helpers for QR POS offline flows.

export const REQUEST_TIMEOUT_MS = 12000;

export function makeAbortFetch(fetchFn, url, init, timeoutMs = REQUEST_TIMEOUT_MS) {
  if (typeof AbortController === "undefined") return fetchFn(url, init);
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), timeoutMs);
  return fetchFn(url, { ...init, signal: ctrl.signal }).finally(() => clearTimeout(timer));
}

export function replaceArgs(text, args) {
  if (!args) return text;
  return text.replace(/\{([a-zA-Z0-9_]+)\}/g, (_, k) =>
    Object.prototype.hasOwnProperty.call(args, k) ? String(args[k]) : `{${k}}`,
  );
}

/**
 * Maps a PIN-related server key to the right message for the switch dialog (never tells user to reload).
 * Only a page rendered during a PIN switch keeps its cart after the PIN; the others reload.
 */
export function pinDialogKey(key, byPin) {
  if (key === "pos.error.operator_changed") {
    return byPin ? "pos.pin.dialog_operator_changed" : "pos.pin.dialog_operator_changed_reload";
  }
  return key || "pos.error.pin_required";
}

/**
 * Classifies `GET /dashboard/pos/sales/context` strictly against the operator the page was rendered for.
 * Never treats 429 or JSON 403 as lack of internet.
 */
export function classifyContextResponse(res, data, { estId, pageOperatorId, pageLocked = false }) {
  if (!res) return { kind: "network" };
  if (res.type === "opaqueredirect" || res.status === 0) return { kind: "session_ended" };
  if (res.status === 429) return { kind: "rate_limited" };
  if (res.status >= 500) return { kind: "retry" };
  if (res.status === 403) {
    if (data && typeof data === "object") {
      return { kind: "stop_forbidden", key: data.key || "", message: data.message || "" };
    }
    return { kind: "stop_forbidden", key: "", message: "" };
  }
  if (!res.ok || !data || typeof data !== "object") return { kind: "retry" };
  if (data.establishment_id !== estId) return { kind: "unit_changed" };
  if (data.locked) return { kind: "locked", token: data.token || "" };
  // Only a page rendered locked needs a reload to show the counter. An unlocked page may also have an
  // empty operator id (signed-in person without an operator profile): reloading it would never end.
  if (pageLocked) return { kind: "reload_required" };
  const activeOp = data.operator_id || "";
  if (activeOp !== pageOperatorId) {
    return { kind: "operator_changed", token: data.token || "", operatorId: activeOp };
  }
  return {
    kind: "ok",
    token: data.token || "",
    operatorId: activeOp,
    operatorCode: data.operator_code || "",
    openSessions: Array.isArray(data.open_sessions) ? data.open_sessions : [],
  };
}

/**
 * Single classifier shared by queued sales, direct sales, no-storage fallback, and discard calls.
 */
export function classifySaleResponse(res, data) {
  if (!res) return { kind: "network" };
  if (res.type === "opaqueredirect" || res.status === 0) return { kind: "session_ended" };
  if (res.status === 429) return { kind: "rate_limited" };
  if (res.status >= 500) return { kind: "retry" };
  if (!data || typeof data !== "object") return { kind: "retry" };
  if (res.ok && data.outcome === "registered") return { kind: "registered", data };
  if (res.ok && data.outcome === "discarded") return { kind: "discarded", data };

  const key = data.key || "";
  if (res.status === 403 && key === "error.invalid_csrf") {
    return { kind: "csrf_invalid", key, message: data.message || "" };
  }
  if (
    (res.status === 409 && (key === "pos.error.operator_changed" || key === "pos.error.pin_required")) ||
    (res.status === 422 && key === "pos.error.operator_required")
  ) {
    return { kind: "pin", key, message: data.message || "" };
  }
  if (res.status === 409 && key === "pos.error.sale_discarded") {
    return { kind: "discarded", data };
  }
  if (res.status === 403 && !key.startsWith("pos.error.")) {
    return { kind: "stop_forbidden", key, message: data.message || "" };
  }
  return {
    kind: "refused",
    key,
    message: data.message || "",
    receiptId: data.receipt_id || null,
  };
}
