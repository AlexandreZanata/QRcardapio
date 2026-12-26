const board = document.querySelector("[data-kds-board]");
if (board) {
  const stationId = board.getAttribute("data-station-id");
  const pollUrl =
    board.getAttribute("data-poll-url") ||
    (stationId ? `/dashboard/kitchen/display/${stationId}/board` : "");
  const etagPrefix = board.getAttribute("data-etag-prefix") || "krev-";
  const initialRev = board.getAttribute("data-revision");
  const warnMin = Number(board.getAttribute("data-warn-minutes") || "15");
  const critMin = Number(board.getAttribute("data-critical-minutes") || "25");
  const offlineBanner = board.querySelector("[data-kds-offline-banner]");
  const conflictBanner = board.querySelector("[data-kds-conflict-banner]");
  const pausedBanner = board.querySelector("[data-kds-paused-banner]");
  const liveIndicator = board.querySelector("[data-kds-live-indicator]");
  const flash = board.querySelector(".kds-flash");
  const OFFLINE_THRESHOLD_MS = 15000;
  const POLL_TIMEOUT_MS = 5000;
  const CONFLICT_HIDE_MS = 8000;
  let etag =
    initialRev !== null && (initialRev !== "0" || etagPrefix.startsWith("kdrev-"))
      ? `"${etagPrefix}${initialRev}"`
      : "";
  let lastSuccessAt = Date.now();
  // The server answers, but refuses the board: module or permission ended.
  let paused = false;
  let inFlight = null;
  let conflictTimer = null;

  const updateOfflineState = () => {
    const offline = !paused && Date.now() - lastSuccessAt > OFFLINE_THRESHOLD_MS;
    if (offlineBanner) offlineBanner.hidden = !offline;
    if (pausedBanner) pausedBanner.hidden = !paused;
    if (liveIndicator) liveIndicator.hidden = offline || paused;
  };

  const setConflictVisible = (visible) => {
    if (conflictTimer !== null) {
      clearTimeout(conflictTimer);
      conflictTimer = null;
    }
    if (!conflictBanner) return;
    conflictBanner.hidden = !visible;
    if (visible) {
      conflictTimer = setTimeout(() => {
        conflictBanner.hidden = true;
        conflictTimer = null;
      }, CONFLICT_HIDE_MS);
    }
  };

  const updateTimers = () => {
    const now = Date.now();
    board.querySelectorAll("[data-created-at]").forEach((el) => {
      const raw = el.getAttribute("data-created-at");
      if (!raw) return;
      const ms = Date.parse(raw);
      if (Number.isNaN(ms)) return;
      const mins = Math.max(0, Math.floor((now - ms) / 60000));
      el.textContent = `${mins} min`;
      const card = el.closest(".kds-ticket");
      if (!card || card.classList.contains("kds-ticket-ready")) return;
      card.classList.toggle("kds-ticket-delay-warn", mins >= warnMin && mins < critMin);
      card.classList.toggle("kds-ticket-delay-critical", mins >= critMin);
    });
    updateOfflineState();
  };

  const pollBoard = async (force = false) => {
    if ((document.hidden && !force) || !pollUrl) return;
    if (inFlight) {
      if (!force) return;
      inFlight.controller.abort();
    }
    // Older kitchen tablets have no AbortSignal.timeout, so a timer aborts the request.
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), POLL_TIMEOUT_MS);
    const entry = { controller };
    inFlight = entry;
    try {
      const headers = {};
      if (etag && !force) headers["If-None-Match"] = etag;
      const resp = await fetch(pollUrl, {
        headers,
        cache: "no-store",
        signal: controller.signal,
      });
      if (inFlight !== entry) return;
      if (resp.status === 401 || resp.redirected) {
        window.location.reload();
        return;
      }
      if (resp.status === 403) {
        paused = true;
        updateOfflineState();
        return;
      }
      if (resp.status === 304) {
        paused = false;
        lastSuccessAt = Date.now();
        updateOfflineState();
        return;
      }
      if (!resp.ok) {
        updateOfflineState();
        return;
      }
      const html = await resp.text();
      if (inFlight !== entry) return;
      // Preserve open sold-out confirmation panels and focus target across updates.
      const container = board.querySelector("[data-kds-tickets-region]");
      if (container) {
        const openConfirms = new Set(
          Array.from(container.querySelectorAll("details[data-soldout-confirm][open]")).map(
            (el) => el.getAttribute("data-soldout-confirm"),
          ),
        );
        let savedFocus = null;
        const active = document.activeElement;
        if (active instanceof HTMLElement && container.contains(active)) {
          const panel = active.closest("details[data-soldout-confirm]");
          const itemId = panel ? panel.getAttribute("data-soldout-confirm") : null;
          const tag = active.tagName.toLowerCase();
          if (itemId && (tag === "summary" || tag === "button")) {
            const halfProductId =
              tag === "button" ? active.getAttribute("data-half-product-id") : null;
            savedFocus = { itemId, tag, halfProductId };
          }
        }
        container.innerHTML = html;
        openConfirms.forEach((itemId) => {
          if (!itemId) return;
          const escaped = CSS.escape(itemId);
          const match = container.querySelector(`details[data-soldout-confirm="${escaped}"]`);
          if (match) match.open = true;
        });
        if (savedFocus) {
          const escaped = CSS.escape(savedFocus.itemId);
          const panelSel = `details[data-soldout-confirm="${escaped}"]`;
          let target = null;
          if (savedFocus.tag === "button" && savedFocus.halfProductId) {
            const halfEscaped = CSS.escape(savedFocus.halfProductId);
            target =
              container.querySelector(`${panelSel} button[data-half-product-id="${halfEscaped}"]`) ||
              container.querySelector(`${panelSel} summary`);
          } else {
            target =
              container.querySelector(`${panelSel} ${savedFocus.tag}`) ||
              container.querySelector(`${panelSel} summary`);
          }
          if (target instanceof HTMLElement) target.focus();
        }
      }
      // Only a board that is on the screen counts: a body cut halfway must be asked for again.
      etag = resp.headers.get("ETag") || "";
      paused = false;
      lastSuccessAt = Date.now();
      updateTimers();
    } catch (_) {
      if (inFlight === entry) {
        updateOfflineState();
      }
    } finally {
      clearTimeout(timeout);
      if (inFlight === entry) {
        inFlight = null;
      }
    }
  };

  board.addEventListener("submit", async (event) => {
    const form = event.target;
    if (!(form instanceof HTMLFormElement)) return;
    if (form.dataset.submitting === "1") {
      event.preventDefault();
      return;
    }
    if (!form.hasAttribute("data-kds-handoff")) {
      form.dataset.submitting = "1";
      return;
    }
    event.preventDefault();
    form.dataset.submitting = "1";
    setConflictVisible(false);
    try {
      const body = new URLSearchParams(new FormData(form));
      const resp = await fetch(form.action, {
        method: "POST",
        headers: {
          Accept: "application/json",
          "Content-Type": "application/x-www-form-urlencoded",
        },
        body,
        cache: "no-store",
      });
      if (resp.status === 401 || resp.redirected) {
        window.location.reload();
        return;
      }
      if (resp.status === 409) {
        setConflictVisible(true);
        await pollBoard(true);
        return;
      }
      if (resp.ok) {
        await pollBoard(true);
        return;
      }
      form.submit();
    } catch (_) {
      updateOfflineState();
    } finally {
      delete form.dataset.submitting;
    }
  });

  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) {
      lastSuccessAt = Date.now();
      updateOfflineState();
      pollBoard(true);
    }
  });

  // The page stays open all day, so the answer to the last action must not.
  if (flash) setTimeout(() => flash.remove(), CONFLICT_HIDE_MS);

  updateTimers();
  setInterval(updateTimers, 5000);
  setInterval(() => pollBoard(false), 1500);
}
