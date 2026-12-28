// Progressive polling and print controls for QR Tables "Imprimir pedidos".
// Mirrors the ETag polling, pause-while-printing, and AudioContext chime of delivery-order-center.js.

const soundButton = document.querySelector("[data-tables-sound]");
const alertStatus = document.querySelector("[data-tables-alert-status]");
let list = document.querySelector("[data-tables-tickets-list]");
let audio;
let etag = "";
let polling = false;
let knownOrders = unprintedIds(list);

function unprintedIds(root) {
  if (!root) return new Set();
  return new Set(
    Array.from(root.querySelectorAll("[data-ticket-unprinted='1']"), (el) => el.dataset.ticketOrderId),
  );
}

function chime() {
  if (audio?.state !== "running") return;
  const start = audio.currentTime;
  [520, 660, 780].forEach((frequency, index) => {
    const speaker = audio.createOscillator();
    const volume = audio.createGain();
    const beat = start + index * 0.12;
    speaker.frequency.value = frequency;
    volume.gain.setValueAtTime(0.12, beat);
    volume.gain.exponentialRampToValueAtTime(0.001, beat + 0.17);
    speaker.connect(volume).connect(audio.destination);
    speaker.start(beat);
    speaker.stop(beat + 0.18);
  });
}

soundButton?.addEventListener("click", async () => {
  try {
    audio ||= new AudioContext();
    if (audio.state === "running") {
      await audio.suspend();
      soundButton.setAttribute("aria-pressed", "false");
    } else {
      await audio.resume();
      soundButton.setAttribute("aria-pressed", "true");
      chime();
    }
  } catch {
    if (alertStatus) alertStatus.textContent = "—";
  }
});

function formInUse() {
  return Boolean(list && list.contains(document.activeElement) && document.activeElement.closest("form"));
}

async function refresh() {
  if (!list || document.hidden || polling || formInUse() || document.body.classList.contains("is-printing-tables")) {
    return;
  }
  polling = true;
  try {
    const response = await fetch(location.href, {
      headers: etag ? { "If-None-Match": etag } : {},
      cache: "no-store",
    });
    if (response.status === 304) return;
    if (response.status === 401 || response.redirected) {
      window.location.reload();
      return;
    }
    if (!response.ok) return;
    const html = await response.text();
    const parsed = new DOMParser().parseFromString(html, "text/html");
    const next = parsed.querySelector("[data-tables-tickets-list]");
    if (!next || formInUse() || document.body.classList.contains("is-printing-tables")) return;
    const nextIds = unprintedIds(next);
    if (Array.from(nextIds).some((id) => !knownOrders.has(id))) chime();
    list.replaceWith(next);
    list = next;
    knownOrders = nextIds;
    // Store ETag only after the updated list is on screen.
    etag = response.headers.get("ETag") || "";
  } catch {
    // Keep the current list and retry on the next tick or visibility change.
  } finally {
    polling = false;
  }
}

document.addEventListener("click", (event) => {
  const allBtn = event.target.closest("[data-tables-print-all]");
  if (allBtn) {
    document.body.classList.add("is-printing-tables");
    try {
      window.print();
    } finally {
      document.body.classList.remove("is-printing-tables");
    }
    return;
  }
  const oneBtn = event.target.closest("[data-tables-print-one]");
  if (!oneBtn) return;
  const card = oneBtn.closest("[data-ticket-order-id]");
  if (!card) return;
  document.body.classList.add("is-printing-tables", "is-printing-one-card");
  card.classList.add("is-printing-one");
  try {
    window.print();
  } finally {
    card.classList.remove("is-printing-one");
    document.body.classList.remove("is-printing-tables", "is-printing-one-card");
  }
});

if (list) {
  window.setInterval(refresh, 5000);
  document.addEventListener("visibilitychange", refresh);
}
