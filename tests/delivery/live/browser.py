"""Exercise the isolated QR Delivery fixture with Playwright and Chromium."""

import json
import os
import re
import sys
from urllib.parse import urlsplit

from playwright.sync_api import expect, sync_playwright


TIMEOUT = 8_000
CUSTOMER_NAME = "Cliente Sintético Chromium"
CUSTOMER_PHONE = "+12025550141"
ORDER_CENTER = "/dashboard/delivery/orders"
EXPECTED_TOTAL = 2_125


def fixture_input():
    fixture = json.load(sys.stdin)
    origin = fixture["origin"]
    parsed = urlsplit(origin)
    assert parsed.hostname == "127.0.0.1" and parsed.port
    assert origin == f"http://127.0.0.1:{parsed.port}", "expected an isolated HTTP origin"
    first, second = fixture["storefronts"]
    assert first != second
    for path in (first, second):
        assert re.fullmatch(r"/s/[a-z0-9]+(?:-[a-z0-9]+)*/", path), "invalid fixture path"
    return origin, first, second, fixture["owner_session"]


def activate(page, control, key="Enter"):
    expect(control).to_be_visible(timeout=TIMEOUT)
    expect(control).to_be_enabled(timeout=TIMEOUT)
    control.focus()
    expect(control).to_be_focused(timeout=TIMEOUT)
    page.keyboard.press(key)


def open_storefront(context, origin, path, *, offline=False):
    page = context.new_page()
    page.set_default_timeout(TIMEOUT)
    response = page.goto(origin + path, wait_until="domcontentloaded")
    assert response and response.ok, f"storefront navigation failed: {path}"
    if offline:
        assert response.from_service_worker, f"offline navigation did not use the worker: {path}"
        assert page.evaluate("!navigator.onLine"), "Chromium must be offline for this step"
        expect(page.locator("#sf-status-banner")).to_be_visible(timeout=TIMEOUT)
    page.wait_for_function(
        "script => navigator.serviceWorker.controller?.scriptURL === script",
        arg=origin + path + "sw.js",
    )
    expect(page.locator("[data-sf-open-product]").first).to_be_enabled(timeout=TIMEOUT)
    return page


def add_item(page, *, touch=False):
    product = page.locator("[data-sf-open-product]").first
    if touch:
        product.tap()
    else:
        activate(page, product)
    dialog = page.locator("#sf-product-modal")
    expect(dialog).to_be_visible(timeout=TIMEOUT)
    expect(dialog.locator("input[name=variation]:checked")).to_have_count(1, timeout=TIMEOUT)
    option = dialog.locator("input[type=number][data-option-id]").first
    activate(page, option, "ArrowUp")
    expect(option).to_have_value("1", timeout=TIMEOUT)
    activate(page, dialog.locator("#sf-modal-confirm"))
    expect(dialog).to_be_hidden(timeout=TIMEOUT)


def expect_cart(page, quantity):
    if quantity:
        label = "1 item" if quantity == 1 else f"{quantity} itens"
        expect(page.locator("#sf-cart-summary")).to_have_text(label, timeout=TIMEOUT)
        expect(page.locator("#sf-cart-bar")).to_be_visible(timeout=TIMEOUT)
    else:
        expect(page.locator("#sf-cart-bar")).to_be_hidden(timeout=TIMEOUT)


def storefront_data(page):
    return json.loads(page.locator("#qr-storefront-data").text_content())


def response_for(path, method):
    return lambda response: (
        urlsplit(response.url).path == path and response.request.method == method
    )


def staff_context(browser, origin, session):
    context = browser.new_context(locale="pt-BR")
    context.add_cookies([
        {"name": "qr_session", "value": session, "url": origin, "httpOnly": True}
    ])
    return context


def republish(browser, origin, session):
    with staff_context(browser, origin, session) as staff:
        page = staff.new_page()
        page.set_default_timeout(TIMEOUT)
        path = "/dashboard/delivery/settings"
        response = page.goto(origin + path, wait_until="domcontentloaded")
        assert response and response.ok and urlsplit(page.url).path == path
        publish = "/dashboard/delivery/publish"
        with page.expect_response(response_for(publish, "POST")) as publication:
            activate(page, page.locator(f"form[action='{publish}'] button[type=submit]"))
        assert publication.value.status == 303


def update_worker(page, before, other):
    # The index below originated from the old worker while the fixture was offline.
    # An explicit update now brings the latest generation in from the real server.
    prefix = "qrc-s-" + before["establishment_id"] + "-v"
    old = f"{prefix}{before['storefront_version']}-"
    new = f"{prefix}{before['storefront_version'] + 1}-"
    untouched = f"qrc-s-{other['establishment_id']}-v{other['storefront_version']}-"
    page.evaluate("""async ([old, next, untouched, timeout]) => {
        const registration = await navigator.serviceWorker.getRegistration();
        await registration.update();
        const deadline = performance.now() + timeout;
        do {
            const names = await caches.keys();
            const active = registration.active;
            if (active?.state === 'activated' && navigator.serviceWorker.controller === active &&
                !names.some(name => name.startsWith(old)) &&
                names.some(name => name.startsWith(next)) &&
                names.some(name => name.startsWith(untouched))) return;
            await new Promise(resolve => setTimeout(resolve, 25));
        } while (performance.now() < deadline);
        throw new Error('Republished storefront worker did not replace its cache: ' +
            JSON.stringify(await caches.keys()));
    }""", [old, new, untouched, TIMEOUT])


def submit_pickup(context, page, api):
    pickup = page.locator("[data-sf-mode=pickup]")
    activate(page, pickup)
    expect(pickup).to_have_attribute("aria-pressed", "true", timeout=TIMEOUT)
    activate(page, page.locator("#sf-open-checkout"))
    expect(page.locator("#sf-checkout-section")).to_be_focused(timeout=TIMEOUT)
    expect(page.locator("#sf-delivery-fields")).to_be_hidden(timeout=TIMEOUT)
    submit = page.locator("#sf-place-order-btn")
    expect(submit).to_be_disabled(timeout=TIMEOUT)

    with page.expect_response(response_for(api + "/quotes", "POST")) as quote_response:
        context.set_offline(False)
    quote = quote_response.value
    assert quote.ok and quote.json()["total_centavos"] == EXPECTED_TOTAL
    expect(page.locator("#sf-quote-box strong")).to_have_text("R$ 21,25", timeout=TIMEOUT)
    expect(submit).to_be_enabled(timeout=TIMEOUT)

    page.keyboard.press("Tab")
    expect(page.locator("#sf-back-to-menu")).to_be_focused(timeout=TIMEOUT)
    page.keyboard.press("Tab")
    expect(page.locator("#sf-cart-items button")).to_be_focused(timeout=TIMEOUT)
    page.keyboard.press("Tab")
    expect(page.locator("input[name=customer_name]")).to_be_focused(timeout=TIMEOUT)
    page.keyboard.insert_text(CUSTOMER_NAME)
    page.keyboard.press("Tab")
    expect(page.locator("input[name=customer_phone]")).to_be_focused(timeout=TIMEOUT)
    page.keyboard.insert_text(CUSTOMER_PHONE)

    orders_path = api + "/orders"
    held_requests = []
    page.route("**" + orders_path, lambda route: held_requests.append(route), times=1)
    with page.expect_request(lambda request: (
        urlsplit(request.url).path == orders_path and request.method == "POST"
    )):
        activate(page, submit)
    page.wait_for_function("""() => document.querySelector('#sf-checkout-form').inert
        && document.activeElement === document.body""")
    assert len(held_requests) == 1
    failed_attempt = held_requests[0]
    key = failed_attempt.request.header_value("idempotency-key")
    assert key
    failed_attempt.abort("failed")
    expect(page.locator("#sf-checkout-error")).to_contain_text(
        "O envio não foi confirmado.", timeout=TIMEOUT
    )
    expect(submit).to_be_enabled(timeout=TIMEOUT)
    expect(submit).to_be_focused(timeout=TIMEOUT)
    with page.expect_response(response_for(orders_path, "POST")) as order_response:
        page.keyboard.press("Enter")
    placed = order_response.value
    assert placed.status == 201, f"checkout returned HTTP {placed.status}"
    assert placed.request.header_value("idempotency-key") == key
    receipt = placed.json()
    order_id = receipt["order_id"]
    assert re.fullmatch(r"[a-f0-9]{32}", order_id)
    assert receipt["tracking_path"] == f"{api}/orders/{order_id}"
    expect(page.locator("#sf-track-title")).to_contain_text("Aguardando aceite", timeout=TIMEOUT)
    expect(page.locator("#sf-tracking-section")).to_be_focused(timeout=TIMEOUT)
    assert CUSTOMER_NAME not in page.locator("#sf-track-body").inner_text()
    assert CUSTOMER_PHONE not in page.locator("#sf-track-body").inner_text()
    return order_id, receipt["tracking_path"]


def accept_order(browser, origin, session, order_id):
    with staff_context(browser, origin, session) as staff:
        page = staff.new_page()
        page.set_default_timeout(TIMEOUT)
        response = page.goto(origin + ORDER_CENTER, wait_until="domcontentloaded")
        assert response and response.ok and urlsplit(page.url).path == ORDER_CENTER
        card = page.locator("[data-order-id]").filter(has_text=order_id)
        expect(card).to_have_attribute("data-order-state", "placed", timeout=TIMEOUT)
        path = f"{ORDER_CENTER}/{card.get_attribute('data-order-id')}/transition"
        with page.expect_response(response_for(path, "POST")) as transition:
            activate(page, card.locator("[data-i18n='delivery.orders.accept']"))
        assert transition.value.status == 303
        expect(card).to_have_attribute("data-order-state", "accepted", timeout=TIMEOUT)


def exercise(browser, origin, first, second, session):
    consumer = browser.new_context(
        viewport={"width": 390, "height": 844},
        device_scale_factor=2,
        is_mobile=True,
        has_touch=True,
        locale="pt-BR",
    )
    try:
        a = open_storefront(consumer, origin, first)
        assert a.evaluate("navigator.maxTouchPoints > 0 && innerWidth === 390")
        add_item(a)
        expect_cart(a, 1)

        b = open_storefront(consumer, origin, second)
        expect_cart(b, 0)
        add_item(b, touch=True)
        add_item(b)
        expect_cart(b, 2)
        scopes = b.evaluate("""async () =>
            (await navigator.serviceWorker.getRegistrations()).map(
                registration => new URL(registration.scope).pathname
            ).sort()
        """)
        assert scopes == sorted([first, second]), f"unexpected worker scopes: {scopes}"

        original_a, original_b = storefront_data(a), storefront_data(b)
        a.close()
        b.close()
        republish(browser, origin, session)
        consumer.set_offline(True)
        a = open_storefront(consumer, origin, first, offline=True)
        assert storefront_data(a)["storefront_version"] == original_a["storefront_version"]
        expect_cart(a, 1)
        consumer.set_offline(False)
        update_worker(a, original_a, original_b)
        a.close()

        consumer.set_offline(True)
        a = open_storefront(consumer, origin, first, offline=True)
        assert storefront_data(a)["storefront_version"] == original_a["storefront_version"] + 1
        expect_cart(a, 1)
        b = open_storefront(consumer, origin, second, offline=True)
        assert storefront_data(b)["storefront_version"] == original_b["storefront_version"]
        expect_cart(b, 2)
        b.close()
        a.bring_to_front()

        api = f"/api/storefront/v1/{first.split('/')[2]}"
        order_id, tracking_path = submit_pickup(consumer, a, api)
        accept_order(browser, origin, session, order_id)
        a.bring_to_front()
        activate(a, a.locator("#sf-track-back"))
        with a.expect_response(response_for(tracking_path, "GET")) as tracked:
            activate(a, a.locator("#sf-order-history"))
        tracking = tracked.value
        assert tracking.ok and tracking.json()["state"] == "accepted"
        assert not tracking.from_service_worker
        expect(a.locator("#sf-track-title")).to_contain_text("Pedido aceito", timeout=TIMEOUT)

        b = open_storefront(consumer, origin, second)
        expect_cart(b, 2)
        expect(b.locator("#sf-order-history")).to_be_hidden(timeout=TIMEOUT)
        cached_paths = b.evaluate("""async () => {
            const cachesOnOrigin = await Promise.all((await caches.keys()).map(name => caches.open(name)));
            const entries = (await Promise.all(cachesOnOrigin.map(cache => cache.keys()))).flat();
            return entries.map(request => new URL(request.url).pathname);
        }""")
        assert not any(path.startswith("/api/") for path in cached_paths)
        return {"order_id": order_id, "tracking_path": tracking_path, "state": "accepted"}
    finally:
        consumer.close()


def main():
    origin, first, second, session = fixture_input()
    executable = os.environ.get("QR_DELIVERY_SMOKE_CHROMIUM") or None
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=executable, timeout=15_000)
        try:
            result = exercise(browser, origin, first, second, session)
        finally:
            browser.close()
    print(json.dumps(result))


if __name__ == "__main__":
    main()
