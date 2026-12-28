// In-memory provisional receipt builder for offline counter sales (never persisted to storage).

function formatLocalTimestamp(iso, locale, timeZone) {
  try {
    return new Intl.DateTimeFormat(locale, {
      timeZone: timeZone || "America/Sao_Paulo",
      dateStyle: "short",
      timeStyle: "short",
    }).format(new Date(iso));
  } catch {
    return iso;
  }
}

/** Extracts human-readable names and amounts from the live sale form DOM (in memory only). */
export function captureProvisional(form, meta) {
  const lines = [];
  for (const row of form.querySelectorAll("[data-pos-line]")) {
    const prodSel = row.querySelector("[data-pos-product]");
    if (!prodSel || !prodSel.value) continue;
    const prodOpt = prodSel.selectedOptions?.[0];
    const prodText = (prodOpt?.textContent || "").split(" — ")[0];
    const qty = Math.max(1, Math.trunc(Number(row.querySelector("[data-pos-qty]")?.value) || 1));
    let label = prodText;
    const halfSel = row.querySelector("[data-pos-half]");
    if (halfSel && halfSel.value && !row.querySelector("[data-pos-half-wrap]")?.hidden) {
      const halfText = (halfSel.selectedOptions?.[0]?.textContent || "").split(" · ")[0];
      if (halfText) label = `${prodText} / ${halfText}`;
    }
    const addons = [];
    for (const box of row.querySelectorAll("[name='addon']:checked")) {
      const span = box.parentElement?.querySelector?.("span");
      if (span?.textContent) addons.push(span.textContent.trim());
    }
    lines.push({ qty, label, addons });
  }
  const tenders = [
    ["cash", form.querySelector("[data-pos-cash-amt]")?.value?.trim() || ""],
    ["pix", form.querySelector("[data-pos-pix-amt]")?.value?.trim() || ""],
    ["card", form.querySelector("[data-pos-card-amt]")?.value?.trim() || ""],
  ].filter(([, val]) => val !== "" && val !== "0" && val !== "0,00" && val !== "0.00");

  return {
    storeName: meta.storeName || "",
    operatorCode: meta.operatorCode || "",
    soldAt: meta.soldAt,
    timeZone: meta.timeZone,
    totalCentavos: meta.totalCentavos,
    changeCentavos: meta.changeCentavos,
    lines,
    tenders,
  };
}

/** Renders a provisional receipt into `[data-pos-provisional-box]` using textContent only. */
export function renderProvisional(box, receipt, { t, fmt, locale }) {
  if (!box || !receipt) return;
  const storeEl = box.querySelector("[data-pos-prov-store]");
  const metaEl = box.querySelector("[data-pos-prov-meta]");
  const linesEl = box.querySelector("[data-pos-prov-lines]");
  const totalsEl = box.querySelector("[data-pos-prov-totals]");

  if (storeEl) storeEl.textContent = receipt.storeName;
  if (metaEl) {
    const stamp = formatLocalTimestamp(receipt.soldAt, locale, receipt.timeZone);
    metaEl.textContent = `${receipt.operatorCode} · ${stamp}`;
  }
  if (linesEl) {
    linesEl.replaceChildren();
    for (const line of receipt.lines) {
      const li = document.createElement("li");
      const nameSpan = document.createElement("span");
      nameSpan.textContent = `${line.qty}x ${line.label}`;
      li.append(nameSpan);
      linesEl.append(li);
      if (line.addons.length > 0) {
        const sub = document.createElement("li");
        sub.className = "pos-thermal-sub";
        sub.textContent = `+ ${line.addons.join(", ")}`;
        linesEl.append(sub);
      }
    }
  }
  if (totalsEl) {
    totalsEl.replaceChildren();
    const row = (labelKey, value, strong = false) => {
      const wrap = document.createElement("div");
      if (strong) wrap.className = "pos-dl-total";
      const dt = document.createElement("dt");
      dt.dataset.i18n = labelKey;
      dt.textContent = t(labelKey);
      const dd = document.createElement("dd");
      dd.textContent = value;
      wrap.append(dt, dd);
      totalsEl.append(wrap);
    };
    row("pos.receipt.total", fmt(receipt.totalCentavos), true);
    if (receipt.changeCentavos > 0) {
      row("pos.receipt.change", fmt(receipt.changeCentavos));
    }
  }

  const printBtn = box.querySelector("[data-pos-provisional-print]");
  if (printBtn && !printBtn.dataset.posBound) {
    printBtn.dataset.posBound = "1";
    printBtn.addEventListener("click", () => {
      document.body.classList.add("is-printing-pos-provisional");
      window.addEventListener(
        "afterprint",
        () => document.body.classList.remove("is-printing-pos-provisional"),
        { once: true },
      );
      window.print();
    });
  }
  const closeBtn = box.querySelector("[data-pos-provisional-close]");
  if (closeBtn && !closeBtn.dataset.posBound) {
    closeBtn.dataset.posBound = "1";
    closeBtn.addEventListener("click", () => {
      box.hidden = true;
    });
  }
  box.hidden = false;
}
