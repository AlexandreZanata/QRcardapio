// Context probing, safe operator-bound token updates, and cross-operator queue lookup helpers.
import { classifyContextResponse, makeAbortFetch } from "./pos-offline-classify.js";
import { loadQueue, removeSale } from "./pos-queue.js";
import { updatePosTokens } from "./pos-tokens.js";

/** Fetches `/dashboard/pos/sales/context` and classifies it strictly against `pageOperatorId`. */
export async function fetchPosContext(fetchFn, { estId, pageOperatorId, pageLocked = false }) {
  let res;
  try {
    res = await makeAbortFetch(fetchFn, "/dashboard/pos/sales/context", {
      headers: { Accept: "application/json" },
      cache: "no-store",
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
  return classifyContextResponse(res, data, { estId, pageOperatorId, pageLocked });
}

/**
 * Applies a fresh context ONLY when unlocked and still belonging to `pageOperatorId`.
 * Leaves form tokens untouched on locked, operator_changed, or error outcomes.
 */
export function applyContextIfMatching(ctx, pageOperatorId, state) {
  if (ctx?.kind !== "ok" || ctx.operatorId !== pageOperatorId) return false;
  if (ctx.token) {
    state.token = ctx.token;
    updatePosTokens(state.token);
  }
  if (Array.isArray(ctx.openSessions)) {
    state.openSessions = ctx.openSessions;
  }
  return true;
}

/** Finds any stored entry for `idempotencyKey` under this establishment, regardless of operator. */
export function findByIdempotencyKey(storage, estId, idempotencyKey) {
  if (!idempotencyKey) return null;
  const { entries } = loadQueue(storage, estId);
  return entries.find((item) => item.idempotencyKey === idempotencyKey) || null;
}

/** Removes every stored entry for `idempotencyKey` under this establishment, regardless of operator. */
export function removeByIdempotencyKey(storage, estId, idempotencyKey) {
  if (!idempotencyKey) return 0;
  const { entries } = loadQueue(storage, estId);
  let removed = 0;
  for (const item of entries) {
    if (item.idempotencyKey === idempotencyKey) {
      removeSale(storage, item.storageKey);
      removed += 1;
    }
  }
  return removed;
}
