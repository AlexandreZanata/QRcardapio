// Unified HTTP senders for queued sales, direct sales, and discard records.
import { classifySaleResponse, makeAbortFetch } from "./pos-offline-classify.js";
import { applyContextIfMatching, fetchPosContext } from "./pos-offline-context.js";
import { fieldValue } from "./pos-queue.js";

/** Builds an x-www-form-urlencoded sale payload using the explicit operator id (never a mutable global). */
export function buildSalePostBody(fields, idempotencyKey, { token, operatorId, extra = {} }) {
  const body = new URLSearchParams();
  for (const [k, v] of fields) {
    if (k === "_csrf" || k === "idempotency_key" || k === "operator_id") continue;
    body.append(k, v);
  }
  body.set("_csrf", token || "");
  body.set("idempotency_key", idempotencyKey);
  if (operatorId) body.set("operator_id", operatorId);
  for (const [k, v] of Object.entries(extra)) {
    if (v !== undefined && v !== null && v !== "") body.append(k, String(v));
  }
  return body.toString();
}

function mapCsrfRetryContext(ctx, expectedOperatorId) {
  if (ctx.kind === "locked") {
    return { kind: "pin", key: "pos.error.pin_required", token: ctx.token || "" };
  }
  if (ctx.kind === "operator_changed") {
    return { kind: "pin", key: "pos.error.operator_changed", token: ctx.token || "" };
  }
  if (ctx.kind === "session_ended") return { kind: "session_ended" };
  if (ctx.kind === "unit_changed") return { kind: "unit_changed" };
  if (ctx.kind === "stop_forbidden") {
    return { kind: "stop_forbidden", key: ctx.key || "", message: ctx.message || "" };
  }
  if (ctx.kind === "rate_limited") return { kind: "rate_limited" };
  if (ctx.kind === "ok" && ctx.operatorId !== expectedOperatorId) {
    return { kind: "pin", key: "pos.error.operator_changed", token: ctx.token || "" };
  }
  return { kind: "retry" };
}

/**
 * Sends a sale (queued, live, no-storage fallback, or direct-only) using the single classifier.
 * Retries `error.invalid_csrf` at most once and only if the refreshed context matches `operatorId`.
 */
export async function sendSaleRequest({
  fetchFn,
  estId,
  pageOperatorId,
  state,
  fields,
  idempotencyKey,
  operatorId,
  extra = {},
  csrfRetried = false,
}) {
  let res;
  try {
    res = await makeAbortFetch(fetchFn, "/dashboard/pos/sales", {
      method: "POST",
      headers: {
        Accept: "application/json",
        "Content-Type": "application/x-www-form-urlencoded",
      },
      body: buildSalePostBody(fields, idempotencyKey, {
        token: state.token,
        operatorId,
        extra,
      }),
      redirect: "manual",
    });
  } catch {
    return { kind: "network" };
  }
  if (res.type === "opaqueredirect" || res.status === 0) return { kind: "session_ended" };
  if (res.status === 429) return { kind: "rate_limited" };
  if (res.status >= 500) return { kind: "retry" };
  let data = null;
  try {
    data = await res.json();
  } catch {
    data = null;
  }
  const outcome = classifySaleResponse(res, data);
  if (outcome.kind === "csrf_invalid") {
    if (csrfRetried) return { kind: "retry" };
    const ctx = await fetchPosContext(fetchFn, { estId, pageOperatorId });
    if (ctx.kind === "ok" && ctx.operatorId === operatorId) {
      applyContextIfMatching(ctx, pageOperatorId, state);
      return sendSaleRequest({
        fetchFn,
        estId,
        pageOperatorId,
        state,
        fields,
        idempotencyKey,
        operatorId,
        extra,
        csrfRetried: true,
      });
    }
    return mapCsrfRetryContext(ctx, operatorId);
  }
  return outcome;
}

/**
 * Sends a discard record using the single classifier.
 * Never swallows permanent 4xx errors into a queue deadlock: returns `kind` so callers can downgrade
 * permanent refusals to `attention` and continue flushing other sales.
 */
export async function sendDiscardRequest({
  fetchFn,
  estId,
  pageOperatorId,
  state,
  item,
  csrfRetried = false,
}) {
  const body = new URLSearchParams();
  body.set("_csrf", state.token || "");
  body.set("idempotency_key", item.idempotencyKey);
  body.set("operator_id", item.operatorId);
  body.set("cash_session_id", fieldValue(item.entry.fields, "cash_session_id"));
  body.set("total_centavos", String(item.entry.total));
  body.set("reason", item.entry.discard_reason || "other");
  body.set("sold_at", item.entry.sold_at || "");

  let res;
  try {
    res = await makeAbortFetch(fetchFn, "/dashboard/pos/sales/discard", {
      method: "POST",
      headers: {
        Accept: "application/json",
        "Content-Type": "application/x-www-form-urlencoded",
      },
      body: body.toString(),
      redirect: "manual",
    });
  } catch {
    return { kind: "network" };
  }
  if (res.type === "opaqueredirect" || res.status === 0) return { kind: "session_ended" };
  if (res.status === 429) return { kind: "rate_limited" };
  if (res.status >= 500) return { kind: "retry" };
  let data = null;
  try {
    data = await res.json();
  } catch {
    data = null;
  }
  const outcome = classifySaleResponse(res, data);
  if (outcome.kind === "csrf_invalid") {
    if (csrfRetried) return { kind: "retry" };
    const ctx = await fetchPosContext(fetchFn, { estId, pageOperatorId });
    if (ctx.kind === "ok" && ctx.operatorId === pageOperatorId) {
      applyContextIfMatching(ctx, pageOperatorId, state);
      return sendDiscardRequest({
        fetchFn,
        estId,
        pageOperatorId,
        state,
        item,
        csrfRetried: true,
      });
    }
    return mapCsrfRetryContext(ctx, pageOperatorId);
  }
  return outcome;
}
