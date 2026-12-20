const sessionBox = document.querySelector("[data-table-session]");
if (sessionBox) {
  const sessionId = sessionBox.getAttribute("data-table-session");
  const tabId = sessionBox.getAttribute("data-table-tab");
  const catalogVersionRaw = sessionBox.getAttribute("data-catalog-version");
  const catalogVersion = catalogVersionRaw ? Number(catalogVersionRaw) : undefined;
  const feedback = sessionBox.querySelector("[data-table-feedback]");

  const show = (msg) => {
    if (feedback) feedback.textContent = msg;
  };

  const makeKey = () =>
    crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random()}`;

  document.querySelectorAll("[data-waiter-call]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const kind = btn.getAttribute("data-waiter-call");
      const resp = await fetch(`/api/tables/v1/sessions/${sessionId}/waiter-calls`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ kind, tab_id: tabId }),
      });
      show(resp.ok ? "Solicitação enviada!" : "Não foi possível enviar.");
    });
  });

  document.querySelectorAll("[data-order-product]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const productId = btn.getAttribute("data-order-product");
      const resp = await fetch(`/api/tables/v1/sessions/${sessionId}/orders`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "Idempotency-Key": makeKey(),
        },
        body: JSON.stringify({
          tab_id: tabId,
          catalog_version: catalogVersion,
          items: [{ product_id: productId, quantity: 1 }],
        }),
      });
      if (resp.ok) {
        const data = await resp.json();
        show(`Pedido #${data.order_number} enviado.`);
        window.location.reload();
      } else {
        show("Não foi possível enviar o pedido.");
      }
    });
  });
}
