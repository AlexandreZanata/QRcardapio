// Progressive enhancement for QR Loyalty forms (strict CSP external module).

function attachIdempotencyKeys() {
  for (const form of document.querySelectorAll("form[data-loyalty-entry-form]")) {
    form.addEventListener("submit", () => {
      const input = form.querySelector('input[name="idempotency_key"]');
      if (input && !input.value) {
        input.value =
          typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
            ? crypto.randomUUID()
            : `manual-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
      }
    });
  }
}

function attachProgramPreview() {
  const rate = document.querySelector("[data-loyalty-rate]");
  const minEl = document.querySelector("[data-loyalty-min]");
  const out = document.querySelector("[data-loyalty-preview]");
  if (!rate || !minEl || !out) return;

  const update = () => {
    const ppr = Math.max(0, Number.parseInt(rate.value || "0", 10) || 0);
    const minCents = Math.max(0, Number.parseInt(minEl.value || "0", 10) || 0);
    const sampleCents = 5000;
    const pts = sampleCents < minCents ? 0 : Math.floor((sampleCents * ppr) / 100);
    out.textContent = String(pts);
  };

  rate.addEventListener("input", update);
  minEl.addEventListener("input", update);
  update();
}

attachIdempotencyKeys();
attachProgramPreview();
