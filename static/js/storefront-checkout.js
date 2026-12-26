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
  const mismatchNotice = $id("sf-idempotency-warning");
  const remember = $id("sf-remember-address");
  const forget = $id("sf-forget-address");
  const addressKey = "qrc:customer:" + data.establishment_id;
  let initializedAddress = false;
  let quote;
  let quoteController;
  let busy = false;
  let mismatchedAttempt = false;
  let errorKey = "";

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
    const valid = data && data.open_now && data.lines?.every(line => line.available) &&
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
    setError(failure || (!data ? "" :
      data.issues?.[0] || (!data.open_now ? "delivery.closed" :
        data.lines?.some(line => !line.available) ? "storefront.cart_unavailable" :
          data.coupon?.status === "invalid" ? "storefront.invalid_coupon" : "")));
    updateButton();
  }

  function renderCart() {
    cartItems.replaceChildren();
    cart.lines.forEach((line, index) => {
      const product = productFor(line.product_id);
      const variation = product?.variations.find(item => item.id === line.variation_id);
      const row = document.createElement("div");
      row.className = "sf-cart-row";
      const label = document.createElement("span");
      label.textContent = line.quantity + " × " +
        (product ? localized(product) : t("storefront.cart_unavailable_item")) +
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
    return {
      catalog_version: catalogVersion,
      fulfillment: mode,
      zone_id: mode === "delivery" ? zone.value || null : null,
      coupon_code: coupon.value.trim() || null,
      lines: cart.lines,
    };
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
      const field = form.elements.namedItem(name);
      if (field?.type === "checkbox") field.checked = true;
      else if (field) field.value = value;
    }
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
    const controller = new AbortController();
    quoteController = controller;
    try {
      const { response, body } = await request("/quotes", payload, { signal: controller.signal });
      if (controller.signal.aborted) return;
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
    refreshQuote();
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
    // A send without an answer goes again with its own key and prices. The form is read again: with
    // the same details the server repeats its answer, and a correction is never dropped in silence.
    const attempt = {
      key: pending?.key ?? cart.idempotencyKey,
      order: orderIdentity(payload),
      quote,
      quote_mode: payload.fulfillment,
      form: Object.fromEntries(fields),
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
        form.reset();
        coupon.value = memory.coupon;
        prefillAddress();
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
      renderCart();
      refreshQuote();
    },
    setMode,
    refreshQuote,
    localize() {
      const previousError = errorKey;
      const visibleQuote = quote;
      populateSelects();
      renderCouponBanner();
      if (!initializedAddress) {
        initializedAddress = true;
        prefillAddress();
        restoreAttempt();
      }
      if (!section.hidden) {
        renderCart();
        renderQuote(visibleQuote, previousError);
      }
    },
  };
}
