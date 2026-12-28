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

/** "25,90", "1.234,5" or "25" in whole centavos; anything else counts as zero. */
function parseReais(value) {
  const text = String(value || "").trim().replace(/^R\$\s*/i, "");
  const match = /^(\d[\d.]*?)(?:[,.](\d{1,2}))?$/.exec(text);
  if (!match) return 0;
  return Number(match[1].replace(/\./g, "")) * 100 + Number((match[2] || "").padEnd(2, "0"));
}

/** Shows only the field of the chosen campaign kind. Without JavaScript both stay. */
function attachCampaignKind() {
  const kind = document.querySelector("[data-campaign-kind]");
  if (!kind) return;
  const update = () => {
    for (const field of document.querySelectorAll("[data-campaign-field]")) {
      const chosen = field.dataset.campaignField === kind.value;
      field.hidden = !chosen;
      for (const input of field.querySelectorAll("input")) input.disabled = !chosen;
    }
  };
  kind.addEventListener("change", update);
  update();
}

function attachProgramPreview() {
  const rate = document.querySelector("[data-loyalty-rate]");
  const minEl = document.querySelector("[data-loyalty-min]");
  const out = document.querySelector("[data-loyalty-preview]");
  if (!rate || !minEl || !out) return;

  const update = () => {
    const ppr = Math.max(0, Number.parseInt(rate.value || "0", 10) || 0);
    const minCents = parseReais(minEl.value);
    const sampleCents = 5000;
    const pts = sampleCents < minCents ? 0 : Math.floor((sampleCents * ppr) / 100);
    out.textContent = String(pts);
  };

  rate.addEventListener("input", update);
  minEl.addEventListener("input", update);
  update();
}

attachIdempotencyKeys();
attachCampaignKind();
attachProgramPreview();
