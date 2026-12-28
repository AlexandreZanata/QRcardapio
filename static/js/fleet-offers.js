// Live offer polling, countdown, and audible/visible alert for the Courier PWA.
// Separate from fleet-courier.js so location sharing tests stay independent.
const root = document.querySelector("[data-courier-app]");
const listEl = document.querySelector("[data-courier-offers]");
const alertEl = document.querySelector("[data-offer-alert]");
const soundBtn = document.querySelector("[data-offer-sound]");
const i18nEl = document.getElementById("qr-fleet-offer-i18n");

if (root && listEl && i18nEl) {
  const csrf = root.dataset.offerCsrf || "";
  const copy = JSON.parse(i18nEl.textContent || "{}");
  let audio;
  let pollTimer = null;
  let tickTimer = null;
  let stopped = false;
  let serverOffsetSecs = 0;
  let knownIds = new Set(
    Array.from(listEl.querySelectorAll("[data-offer-id]"), (el) => el.dataset.offerId)
  );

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

  soundBtn?.addEventListener("click", async () => {
    try {
      audio ||= new AudioContext();
      if (audio.state === "running") {
        await audio.suspend();
        soundBtn.setAttribute("aria-pressed", "false");
      } else {
        await audio.resume();
        soundBtn.setAttribute("aria-pressed", "true");
        chime();
      }
    } catch {
      if (alertEl) {
        alertEl.textContent = copy.sound_error || "";
        alertEl.hidden = !alertEl.textContent;
      }
    }
  });

  function secondsLeft(expiresAtUnix) {
    const nowUnix = Math.floor(Date.now() / 1000) + serverOffsetSecs;
    return Math.max(0, expiresAtUnix - nowUnix);
  }

  function formatCountdown(left) {
    return (copy.expires_in || "{seconds} s").replace("{seconds}", String(left));
  }

  function updateCountdowns() {
    listEl.querySelectorAll("[data-offer-id]").forEach((card) => {
      const exp = Number(card.dataset.expiresAt || 0);
      if (exp <= 0) return;
      const left = secondsLeft(exp);
      const label = card.querySelector("[data-offer-countdown]");
      if (label) label.textContent = formatCountdown(left);
      if (left === 0) {
        const acceptBtn = card.querySelector('form[action$="/accept"] button[type="submit"]');
        if (acceptBtn) acceptBtn.disabled = true;
      }
    });
  }

  function makeOfferForm(action, buttonText, buttonClass, disabled = false) {
    const form = document.createElement("form");
    form.method = "post";
    form.action = action;
    const csrfInput = document.createElement("input");
    csrfInput.type = "hidden";
    csrfInput.name = "_csrf";
    csrfInput.value = csrf;
    const btn = document.createElement("button");
    btn.type = "submit";
    btn.className = buttonClass;
    btn.textContent = buttonText;
    if (disabled) btn.disabled = true;
    form.append(csrfInput, btn);
    return form;
  }

  function renderOffers(offers) {
    const nextIds = new Set(offers.map((o) => o.id));
    const hasNew = offers.some((o) => !knownIds.has(o.id));
    knownIds = nextIds;

    if (alertEl) {
      if (hasNew) {
        alertEl.textContent = copy.new_banner || "";
        alertEl.hidden = !alertEl.textContent;
        chime();
      } else if (offers.length === 0) {
        alertEl.hidden = true;
        alertEl.textContent = "";
      }
    }

    listEl.replaceChildren();
    if (!offers.length) {
      const empty = document.createElement("p");
      empty.className = "field-hint";
      empty.textContent = copy.empty || "";
      listEl.append(empty);
      return;
    }

    for (const offer of offers) {
      const card = document.createElement("article");
      card.className = "fleet-offer-card";
      card.dataset.offerId = offer.id;
      card.dataset.expiresAt = String(offer.expires_at_unix);

      const feeP = document.createElement("p");
      const feeStrong = document.createElement("strong");
      feeStrong.textContent = `${copy.fee_label || ""}: ${offer.fee_formatted}`;
      feeP.append(feeStrong);

      const nbP = document.createElement("p");
      if (offer.neighborhood) {
        nbP.textContent = `${copy.neighborhood_label || ""}: ${offer.neighborhood}`;
      } else {
        nbP.textContent = copy.no_address || "";
      }

      const left = secondsLeft(offer.expires_at_unix);
      const cdP = document.createElement("p");
      cdP.className = "field-hint";
      cdP.dataset.offerCountdown = "";
      cdP.textContent = formatCountdown(left);

      const actions = document.createElement("div");
      actions.className = "courier-actions";
      const safeId = encodeURIComponent(offer.id);
      actions.append(
        makeOfferForm(`/courier/offers/${safeId}/accept`, copy.accept || "", "btn panel-action panel-action-primary", left === 0),
        makeOfferForm(`/courier/offers/${safeId}/decline`, copy.decline || "", "btn btn-secondary")
      );
      card.append(feeP, nbP, cdP, actions);
      listEl.append(card);
    }
  }

  function stop() {
    stopped = true;
    window.clearInterval(pollTimer);
    window.clearInterval(tickTimer);
    pollTimer = null;
    tickTimer = null;
    knownIds.clear();
    listEl.replaceChildren();
    if (alertEl) {
      alertEl.textContent = copy.stopped || "";
      alertEl.hidden = !alertEl.textContent;
    }
  }

  async function poll() {
    if (stopped || document.visibilityState !== "visible") return;
    try {
      const response = await fetch("/courier/offers", {
        headers: { Accept: "application/json" },
        credentials: "same-origin",
      });
      if (response.redirected || response.status === 403) {
        stop();
        return;
      }
      if (!response.ok) return;
      const body = await response.json();
      if (typeof body.server_now_unix === "number") {
        serverOffsetSecs = body.server_now_unix - Math.floor(Date.now() / 1000);
      }
      if (Array.isArray(body.offers)) renderOffers(body.offers);
    } catch {
      // Transient failures retry on the next interval.
    }
  }

  function syncVisibility() {
    if (document.visibilityState !== "visible") {
      window.clearInterval(pollTimer);
      window.clearInterval(tickTimer);
      pollTimer = null;
      tickTimer = null;
    } else if (!stopped && pollTimer === null) {
      pollTimer = window.setInterval(poll, 10000);
      tickTimer = window.setInterval(updateCountdowns, 1000);
      poll();
    }
  }

  document.addEventListener("visibilitychange", syncVisibility);
  syncVisibility();
}
