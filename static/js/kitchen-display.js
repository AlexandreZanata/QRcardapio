const board = document.querySelector("[data-kds-board]");
if (board) {
  const stationId = board.getAttribute("data-station-id");
  const initialRev = board.getAttribute("data-revision") || "0";
  const warnMin = Number(board.getAttribute("data-warn-minutes") || "15");
  const critMin = Number(board.getAttribute("data-critical-minutes") || "25");
  let etag = initialRev !== "0" ? `"krev-${initialRev}"` : "";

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
  };

  const pollBoard = async () => {
    if (document.hidden || !stationId) return;
    try {
      const headers = {};
      if (etag) headers["If-None-Match"] = etag;
      const resp = await fetch(`/dashboard/kitchen/display/${stationId}/board`, {
        headers,
        cache: "no-store",
      });
      if (resp.status === 304) return;
      if (!resp.ok) return;
      const nextEtag = resp.headers.get("ETag");
      if (nextEtag) etag = nextEtag;
      const html = await resp.text();
      // Preserve keyboard focus by only replacing the board content container.
      const container = board.querySelector("[data-kds-tickets-region]");
      if (container) {
        container.innerHTML = html;
        updateTimers();
      }
    } catch (_) {
      // Keep the current board visible during brief network blips.
    }
  };

  updateTimers();
  setInterval(updateTimers, 15000);
  setInterval(pollBoard, 1500);
}
