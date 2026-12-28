const TERMINAL = new Set(["completed", "cancelled", "rejected"]);

// The store can complete an order while its delivery is still on the way: the customer keeps the
// confirmation code, and the page keeps asking until the delivery ends.
export function trackingIsFinal(view) {
  if (!TERMINAL.has(view?.state)) return false;
  return !(view.state === "completed" && (view.proof_code || view.delivery_in_progress));
}
const trackedId = /^[0-9a-f]{32}$/i;
const EN_MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

export function formatTrackingScheduled(view, currentLocale) {
  const raw = view.scheduled_local || view.scheduled_for || "";
  const norm = String(currentLocale || "").toLowerCase();
  if (norm !== "en" && !norm.startsWith("en-")) return raw;
  const match = /^(\d{2})\/(\d{2}) (\d{2}:\d{2})$/.exec(raw);
  if (!match) return raw;
  const month = EN_MONTHS[Number(match[2]) - 1];
  return month ? `${match[1]} ${month} ${match[3]}` : raw;
}

export function formatApproxCoord3(e6) {
  if (!Number.isSafeInteger(e6)) return "";
  const sign = e6 < 0 ? "-" : "";
  const rounded = Math.trunc((Math.abs(e6) + 500) / 1000);
  const whole = Math.trunc(rounded / 1000);
  const frac = String(rounded % 1000).padStart(3, "0");
  return `${sign}${whole}.${frac}`;
}

export function courierLocationMapUrl(location) {
  if (!location) return "";
  const lat = location.latitude_e6;
  const lon = location.longitude_e6;
  if (!Number.isSafeInteger(lat) || !Number.isSafeInteger(lon)) return "";
  if (lat < -90_000_000 || lat > 90_000_000 || lon < -180_000_000 || lon > 180_000_000) return "";
  return `https://www.google.com/maps/search/?api=1&query=${formatApproxCoord3(lat)},${formatApproxCoord3(lon)}`;
}

export function formatCourierLocationAge(recordedAtUnix, nowUnix, safeT) {
  if (!Number.isSafeInteger(recordedAtUnix) || !Number.isSafeInteger(nowUnix)) return "";
  const mins = Math.max(0, Math.floor((nowUnix - recordedAtUnix) / 60));
  if (mins < 1) return safeT("storefront.courier_location_now");
  if (mins === 1) return safeT("storefront.courier_location_age_one");
  const tpl = safeT("storefront.courier_location_age_other");
  return tpl ? tpl.replace("{minutes}", String(mins)) : "";
}

export function setupTracking({ $id, t, textOr, locale = () => "pt-BR", localized, money, request, orders, show }) {
  const safeT = (key) => {
    if (typeof textOr === "function") return textOr(key, "");
    const value = t(key);
    return value && value !== t("error.internal") ? value : "";
  };
  const section = $id("sf-tracking-section");
  const title = $id("sf-track-title");
  const content = $id("sf-track-body");
  const loyaltyNote = $id("sf-track-loyalty");
  const error = $id("sf-track-error");
  const cancel = $id("sf-track-cancel");
  const cancelDialog = $id("sf-cancel-order-dialog");
  const pix = $id("sf-track-pix");
  const pixKey = $id("sf-track-pix-key");
  const copy = $id("sf-copy-pix");
  const copyStatus = $id("sf-pix-copy-status");
  const ratingBox = $id("sf-track-rating");
  const ratingForm = $id("sf-rating-form");
  const ratingComment = $id("sf-rating-comment");
  const ratingError = $id("sf-rating-error");
  const ratingSubmit = $id("sf-rating-submit");
  const ratingDone = $id("sf-rating-submitted");
  const ratingScore = $id("sf-rating-score");
  const ratingText = $id("sf-rating-text");
  const ratingReplyWrap = $id("sf-rating-reply-wrap");
  const ratingReplyText = $id("sf-rating-reply-text");
  const historyBox = $id("sf-track-history");
  const historyList = $id("sf-track-history-list");
  const notifyBox = $id("sf-track-notify");
  const notifyBtn = $id("sf-track-notify-btn");
  const notifyStatus = $id("sf-track-notify-status");
  let notifier;
  let notifierPromise;
  let current;
  let timer;
  let controller;
  let view;
  let etag;
  let errorKey;
  let cancelling = false;
  let serverOffsetSecs = 0;
  let ageNode;

  function updateLocationAge() {
    if (!ageNode || !view?.courier?.location) return;
    const ageText = formatCourierLocationAge(
      view.courier.location.recorded_at_unix,
      Math.floor(Date.now() / 1000) + serverOffsetSecs,
      safeT
    );
    ageNode.textContent = ageText ? " · " + ageText : "";
  }
  let ratingBusy = false;
  let ratingErrorKey = "";

  function displayError(key) {
    errorKey = key;
    error.hidden = !key;
    error.textContent = key ? t(key) : "";
  }

  function stopPolling() {
    window.clearTimeout(timer);
    controller?.abort();
  }

  function close() {
    stopPolling();
    if (cancelDialog.open) cancelDialog.close();
    current = undefined;
    view = undefined;
    etag = undefined;
    cancelling = false;
    serverOffsetSecs = 0;
    ageNode = undefined;
    pixKey.textContent = "";
    pix.hidden = true;
    copyStatus.hidden = true;
    if (loyaltyNote) {
      loyaltyNote.textContent = "";
      loyaltyNote.hidden = true;
    }
    if (ratingBox) {
      ratingBox.hidden = true;
      ratingForm?.reset?.();
      ratingBusy = false;
      ratingErrorKey = "";
      if (ratingError) { ratingError.textContent = ""; ratingError.hidden = true; }
      if (ratingText) { ratingText.textContent = ""; ratingText.hidden = true; }
      if (ratingReplyText) ratingReplyText.textContent = "";
      if (ratingReplyWrap) ratingReplyWrap.hidden = true;
      syncStarHighlight();
    }
    if (historyBox) {
      historyBox.hidden = true;
      historyList?.replaceChildren();
    }
    notifier?.close();
  }

  function renderHistory() {
    if (!historyBox || !historyList) return;
    const saved = orders().filter(item => trackedId.test(item?.order_id || "") && item.order_id !== current?.order_id);
    historyList.replaceChildren();
    historyBox.hidden = saved.length === 0;
    const currentLocale = typeof locale === "function" ? locale() : "pt-BR";
    for (const item of saved) {
      const li = document.createElement("li");
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "sf-btn-secondary";
      const code = item.order_id.slice(-6).toUpperCase();
      let label = t("storefront.previous_order_item").replace("{code}", code);
      if (typeof item.placed_at === "string") {
        const dt = new Date(item.placed_at);
        if (!Number.isNaN(dt.getTime())) {
          label += " · " + new Intl.DateTimeFormat(currentLocale, {
            day: "2-digit", month: "2-digit", hour: "2-digit", minute: "2-digit",
          }).format(dt);
        }
      }
      btn.textContent = label;
      btn.addEventListener("click", () => open(item));
      li.append(btn);
      historyList.append(li);
    }
  }

  function syncStarHighlight() {
    if (!ratingForm) return;
    const checked = ratingForm.querySelector?.("input[name='rating_stars']:checked");
    const chosen = checked ? Number(checked.value) : 0;
    ratingForm.querySelectorAll?.(".sf-star").forEach(label => {
      const input = label.querySelector?.("input[name='rating_stars']");
      label.classList.toggle("is-active", Boolean(input && Number(input.value) <= chosen && chosen > 0));
    });
  }

  function renderRating() {
    if (!ratingBox || !ratingForm || !ratingDone) return;
    const existing = view?.rating;
    const canRate = Boolean(view?.can_rate && current?.cancel_token && !existing);
    if (!existing && !canRate) {
      ratingBox.hidden = true;
      return;
    }
    ratingBox.hidden = false;
    ratingForm.hidden = !canRate;
    ratingDone.hidden = !existing;
    if (canRate && ratingSubmit) ratingSubmit.disabled = ratingBusy;
    if (ratingError) {
      ratingError.hidden = !ratingErrorKey;
      ratingError.textContent = ratingErrorKey ? t(ratingErrorKey) : "";
    }
    if (existing) {
      if (ratingScore) {
        const label = t("storefront.rating_sent_score");
        ratingScore.textContent = label.replace("{stars}", String(existing.stars));
      }
      if (ratingText) {
        ratingText.hidden = !existing.comment;
        ratingText.textContent = existing.comment || "";
      }
      if (ratingReplyWrap && ratingReplyText) {
        const hasReply = typeof existing.reply === "string" && existing.reply.length > 0;
        ratingReplyWrap.hidden = !hasReply;
        ratingReplyText.textContent = hasReply ? existing.reply : "";
      }
    }
  }

  function render() {
    if (section.hidden) return;
    const key = current?.pix_key_display;
    pix.hidden = typeof key !== "string" || !key || view?.state === "cancelled" || view?.state === "rejected";
    pixKey.textContent = pix.hidden ? "" : key;
    copy.hidden = !navigator.clipboard?.writeText;
    const heading = view ? "#" + view.order_number + " · " + t("storefront.state_" + view.state)
      : t("storefront.tracking_heading");
    if (title.textContent !== heading) title.textContent = heading;
    const canCancel = Boolean(view?.can_cancel && current?.cancel_token);
    if (!canCancel && (cancelDialog.open || document.activeElement === cancel)) {
      if (cancelDialog.open) cancelDialog.close();
      section.focus({ preventScroll: true });
    }
    cancel.hidden = !canCancel;
    cancel.setAttribute("aria-disabled", String(cancelling));
    renderHistory();
    if (!view) return;
    content.replaceChildren();
    const details = document.createElement("p");
    details.textContent = t("commerce.hours." + view.fulfillment) + " · " + money(view.totals.total_centavos);
    content.append(details);
    if (view.scheduled_for) {
      const when = document.createElement("p");
      const currentLocale = typeof locale === "function" ? locale() : "pt-BR";
      when.textContent = t("storefront.scheduled_for_label") + ": " + formatTrackingScheduled(view, currentLocale);
      content.append(when);
    }
    if (view.courier && typeof view.courier.status === "string") {
      const statusText = safeT("storefront.courier_status_" + view.courier.status);
      if (statusText) {
        const line = document.createElement("p");
        const firstName = typeof view.courier.first_name === "string" ? view.courier.first_name.trim() : "";
        line.textContent = firstName ? `${statusText} · ${firstName}` : statusText;
        content.append(line);
      }
      const mapUrl = courierLocationMapUrl(view.courier.location);
      const linkText = safeT("storefront.courier_location_link");
      ageNode = undefined;
      if (mapUrl && linkText) {
        const pos = document.createElement("p");
        const link = document.createElement("a");
        link.href = mapUrl;
        link.target = "_blank";
        link.rel = "noopener noreferrer";
        link.textContent = linkText;
        pos.append(link);
        ageNode = document.createElement("span");
        updateLocationAge();
        pos.append(ageNode);
        content.append(pos);
      }
    } else {
      ageNode = undefined;
    }
    if (typeof view.proof_code === "string" && /^[0-9]{4}$/.test(view.proof_code)) {
      const codeLabel = safeT("storefront.delivery_proof_code_label");
      if (codeLabel) {
        const card = document.createElement("div");
        card.className = "sf-proof-card";
        const label = document.createElement("p");
        label.textContent = codeLabel;
        const codeEl = document.createElement("code");
        codeEl.textContent = view.proof_code;
        card.append(label, codeEl);
        content.append(card);
      }
    }
    const items = document.createElement("ul");
    for (const item of view.items) {
      const line = document.createElement("li");
      const variation = localized(item, "variation_name");
      line.textContent = item.quantity + " × " + localized(item) + (variation ? " · " + variation : "");
      items.append(line);
    }
    content.append(items);
    if (loyaltyNote) {
      const pts = view.estimated_loyalty_points;
      const showPoints = Number.isSafeInteger(pts) && pts > 0;
      loyaltyNote.hidden = !showPoints;
      loyaltyNote.textContent = showPoints
        ? t("storefront.loyalty_order_points").replace("{points}", String(pts))
        : "";
    }
    renderRating();
    const notifyKey = view.notify_key;
    if (notifyBox && notifyKey && current?.cancel_token) {
      const order = current;
      const version = (() => { try { return new URL(import.meta.url).search; } catch { return ""; } })();
      notifierPromise ||= import("./storefront-notify.js" + version)
        .then(mod => (notifier = mod.createOrderNotifier({ box: notifyBox, btn: notifyBtn, status: notifyStatus, safeT, locale, request })))
        .catch(() => null);
      notifierPromise.then(ctrl => { if (ctrl && current === order) ctrl.update(order, view?.notify_key); });
    } else {
      notifier?.update(current, "");
    }
  }

  async function submitRating(event) {
    event.preventDefault();
    if (ratingBusy || !current?.cancel_token || !ratingForm) return;
    const chosen = ratingForm.querySelector?.("input[name='rating_stars']:checked");
    const stars = chosen ? Number(chosen.value) : 0;
    if (!Number.isInteger(stars) || stars < 1 || stars > 5) {
      ratingErrorKey = "delivery.rating.invalid";
      renderRating();
      return;
    }
    const order = current;
    ratingBusy = true;
    ratingErrorKey = "";
    renderRating();
    try {
      const { response, body } = await request(
        "/orders/" + encodeURIComponent(order.order_id) + "/rating",
        {
          cancel_token: order.cancel_token,
          stars,
          comment: (ratingComment?.value || "").trim(),
        },
      );
      if (current !== order) return;
      if (!response.ok) {
        ratingErrorKey = body.code || "error.internal";
      } else {
        ratingForm.reset?.();
        syncStarHighlight();
        etag = undefined;
        await poll();
      }
    } catch {
      if (current === order) ratingErrorKey = navigator.onLine ? "error.internal" : "storefront.offline";
    } finally {
      if (current === order) {
        ratingBusy = false;
        renderRating();
      }
    }
  }

  async function cancelOrder() {
    if (cancelling || !current?.cancel_token || !cancelDialog.open) return;
    cancelDialog.close();
    const order = current;
    cancelling = true;
    render();
    try {
      const { response, body } = await request("/orders/" + encodeURIComponent(order.order_id) + "/cancel",
        { cancel_token: order.cancel_token });
      if (current !== order) return;
      if (!response.ok) {
        displayError(body.code || "error.internal");
      } else {
        etag = undefined;
        await poll();
      }
    } catch {
      if (current === order) displayError(navigator.onLine ? "error.internal" : "storefront.offline");
    } finally {
      if (current === order) {
        cancelling = false;
        render();
      }
    }
  }

  async function poll() {
    stopPolling();
    const order = current;
    if (!order || document.hidden) return;
    const next = new AbortController();
    controller = next;
    try {
      const headers = etag ? { "If-None-Match": etag } : {};
      const { response, body } = await request("/orders/" + encodeURIComponent(order.order_id),
        undefined, { headers, signal: next.signal });
      if (next.signal.aborted) return;
      if (response.ok) {
        etag = response.headers.get("ETag");
        if (typeof body.server_now_unix === "number") {
          serverOffsetSecs = body.server_now_unix - Math.floor(Date.now() / 1000);
        }
        view = body;
        displayError("");
        render();
      } else if (response.status === 304) {
        updateLocationAge();
      } else {
        displayError(body.code || "error.internal");
      }
    } catch {
      if (!next.signal.aborted) displayError(navigator.onLine ? "error.internal" : "storefront.offline");
    } finally {
      if (!next.signal.aborted && !document.hidden && !trackingIsFinal(view)) {
        timer = window.setTimeout(poll, 15000);
      }
    }
  }

  function open(order) {
    if (!trackedId.test(order?.order_id || "")) return;
    close();
    current = order;
    content.replaceChildren();
    displayError("");
    show("tracking");
    render();
    poll();
  }

  copy.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(pixKey.textContent);
      copyStatus.textContent = t("storefront.pix_key_copied");
    } catch {
      copyStatus.textContent = t("storefront.pix_key_select");
    }
    copyStatus.hidden = false;
  });
  cancel.addEventListener("click", () => { if (!cancelling) cancelDialog.showModal(); });
  $id("sf-cancel-confirm").addEventListener("click", cancelOrder);
  $id("sf-cancel-dismiss").addEventListener("click", () => cancelDialog.close());
  ratingForm?.addEventListener("change", syncStarHighlight);
  ratingForm?.addEventListener("submit", submitRating);
  $id("sf-order-history").addEventListener("click", () => {
    if (orders()[0]) open(orders()[0]);
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) stopPolling();
    else if (current && !trackingIsFinal(view)) poll();
  });

  return { open, close, localize() { render(); displayError(errorKey); } };
}
