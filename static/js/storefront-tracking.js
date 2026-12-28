const TERMINAL = new Set(["completed", "cancelled", "rejected"]);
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
        const p = document.createElement("p");
        p.append(document.createTextNode(codeLabel + ": "));
        const codeEl = document.createElement("code");
        codeEl.textContent = view.proof_code;
        p.append(codeEl);
        content.append(p);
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
      if (!next.signal.aborted && !document.hidden && !TERMINAL.has(view?.state)) {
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
  $id("sf-order-history").addEventListener("click", () => {
    if (orders()[0]) open(orders()[0]);
  });
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) stopPolling();
    else if (current && !TERMINAL.has(view?.state)) poll();
  });

  return { open, close, localize() { render(); displayError(errorKey); } };
}
