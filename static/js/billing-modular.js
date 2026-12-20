const form = document.querySelector("[data-modular-form]");
if (form) {
  const totalEl = form.querySelector("[data-modular-total]");
  const deltaEl = form.querySelector("[data-modular-delta]");
  const cycleEl = form.querySelector("[data-modular-cycle]");
  const modeEl = form.querySelector("[data-modular-mode]");
  const offerEls = Array.from(form.querySelectorAll("[data-modular-offer]"));

  let timer = null;
  const refreshQuote = async () => {
    const selected = offerEls.filter((el) => el.checked).map((el) => el.value);
    if (!selected.length) {
      if (totalEl) totalEl.textContent = "—";
      if (deltaEl) {
        deltaEl.textContent = "";
        deltaEl.hidden = true;
      }
      return;
    }
    const params = new URLSearchParams({
      offers: selected.join(","),
      plan: cycleEl ? cycleEl.value : "monthly",
      mode: modeEl ? modeEl.value : "next_renewal",
    });
    try {
      const resp = await fetch(`/dashboard/billing/quote?${params.toString()}`, {
        headers: { Accept: "application/json" },
      });
      if (!resp.ok) return;
      const data = await resp.json();
      if (totalEl && data.formatted_total) {
        totalEl.textContent = data.formatted_total;
      }
      if (deltaEl) {
        if (
          data.effective_mode === "immediate" &&
          data.prorated_delta_centavos > 0 &&
          data.formatted_prorated_delta
        ) {
          deltaEl.textContent = `(${data.formatted_prorated_delta})`;
          deltaEl.hidden = false;
        } else {
          deltaEl.textContent = "";
          deltaEl.hidden = true;
        }
      }
    } catch (_) {
      // Keep the server-rendered value on transient network errors.
    }
  };

  const schedule = () => {
    clearTimeout(timer);
    timer = setTimeout(refreshQuote, 120);
  };

  offerEls.forEach((el) => el.addEventListener("change", schedule));
  if (cycleEl) cycleEl.addEventListener("change", schedule);
  if (modeEl) modeEl.addEventListener("change", schedule);
}
