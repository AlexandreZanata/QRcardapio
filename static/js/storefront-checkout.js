const ADDRESS_FIELDS = ["street", "number", "complement", "city", "uf", "cep", "reference"];
const TOTAL_FIELDS = ["items_subtotal_centavos", "discount_centavos", "delivery_fee_centavos", "total_centavos"];
const WEEKDAY_KEYS = [
  "delivery.coupons.wd_mon",
  "delivery.coupons.wd_tue",
  "delivery.coupons.wd_wed",
  "delivery.coupons.wd_thu",
  "delivery.coupons.wd_fri",
  "delivery.coupons.wd_sat",
  "delivery.coupons.wd_sun",
];

function pad2(value) {
  return String(value).padStart(2, "0");
}

function formatHour(minute, currentLocale) {
  const h = Math.floor(minute / 60);
  const m = minute % 60;
  if (currentLocale === "pt-BR") return m === 0 ? `${h}h` : `${h}h${pad2(m)}`;
  return `${pad2(h)}:${pad2(m)}`;
}

export function formatCouponSchedule(schedule, currentLocale, textOr = key => key) {
  if (!schedule || !Number.isSafeInteger(schedule.weekdays_mask)) return "";
  const mask = schedule.weekdays_mask;
  const parts = [];
  if (mask !== 127) {
    const names = WEEKDAY_KEYS.map((key, idx) => {
      const label = textOr(key, ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"][idx]);
      return currentLocale === "en" ? label : label.toLowerCase();
    });
    const toWord = currentLocale === "en" ? "to" : "a";
    const runs = [];
    for (let i = 0; i < 7; i += 1) {
      if ((mask & (1 << i)) === 0) continue;
      const start = i;
      while (i + 1 < 7 && (mask & (1 << (i + 1))) !== 0) i += 1;
      if (i - start >= 2) runs.push(`${names[start]} ${toWord} ${names[i]}`);
      else if (i > start) runs.push(`${names[start]}, ${names[i]}`);
      else runs.push(names[start]);
    }
    const joined = runs.join(", ");
    if (joined) parts.push(joined[0].toUpperCase() + joined.slice(1));
  }
  if (Number.isSafeInteger(schedule.start_minute) && Number.isSafeInteger(schedule.end_minute)) {
    const sep = currentLocale === "pt-BR" ? " às " : currentLocale === "en" ? " to " : " a ";
    parts.push(formatHour(schedule.start_minute, currentLocale) + sep + formatHour(schedule.end_minute, currentLocale));
  }
  return parts.join(", ");
}

function parseCentavos(value) {
  if (!value) return null;
  const match = /^(\d{1,9})(?:[,.](\d{1,2}))?$/.exec(value);
  if (!match) return null;
  return Number(match[1]) * 100 + Number((match[2] ?? "").padEnd(2, "0"));
}

export function setupCheckout({
  data, $id, t, textOr = key => t(key), locale, money, localized, productFor, cart, request, configuration,
  chooseMode, online, complete, cartChanged, memory, readLocal, writeLocal, createSchedule,
}) {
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
  // A store published before these lines keeps the message at the end of the form.
  const couponError = $id("sf-coupon-feedback");
  const couponApplied = $id("sf-coupon-applied");
  const loyaltyWrap = $id("sf-loyalty-opt-in");
  const loyaltyCheck = $id("sf-loyalty-opt-in-input");
  const refBanner = $id("sf-referral-banner");
  const refHint = $id("sf-referral-hint");
  const mismatchNotice = $id("sf-idempotency-warning");
  const remember = $id("sf-remember-address");
  const forget = $id("sf-forget-address");
  const addressKey = "qrc:customer:" + data.establishment_id;
  let initializedAddress = false;
  let quote;
  let lastQuote;
  let quoteController;
  let busy = false;
  let mismatchedAttempt = false;
  let errorKey = "";
  let errorCoupon = null;

  function activePinnedSlot() {
    const attempt = memory.attempt;
    if (attempt && attempt.key === cart.idempotencyKey && attempt.slot?.scheduled_for) {
      return attempt.slot;
    }
    return null;
  }

  function abortQuote() {
    quoteController?.abort();
    quoteController = undefined;
    quote = undefined;
    updateButton();
  }

  const schedule = createSchedule({
    data, $id, t, locale, request, configuration, online,
    getPinnedSlot: activePinnedSlot,
    onBeforeLoad: () => { abortQuote(); renderQuote(null); },
    onLoaded: () => { if (schedule.isScheduled() || !section.hidden) refreshQuote(); },
    onSelectionChanged: () => refreshQuote(),
    onSelectionCleared: () => { abortQuote(); renderQuote(null); },
  });

  // A store published before the loyalty checkout has no banner and no opt-in until it is published again.
  function renderCouponBanner() {
    if (!couponBanner) return;
    const saved = memory.coupon;
    couponBanner.hidden = !saved;
    couponBanner.textContent = saved ? t("storefront.coupon_loaded").replace("{code}", saved) : "";
  }

  function renderReferral(q = lastQuote) {
    const code = memory.referral;
    const show = Boolean(code && (!q || q.referral_active));
    const min = q?.referral_min_order_centavos;
    const fmt = (base, minKey) => min > 0 ? textOr(minKey, "").replace("{amount}", money(min)) : textOr(base, "");
    if (refBanner) {
      const msg = show ? fmt("storefront.referral_banner", "storefront.referral_banner_min") : "";
      refBanner.hidden = !msg;
      refBanner.textContent = msg;
    }
    if (refHint) {
      const msg = show && q?.referral_active ? fmt("storefront.referral_hint", "storefront.referral_hint_min") : "";
      refHint.hidden = !msg;
      refHint.textContent = msg;
    }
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

  function setError(key, couponForSchedule = null) {
    errorKey = key;
    errorCoupon = key === "storefront.invalid_coupon" ? couponForSchedule : null;
    const detail = errorCoupon ? couponScheduleDetail(errorCoupon) : "";
    error.hidden = !key;
    error.dataset.i18n = detail ? "" : key;
    if (detail) {
      error.textContent = detail;
      return;
    }
    error.textContent = key === "storefront.choose_zone"
      ? textOr(key, t("storefront.select_zone"))
      : key ? t(key) : "";
  }

  function couponScheduleDetail(couponResult) {
    if (couponResult?.reason !== "schedule" || !couponResult?.schedule) return "";
    const label = formatCouponSchedule(couponResult.schedule, locale(), textOr);
    if (!label) return "";
    const tpl = textOr("storefront.coupon_schedule_only", "");
    return tpl ? tpl.replace("{schedule}", label) : "";
  }

  /** Says beside the code field whether it was accepted. */
  function renderCouponResult(result) {
    if (!couponError || !couponApplied) return;
    let refused = "";
    if (result?.status === "invalid") refused = couponScheduleDetail(result) || t("storefront.invalid_coupon");
    couponError.textContent = refused;
    couponError.hidden = !refused;
    let accepted = "";
    if (result?.status === "applied") {
      accepted = result.free_delivery
        ? textOr("storefront.coupon_applied_free", "")
        : textOr("storefront.coupon_applied", "").replace("{amount}", money(result.discount));
    }
    couponApplied.textContent = accepted;
    couponApplied.hidden = !accepted;
  }

  function updateButton() {
    place.disabled = !quote || !online() || busy || mismatchedAttempt;
    form.inert = busy;
  }

  function renderQuote(quoteData, failure = "") {
    if (quoteData && typeof quoteData.open_now === "boolean") {
      schedule.setStoreKnownClosed(!quoteData.open_now);
    }
    const selectedSlot = schedule.selectedSlot();
    const schedulingOk = schedule.isScheduled()
      ? Boolean(selectedSlot && quoteData?.scheduled_for === selectedSlot)
      : Boolean(quoteData?.open_now);
    const valid = quoteData && schedulingOk && quoteData.lines?.every(line => line.available) &&
      !quoteData.issues?.length && TOTAL_FIELDS.every(key => Number.isSafeInteger(quoteData[key]));
    quote = valid ? quoteData : undefined;
    box.replaceChildren();
    if (quoteData && Number.isSafeInteger(quoteData.total_centavos)) {
      TOTAL_FIELDS.forEach((key, index) => {
        if (key === "discount_centavos" && quoteData[key] === 0) return;
        const row = document.createElement("div");
        row.className = "sf-cart-row";
        const label = document.createElement("span");
        label.textContent = t("storefront.quote_" + key.replace("_centavos", ""));
        const value = document.createElement(index === 3 ? "strong" : "span");
        value.textContent = money(quoteData[key]);
        row.append(label, value);
        box.append(row);
      });
      if (quoteData.coupon?.status === "applied") {
        if (quoteData.coupon.free_delivery) {
          const note = document.createElement("p");
          note.className = "sf-payment-hint";
          note.textContent = textOr("delivery.coupons.rule_free_delivery", "");
          if (note.textContent) box.append(note);
        }
        if (quoteData.coupon.first_order_only) {
          const note = document.createElement("p");
          note.className = "sf-payment-hint";
          note.textContent = textOr("storefront.coupon_first_order_note", "");
          if (note.textContent) box.append(note);
        }
      }
    }
    box.hidden = !box.childElementCount;
    if (quoteData && loyaltyWrap) {
      loyaltyWrap.hidden = !quoteData.loyalty_program_active;
      if (loyaltyWrap.hidden) loyaltyCheck.checked = false;
    }
    if (quoteData) lastQuote = quoteData;
    renderReferral(quoteData || lastQuote);
    schedule.renderNote();
    const closedKey = schedule.enabled && !schedule.emptyConfirmed()
      ? "storefront.closed_choose_schedule"
      : "delivery.closed";
    const missingSlotKey = schedule.errorKey() ||
      (schedule.hasSlots() ? "storefront.choose_slot" : schedule.emptyConfirmed() ? "storefront.no_slots" : "");
    const chosenKey = failure || (!quoteData ? "" :
      quoteData.issues?.[0] || (!schedulingOk
        ? (schedule.isScheduled() ? missingSlotKey : closedKey)
        : quoteData.lines?.some(line => !line.available) ? "storefront.cart_unavailable" :
          quoteData.coupon?.status === "invalid" ? "storefront.invalid_coupon" : ""));
    const couponForSchedule = chosenKey === "storefront.invalid_coupon" && quoteData?.coupon?.status === "invalid"
      ? quoteData.coupon
      : null;
    renderCouponResult(quoteData?.coupon
      ? { ...quoteData.coupon, discount: quoteData.discount_centavos }
      : null);
    // The message is already beside the code; after an order is refused it also stays by the button.
    const shownAtField = couponError && !failure && chosenKey === "storefront.invalid_coupon";
    setError(shownAtField ? "" : chosenKey, couponForSchedule);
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
    const selectedSlot = schedule.selectedSlot();
    if (selectedSlot) payload.scheduled_for = selectedSlot;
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
      if (name === "when" || name === "scheduled_for" || name === "schedule_date") continue;
      const field = form.elements.namedItem(name);
      if (field?.type === "checkbox") field.checked = true;
      else if (field) field.value = value;
    }
    schedule.restoreAttempt(attempt);
    toggleChangeField();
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
      setError("storefront.choose_zone");
      return;
    }
    if (schedule.isScheduled() && !payload.scheduled_for) {
      setError(schedule.errorKey() || (schedule.hasSlots() ? "storefront.choose_slot" : schedule.emptyConfirmed() ? "storefront.no_slots" : ""));
      return;
    }
    const controller = new AbortController();
    quoteController = controller;
    try {
      const { response, body } = await request("/quotes", payload, { signal: controller.signal });
      if (controller.signal.aborted) return;
      if (response.ok && typeof body.open_now === "boolean") {
        schedule.setStoreKnownClosed(!body.open_now);
      }
      if (response.ok && !schedule.isScheduled() && body.open_now === false) {
        const outcome = schedule.tryAutoSwitchClosed();
        if (outcome === "loading") return;
        if (outcome === "switched") {
          refreshQuote();
          return;
        }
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
    if (!schedule.onModeChange(section.hidden)) refreshQuote();
  }

  function populateSelects() {
    const previousZone = zone.value;
    const previousPayment = payment.value;
    zone.replaceChildren(new Option(textOr("storefront.choose_zone", t("storefront.select_zone")), ""));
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
    const selectedSlot = schedule.selectedSlot();
    if (schedule.isScheduled() && (!selectedSlot || quote.scheduled_for !== selectedSlot)) return;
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
    const chosenSlot = schedule.captureForSubmit();
    const loyaltyOn = Boolean(loyaltyWrap && !loyaltyWrap.hidden && loyaltyCheck.checked);
    // An attempt sent without the opt-in had no code to repeat.
    const refCode = (loyaltyOn && (pending?.form.loyalty_opt_in ? pending.ref : memory.referral)) || null;
    // A send without an answer goes again with its own key and prices. The form is read again: with
    // the same details the server repeats its answer, and a correction is never dropped in silence.
    const attempt = {
      key: pending?.key ?? cart.idempotencyKey,
      order: orderIdentity(payload),
      quote,
      quote_mode: payload.fulfillment,
      form: Object.fromEntries(fields),
      ...(refCode ? { ref: refCode } : {}),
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
    payload.loyalty_opt_in = loyaltyOn;
    if (refCode) payload.referral_code = refCode;

    const triggeredFrom = document.activeElement;
    schedule.abort();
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
        memory.forgetReferral?.();
        renderReferral();
        form.reset();
        coupon.value = memory.coupon;
        prefillAddress();
        schedule.reset();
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
        const selectedSlot = schedule.selectedSlot();
        const schedulingOk = schedule.isScheduled()
          ? Boolean(selectedSlot && body.quote.scheduled_for === selectedSlot)
          : Boolean(body.quote.open_now);
        const hasOtherIssue = Boolean(
          body.quote.issues?.length ||
          !schedulingOk ||
          body.quote.lines?.some(line => !line.available)
        );
        renderQuote(
          body.quote,
          invalidCoupon ? (hasOtherIssue ? "" : "storefront.invalid_coupon") : "commerce.checkout_repriced",
        );
      } else if (body.code === "commerce.idempotency_mismatch") {
        mismatchedAttempt = true;
        mismatchNotice.hidden = false;
        updateButton();
        $id("sf-prepare-new-attempt").focus();
        return;
      } else {
        setError(body.code || "storefront.unconfirmed_send");
        if (body.code === "delivery.slot_unavailable") schedule.markRefused();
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
    if (selected) form.elements.namedItem("city").value = selected.city;
    refreshQuote();
  });
  payment.addEventListener("change", toggleChangeField);
  schedule.bindEvents();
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
  coupon.addEventListener("blur", () => {
    if (!quote && !quoteController) refreshQuote();
  });
  function applyCoupon() {
    // Only a code from the loyalty card is remembered. Another code takes its place.
    if (coupon.value.trim().toUpperCase() !== memory.coupon) forgetCoupon();
    refreshQuote();
  }
  coupon.addEventListener("change", applyCoupon);
  $id("sf-apply-coupon").addEventListener("click", applyCoupon);

  /** Reads `#cupom=` and `#indica=` once; the fragment never reaches the server. */
  function readHash() {
    const params = new URLSearchParams(location.hash.slice(1));
    const code = params.get("cupom");
    const ref = params.get("indica");
    const savedCoupon = code && memory.saveCoupon(code);
    const savedRef = ref && memory.saveReferral?.(ref);
    if (!savedCoupon && !savedRef) return;
    history.replaceState(null, "", location.pathname + location.search);
    if (savedCoupon) {
      coupon.value = memory.coupon;
      renderCouponBanner();
      refreshQuote();
    }
    if (savedRef) renderReferral();
  }
  coupon.value = memory.coupon;
  readHash();
  renderReferral();
  window.addEventListener("hashchange", readHash);

  return {
    get busy() { return busy; },
    open() {
      renderCart();
      if (!schedule.onOpen()) refreshQuote();
    },
    setMode,
    refreshQuote,
    reconnect() {
      if (busy) return;
      if (!schedule.reconnect()) refreshQuote();
    },
    localize() {
      const previousError = errorKey;
      const previousCoupon = errorCoupon;
      const visibleQuote = quote;
      populateSelects();
      schedule.refreshLabels();
      renderCouponBanner();
      renderReferral();
      if (!initializedAddress) {
        initializedAddress = true;
        prefillAddress();
        restoreAttempt();
      }
      if (!section.hidden) {
        renderCart();
        renderQuote(visibleQuote, previousError);
        if (previousError === "storefront.invalid_coupon" && previousCoupon) {
          setError(previousError, previousCoupon);
        }
      }
    },
  };
}
