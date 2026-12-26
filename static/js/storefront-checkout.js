const ADDRESS_FIELDS = ["street", "number", "complement", "city", "uf", "cep", "reference"];
const TOTAL_FIELDS = ["items_subtotal_centavos", "discount_centavos", "delivery_fee_centavos", "total_centavos"];

function parseCentavos(value) {
  if (!value) return null;
  const match = /^(\d{1,9})(?:[,.](\d{1,2}))?$/.exec(value);
  if (!match) return null;
  return Number(match[1]) * 100 + Number((match[2] ?? "").padEnd(2, "0"));
}

export function setupCheckout({ data, $id, t, money, localized, productFor, cart, request, configuration, chooseMode, online, complete, cartChanged, memory, readLocal, writeLocal }) {
  const form = $id("sf-checkout-form");
  const section = $id("sf-checkout-section");
  const zone = $id("sf-zone-select");
  const payment = $id("sf-payment-method");
  const place = $id("sf-place-order-btn");
  const box = $id("sf-quote-box");
  const cartItems = $id("sf-cart-items");
  const error = $id("sf-checkout-error");
  const coupon = $id("sf-coupon-input");
  const couponBanner = $id("sf-coupon-banner");
  const loyaltyWrap = $id("sf-loyalty-opt-in");
  const loyaltyCheck = $id("sf-loyalty-opt-in-input");
  const scheduleSection = $id("sf-schedule-section");
  const whenAsap = $id("sf-when-asap");
  const whenScheduled = $id("sf-when-scheduled");
  const scheduleFields = $id("sf-schedule-fields");
  const scheduleDate = $id("sf-schedule-date");
  const scheduleTime = $id("sf-schedule-time");
  const scheduleNote = $id("sf-schedule-note");
  const scheduleEmpty = $id("sf-schedule-empty");
  const mismatchNotice = $id("sf-idempotency-warning");
  const remember = $id("sf-remember-address");
  const forget = $id("sf-forget-address");
  const addressKey = "qrc:customer:" + data.establishment_id;
  const schedulingEnabled = Boolean(data.schedule?.scheduling_enabled);
  let initializedAddress = false;
  let restoredSlot = "";
  let lastChosenSlot = "";
  let lastChosenDate = "";
  let hasChosenSlot = false;
  let userChoseWhen = false;
  let storeKnownClosed = false;
  let slots = [];
  let slotsErrorKey = "";
  let refusedSlotError = "";
  let missingSlotPrompt = false;
  let slotsController;
  let quote;
  let quoteController;
  let busy = false;
  let mismatchedAttempt = false;
  let errorKey = "";

  const isScheduled = () => Boolean(schedulingEnabled && whenScheduled?.checked);

  function activePinnedSlot() {
    const attempt = memory.attempt;
    if (attempt && attempt.key === cart.idempotencyKey && attempt.slot?.scheduled_for) {
      return attempt.slot;
    }
    return null;
  }

  function effectiveSlots(pinnedSlot = activePinnedSlot()) {
    if (!pinnedSlot?.scheduled_for) return slots;
    if (slots.some(slot => slot.scheduled_for === pinnedSlot.scheduled_for)) return slots;
    return [...slots, pinnedSlot].sort((a, b) => a.scheduled_for.localeCompare(b.scheduled_for));
  }

  function formatDateLabel(isoDate) {
    const parts = String(isoDate || "").split("-");
    return parts.length === 3 ? `${parts[2]}/${parts[1]}` : isoDate;
  }

  function renderScheduleNote() {
    if (!scheduleNote) return;
    const show = Boolean(schedulingEnabled && isScheduled() && storeKnownClosed);
    scheduleNote.hidden = !show;
    scheduleNote.dataset.i18n = show ? "storefront.closed_can_schedule" : "";
    scheduleNote.textContent = show ? t("storefront.closed_can_schedule") : "";
  }

  function renderScheduleEmpty(hasSlots) {
    if (!scheduleEmpty) return;
    const key = slotsErrorKey || "storefront.no_slots";
    scheduleEmpty.dataset.i18n = key;
    scheduleEmpty.textContent = t(key);
    scheduleEmpty.hidden = !isScheduled() || hasSlots;
  }

  function renderScheduleTimes(preferredSlot = "", options = {}) {
    if (!scheduleTime || !scheduleDate) return;
    const { keepMissingSelection = false, pinnedSlot = activePinnedSlot() } = options;
    const available = effectiveSlots(pinnedSlot);
    const chosenDate = scheduleDate.value;
    const matching = available.filter(slot => slot.local_date === chosenDate);
    scheduleTime.replaceChildren();
    if (pinnedSlot && matching.some(slot => slot.scheduled_for === pinnedSlot.scheduled_for)) {
      matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
      scheduleTime.value = pinnedSlot.scheduled_for;
      missingSlotPrompt = false;
    } else if (preferredSlot && matching.some(slot => slot.scheduled_for === preferredSlot)) {
      matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
      scheduleTime.value = preferredSlot;
      missingSlotPrompt = false;
    } else if (preferredSlot || keepMissingSelection || hasChosenSlot) {
      scheduleTime.add(new Option(t("storefront.choose_slot"), ""));
      matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
      scheduleTime.value = "";
      missingSlotPrompt = true;
      if (!refusedSlotError) refusedSlotError = "delivery.slot_unavailable";
    } else {
      matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
      scheduleTime.value = matching.length ? matching[0].scheduled_for : "";
      missingSlotPrompt = false;
    }
  }

  function renderScheduleDates(preferredSlot = "", options = {}) {
    if (!scheduleDate || !scheduleFields || !scheduleEmpty) return;
    const { keepMissingSelection = false, pinnedSlot = activePinnedSlot() } = options;
    const available = effectiveSlots(pinnedSlot);
    const matchedDate = preferredSlot
      ? available.find(slot => slot.scheduled_for === preferredSlot)?.local_date || ""
      : "";
    const dates = [...new Set(available.map(slot => slot.local_date))];
    scheduleDate.replaceChildren();
    dates.forEach(date => scheduleDate.add(new Option(formatDateLabel(date), date)));
    const hasSlots = dates.length > 0;
    scheduleFields.hidden = !isScheduled() || !hasSlots;
    renderScheduleEmpty(hasSlots);
    renderScheduleNote();
    if (hasSlots) {
      const nextDate = pinnedSlot?.local_date && dates.includes(pinnedSlot.local_date)
        ? pinnedSlot.local_date
        : matchedDate || (dates.includes(lastChosenDate) ? lastChosenDate
          : dates.includes(scheduleDate.value) ? scheduleDate.value : dates[0]);
      scheduleDate.value = nextDate;
      renderScheduleTimes(preferredSlot, { keepMissingSelection, pinnedSlot });
    } else if (scheduleTime) {
      scheduleTime.replaceChildren();
      scheduleTime.value = "";
      if (keepMissingSelection || preferredSlot || hasChosenSlot) missingSlotPrompt = true;
    }
  }

  async function loadSlots(preferredSlot = "", options = {}) {
    if (!schedulingEnabled || !scheduleSection) return;
    slotsController?.abort();
    if (isScheduled()) {
      abortQuote();
      renderQuote(null);
    }
    const controller = new AbortController();
    slotsController = controller;
    const mode = configuration().mode;
    const pinnedSlot = activePinnedSlot();
    slotsErrorKey = "";
    if (!online()) {
      slots = [];
      slotsErrorKey = "storefront.offline";
      renderScheduleDates(preferredSlot, { ...options, pinnedSlot });
      if (isScheduled()) refreshQuote();
      return;
    }
    try {
      const { response, body } = await request(
        "/slots?mode=" + encodeURIComponent(mode),
        undefined,
        { signal: controller.signal },
      );
      if (controller.signal.aborted) return;
      if (response.ok && Array.isArray(body.slots)) {
        slots = body.slots;
        slotsErrorKey = "";
      } else {
        slots = [];
        slotsErrorKey = body.code || (response.status === 429 ? "error.rate_limited" : "error.internal");
      }
    } catch {
      if (controller.signal.aborted) return;
      slots = [];
      slotsErrorKey = online() ? "error.internal" : "storefront.offline";
    }
    if (controller.signal.aborted) return;
    renderScheduleDates(preferredSlot, { ...options, pinnedSlot });
    if (isScheduled()) refreshQuote();
  }

  function updateScheduleVisibility() {
    if (!scheduleSection) return;
    scheduleSection.hidden = !schedulingEnabled;
    const hasSlots = effectiveSlots().length > 0;
    if (scheduleFields && scheduleEmpty) {
      const active = isScheduled();
      scheduleFields.hidden = !active || !hasSlots;
      renderScheduleEmpty(hasSlots);
    }
    renderScheduleNote();
  }

  // A store published before the loyalty checkout has no banner and no opt-in until it is published again.
  function renderCouponBanner() {
    if (!couponBanner) return;
    const saved = memory.coupon;
    couponBanner.hidden = !saved;
    couponBanner.textContent = saved ? t("storefront.coupon_loaded").replace("{code}", saved) : "";
  }

  function forgetCoupon() {
    memory.forgetCoupon();
    renderCouponBanner();
  }

  /** Clears the code that was used. A newer one from the loyalty card stays for the next order. */
  function dropCoupon() {
    if (coupon.value.trim().toUpperCase() === memory.coupon) forgetCoupon();
    coupon.value = memory.coupon;
  }

  function setError(key) {
    errorKey = key;
    error.hidden = !key;
    error.dataset.i18n = key;
    error.textContent = key ? t(key) : "";
  }

  function updateButton() {
    place.disabled = !quote || !online() || busy || mismatchedAttempt;
    form.inert = busy;
  }

  function renderQuote(data, failure = "") {
    if (data && typeof data.open_now === "boolean") storeKnownClosed = !data.open_now;
    const schedulingOk = isScheduled()
      ? Boolean(scheduleTime?.value && data?.scheduled_for === scheduleTime.value)
      : Boolean(data?.open_now);
    const valid = data && schedulingOk && data.lines?.every(line => line.available) &&
      !data.issues?.length && TOTAL_FIELDS.every(key => Number.isSafeInteger(data[key]));
    quote = valid ? data : undefined;
    box.replaceChildren();
    if (data && Number.isSafeInteger(data.total_centavos)) {
      TOTAL_FIELDS.forEach((key, index) => {
        const row = document.createElement("div");
        row.className = "sf-cart-row";
        const label = document.createElement("span");
        label.textContent = t("storefront.quote_" + key.replace("_centavos", ""));
        const value = document.createElement(index === 3 ? "strong" : "span");
        value.textContent = money(data[key]);
        row.append(label, value);
        box.append(row);
      });
    }
    box.hidden = !box.childElementCount;
    if (data && loyaltyWrap) {
      loyaltyWrap.hidden = !data.loyalty_program_active;
      if (loyaltyWrap.hidden) loyaltyCheck.checked = false;
    }
    renderScheduleNote();
    setError(failure || (!data ? "" :
      data.issues?.[0] || (!schedulingOk
        ? (isScheduled()
          ? (refusedSlotError || slotsErrorKey || "delivery.slot_unavailable")
          : (schedulingEnabled ? "storefront.closed_choose_schedule" : "delivery.closed"))
        : data.lines?.some(line => !line.available) ? "storefront.cart_unavailable" :
          data.coupon?.status === "invalid" ? "storefront.invalid_coupon" : "")));
    updateButton();
  }

  function renderCart() {
    cartItems.replaceChildren();
    cart.lines.forEach((line, index) => {
      const product = productFor(line.product_id);
      const second = line.half ? productFor(line.half.product_id) : null;
      const variation = product?.variations.find(item => item.id === line.variation_id);
      const title = line.half
        ? "½ " + (product ? localized(product) : t("storefront.cart_unavailable_item")) +
          " + ½ " + (second ? localized(second) : t("storefront.cart_unavailable_item"))
        : (product ? localized(product) : t("storefront.cart_unavailable_item"));
      const row = document.createElement("div");
      row.className = "sf-cart-row";
      const label = document.createElement("span");
      label.textContent = line.quantity + " × " + title +
        (variation ? " · " + localized(variation) : "");
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "sf-btn-secondary";
      remove.textContent = t("commerce.action.remove");
      remove.addEventListener("click", () => {
        if (busy) return;
        cart.update(cart.lines.filter((_, itemIndex) => itemIndex !== index));
        cartChanged();
        renderCart();
        refreshQuote();
      });
      row.append(label, remove);
      cartItems.append(row);
    });
    if (!cart.lines.length) {
      const empty = document.createElement("p");
      empty.textContent = t("storefront.empty_cart");
      cartItems.append(empty);
    }
  }

  function quotePayload() {
    const { mode, catalogVersion } = configuration();
    const payload = {
      catalog_version: catalogVersion,
      fulfillment: mode,
      zone_id: mode === "delivery" ? zone.value || null : null,
      coupon_code: coupon.value.trim() || null,
      lines: cart.lines,
    };
    if (isScheduled() && scheduleTime?.value) {
      payload.scheduled_for = scheduleTime.value;
    }
    return payload;
  }

  /** Identity of what is being ordered. A republished catalog does not make it another order. */
  function orderIdentity(payload) {
    return JSON.stringify({ ...payload, catalog_version: undefined });
  }

  /** The order sent without an answer, while the customer is still asking for the same things. */
  function pendingAttempt(payload) {
    const attempt = memory.attempt;
    return attempt?.order === orderIdentity(payload) ? attempt : null;
  }

  /** After a reload, brings back the order whose answer never arrived, so it is sent again as it was. */
  function restoreAttempt() {
    const attempt = memory.attempt;
    if (!attempt) return;
    if (attempt.key !== cart.idempotencyKey) {
      memory.forgetAttempt();
      return;
    }
    chooseMode(attempt.quote_mode);
    for (const [name, value] of Object.entries(attempt.form)) {
      if (name === "when") {
        userChoseWhen = true;
        if (whenScheduled) whenScheduled.checked = value === "scheduled";
        if (whenAsap) whenAsap.checked = value !== "scheduled";
        continue;
      }
      if (name === "scheduled_for" && value) {
        restoredSlot = value;
        lastChosenSlot = value;
        hasChosenSlot = true;
      }
      if (name === "schedule_date" && value) {
        lastChosenDate = value;
      }
      const field = form.elements.namedItem(name);
      if (field?.type === "checkbox") field.checked = true;
      else if (field) field.value = value;
    }
    if (attempt.slot?.scheduled_for) {
      restoredSlot = attempt.slot.scheduled_for;
      lastChosenSlot = attempt.slot.scheduled_for;
      lastChosenDate = attempt.slot.local_date || lastChosenDate;
      hasChosenSlot = true;
      userChoseWhen = true;
      renderScheduleDates(restoredSlot, { pinnedSlot: attempt.slot });
    }
    updateScheduleVisibility();
    toggleChangeField();
  }

  function abortQuote() {
    quoteController?.abort();
    quoteController = undefined;
    quote = undefined;
    updateButton();
  }

  async function refreshQuote() {
    if (busy || section.hidden) return;
    abortQuote();
    const payload = quotePayload();
    const attempt = pendingAttempt(payload);
    if (attempt) {
      renderQuote(attempt.quote, online() ? "storefront.unconfirmed_send" : "storefront.offline");
      return;
    }
    renderQuote(null);
    if (!cart.lines.length) return;
    if (!online()) {
      setError("storefront.offline");
      return;
    }
    if (payload.fulfillment === "delivery" && !payload.zone_id) {
      setError("storefront.select_zone");
      return;
    }
    if (isScheduled() && !payload.scheduled_for) {
      const hasSlots = effectiveSlots().length > 0;
      setError(refusedSlotError || slotsErrorKey || (hasSlots ? "delivery.slot_unavailable" : "storefront.no_slots"));
      return;
    }
    const controller = new AbortController();
    quoteController = controller;
    try {
      const { response, body } = await request("/quotes", payload, { signal: controller.signal });
      if (controller.signal.aborted) return;
      if (response.ok && typeof body.open_now === "boolean") storeKnownClosed = !body.open_now;
      if (response.ok && !isScheduled() && body.open_now === false && schedulingEnabled && !userChoseWhen && whenScheduled) {
        whenScheduled.checked = true;
        if (whenAsap) whenAsap.checked = false;
        updateScheduleVisibility();
        loadSlots(lastChosenSlot, { keepMissingSelection: hasChosenSlot });
        return;
      }
      const repriced = body.catalog_version !== payload.catalog_version && response.ok;
      renderQuote(response.ok ? body : null, response.ok
        ? repriced ? "commerce.checkout_repriced" : ""
        : body.code || "error.internal");
    } catch {
      if (!controller.signal.aborted) setError(online() ? "error.internal" : "storefront.offline");
    }
  }

  function setMode() {
    const isDelivery = configuration().mode === "delivery";
    $id("sf-delivery-fields").hidden = !isDelivery;
    ["zone_id", "street", "number", "city", "uf"].forEach(name => {
      form.elements.namedItem(name).required = isDelivery;
    });
    if (isScheduled()) {
      const preferred = activePinnedSlot()?.scheduled_for || restoredSlot || scheduleTime?.value || lastChosenSlot;
      loadSlots(preferred, { keepMissingSelection: hasChosenSlot });
    } else {
      refreshQuote();
    }
  }

  function populateSelects() {
    const previousZone = zone.value;
    const previousPayment = payment.value;
    zone.replaceChildren(new Option(t("storefront.select_zone"), ""));
    data.zones.forEach(item => {
      zone.add(new Option(item.neighborhood + " — " + item.city + " · " + money(item.fee_centavos), item.id));
    });
    zone.value = previousZone;
    const methods = [
      ["cash", data.payments.accept_cash],
      ["card_on_delivery", data.payments.accept_card_on_delivery],
      ["pix_on_delivery", data.payments.accept_pix_on_delivery],
    ];
    payment.replaceChildren();
    methods.filter(([, accepted]) => accepted).forEach(([method]) => {
      payment.add(new Option(t("delivery.payment." + method), method));
    });
    if (previousPayment) payment.value = previousPayment;
    toggleChangeField();
  }

  function prefillAddress() {
    const saved = readLocal(addressKey, null);
    remember.checked = Boolean(saved);
    forget.hidden = !saved;
    if (!saved) return;
    if (data.zones.some(item => item.id === saved.zone_id)) zone.value = saved.zone_id;
    for (const name of ADDRESS_FIELDS) {
      if (typeof saved[name] === "string") form.elements.namedItem(name).value = saved[name];
    }
  }

  function removeAddress() {
    try {
      localStorage.removeItem(addressKey);
    } catch {
      // Storage can be blocked by browser settings.
    }
    forget.hidden = true;
  }

  function toggleChangeField() {
    $id("sf-change-field").hidden = payment.value !== "cash";
    $id("sf-pix-hint").hidden = payment.value !== "pix_on_delivery";
  }

  async function submit(event) {
    event.preventDefault();
    if (!quote || busy || !online() || mismatchedAttempt) return;
    if (isScheduled() && (!scheduleTime?.value || quote.scheduled_for !== scheduleTime.value)) {
      return;
    }
    const fields = new FormData(form);
    const value = name => String(fields.get(name) || "").trim();
    const change = payment.value === "cash" ? value("change_for") : "";
    const changeFor = parseCentavos(change);
    if (change && (changeFor === null || changeFor < quote.total_centavos)) {
      setError("commerce.invalid_cash_change");
      return;
    }
    const payload = quotePayload();
    const pending = pendingAttempt(payload);
    const chosenSlot = isScheduled() && scheduleTime?.value
      ? (effectiveSlots(activePinnedSlot()).find(slot => slot.scheduled_for === scheduleTime.value) || {
        scheduled_for: scheduleTime.value,
        local_date: scheduleDate?.value || "",
        local_time: Array.from(scheduleTime.options || []).find(opt => opt.value === scheduleTime.value)?.text || "",
      })
      : null;
    // A send without an answer goes again with its own key and prices. The form is read again: with
    // the same details the server repeats its answer, and a correction is never dropped in silence.
    const attempt = {
      key: pending?.key ?? cart.idempotencyKey,
      order: orderIdentity(payload),
      quote,
      quote_mode: payload.fulfillment,
      form: Object.fromEntries(fields),
      ...(chosenSlot ? { slot: chosenSlot } : {}),
    };
    payload.catalog_version = quote.catalog_version;
    payload.expected_total_centavos = quote.total_centavos;
    payload.expected_totals = Object.fromEntries(TOTAL_FIELDS.map(key => [key, quote[key]]));
    payload.customer = { name: value("customer_name"), phone: value("customer_phone") };
    payload.address = payload.fulfillment === "delivery" ? {
      neighborhood_zone_id: payload.zone_id,
      ...Object.fromEntries(ADDRESS_FIELDS.map(key => [key, value(key)])),
    } : null;
    payload.payment = { method: payment.value, change_for_centavos: changeFor };
    payload.note = value("note") || null;
    payload.website = value("website");
    payload.loyalty_opt_in = Boolean(loyaltyWrap && !loyaltyWrap.hidden && loyaltyCheck.checked);

    const triggeredFrom = document.activeElement;
    busy = true;
    cart.persist();
    memory.saveAttempt(attempt);
    setError("");
    updateButton();
    const headers = { "Idempotency-Key": attempt.key };
    const result = await request("/orders", payload, { headers }).catch(() => null);
    busy = false;
    updateButton();

    if (!result || result.response.status >= 500) {
      setError("storefront.unconfirmed_send");
    } else {
      const { response, body } = result;
      // The rate limit answers before the server looks at the key, so it says nothing about an
      // earlier send.
      if (response.status !== 429 || !pending) memory.forgetAttempt();
      if (response.status === 201) {
        if (remember.checked && payload.address) {
          writeLocal(addressKey, {
            zone_id: payload.zone_id,
            ...Object.fromEntries(ADDRESS_FIELDS.map(key => [key, payload.address[key]])),
          });
        }
        dropCoupon();
        refusedSlotError = "";
        missingSlotPrompt = false;
        hasChosenSlot = false;
        lastChosenSlot = "";
        lastChosenDate = "";
        userChoseWhen = false;
        form.reset();
        coupon.value = memory.coupon;
        prefillAddress();
        updateScheduleVisibility();
        toggleChangeField();
        abortQuote();
        cart.update([]);
        cartChanged();
        complete(body);
        return;
      }
      if (response.status === 409 && body.quote) {
        cart.renewKey();
        const invalidCoupon = body.quote.coupon?.status === "invalid";
        if (invalidCoupon) dropCoupon();
        renderQuote(body.quote, invalidCoupon ? "storefront.invalid_coupon" : "commerce.checkout_repriced");
      } else if (body.code === "commerce.idempotency_mismatch") {
        mismatchedAttempt = true;
        mismatchNotice.hidden = false;
        updateButton();
        $id("sf-prepare-new-attempt").focus();
        return;
      } else {
        setError(body.code || "storefront.unconfirmed_send");
        if (body.code === "delivery.slot_unavailable") {
          refusedSlotError = "delivery.slot_unavailable";
          hasChosenSlot = true;
          lastChosenSlot = scheduleTime?.value || lastChosenSlot;
          lastChosenDate = scheduleDate?.value || lastChosenDate;
          loadSlots(lastChosenSlot, { keepMissingSelection: true });
        }
      }
    }
    if (form.contains(triggeredFrom) && document.activeElement === document.body) {
      const target = triggeredFrom.matches(":disabled") ? error : triggeredFrom;
      target.focus({ preventScroll: true });
    }
  }

  form.addEventListener("submit", submit);
  $id("sf-prepare-new-attempt").addEventListener("click", () => {
    if (!mismatchedAttempt || busy) return;
    cart.renewKey();
    mismatchedAttempt = false;
    mismatchNotice.hidden = true;
    refreshQuote();
  });
  zone.addEventListener("change", () => {
    const selected = data.zones.find(item => item.id === zone.value);
    if (selected) {
      form.elements.namedItem("city").value = selected.city;
    }
    refreshQuote();
  });
  payment.addEventListener("change", toggleChangeField);
  whenAsap?.addEventListener("change", () => {
    userChoseWhen = true;
    refusedSlotError = "";
    missingSlotPrompt = false;
    updateScheduleVisibility();
    refreshQuote();
  });
  whenScheduled?.addEventListener("change", () => {
    userChoseWhen = true;
    updateScheduleVisibility();
    abortQuote();
    renderQuote(null);
    loadSlots(activePinnedSlot()?.scheduled_for || lastChosenSlot || scheduleTime?.value || "", {
      keepMissingSelection: hasChosenSlot,
    });
  });
  scheduleDate?.addEventListener("change", () => {
    lastChosenDate = scheduleDate.value;
    refusedSlotError = "";
    renderScheduleTimes(lastChosenSlot, { keepMissingSelection: false });
    if (scheduleTime?.value) {
      lastChosenSlot = scheduleTime.value;
      refreshQuote();
    } else {
      abortQuote();
      renderQuote(null);
    }
  });
  scheduleTime?.addEventListener("change", () => {
    if (scheduleTime.value) {
      hasChosenSlot = true;
      lastChosenSlot = scheduleTime.value;
      lastChosenDate = scheduleDate?.value || lastChosenDate;
      refusedSlotError = "";
      missingSlotPrompt = false;
      slotsErrorKey = "";
      refreshQuote();
    } else {
      hasChosenSlot = true;
      lastChosenSlot = "";
      abortQuote();
      renderQuote(null);
      updateButton();
    }
  });
  remember.addEventListener("change", () => {
    if (!remember.checked) removeAddress();
  });
  forget.addEventListener("click", () => {
    removeAddress();
    remember.checked = false;
    zone.value = "";
    for (const name of ADDRESS_FIELDS) form.elements.namedItem(name).value = "";
    refreshQuote();
  });
  coupon.addEventListener("input", () => {
    if (!coupon.value.trim()) forgetCoupon();
    abortQuote();
    renderQuote(null);
  });
  function applyCoupon() {
    // Only a code from the loyalty card is remembered. Another code takes its place.
    if (coupon.value.trim().toUpperCase() !== memory.coupon) forgetCoupon();
    refreshQuote();
  }
  coupon.addEventListener("change", applyCoupon);
  $id("sf-apply-coupon").addEventListener("click", applyCoupon);

  /** The loyalty card opens the store with `#cupom=CODE`. The fragment never reaches the server. */
  function readCouponHash() {
    const code = new URLSearchParams(location.hash.slice(1)).get("cupom");
    if (!code || !memory.saveCoupon(code)) return;
    coupon.value = memory.coupon;
    history.replaceState(null, "", location.pathname + location.search);
    renderCouponBanner();
    refreshQuote();
  }
  coupon.value = memory.coupon;
  readCouponHash();
  window.addEventListener("hashchange", readCouponHash);

  return {
    get busy() { return busy; },
    open() {
      updateScheduleVisibility();
      renderCart();
      if (isScheduled()) {
        const preferred = activePinnedSlot()?.scheduled_for || restoredSlot || scheduleTime?.value || lastChosenSlot;
        restoredSlot = "";
        loadSlots(preferred, { keepMissingSelection: hasChosenSlot });
      } else {
        refreshQuote();
      }
    },
    setMode,
    refreshQuote,
    reconnect() {
      if (isScheduled() && (slotsErrorKey || !effectiveSlots().length)) {
        loadSlots(activePinnedSlot()?.scheduled_for || scheduleTime?.value || lastChosenSlot, {
          keepMissingSelection: hasChosenSlot,
        });
      } else {
        refreshQuote();
      }
    },
    localize() {
      const previousError = errorKey;
      const visibleQuote = quote;
      populateSelects();
      updateScheduleVisibility();
      renderCouponBanner();
      if (!initializedAddress) {
        initializedAddress = true;
        prefillAddress();
        restoreAttempt();
      }
      if (!section.hidden) {
        if (missingSlotPrompt && scheduleTime?.options?.[0]?.value === "") {
          scheduleTime.options[0].text = t("storefront.choose_slot");
        }
        renderCart();
        renderQuote(visibleQuote, previousError);
      }
    },
  };
}
