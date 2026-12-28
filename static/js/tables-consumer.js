import { combineHalfPrice, showProductOptions } from "./storefront-cart.js";

const sessionBox = document.querySelector("[data-table-session]");
if (sessionBox) {
  const sessionId = sessionBox.getAttribute("data-table-session");
  const tabId = sessionBox.getAttribute("data-table-tab");
  const catalogEl = document.getElementById("table-catalog-data");
  const i18nEl = document.getElementById("table-i18n-data");
  const catalog = catalogEl ? JSON.parse(catalogEl.textContent || "{}") : { categories: [] };
  const dict = i18nEl ? JSON.parse(i18nEl.textContent || "{}") : {};
  const catalogVersion = Number(catalog.catalog_version || sessionBox.getAttribute("data-catalog-version") || 0) || undefined;
  const locale = catalog.locale || "pt-BR";
  const halfRule = catalog.half_and_half_pricing || "highest";

  const feedback = sessionBox.querySelector("[data-table-feedback]");
  const cartSection = document.querySelector("[data-table-cart]");
  const cartCount = document.querySelector("[data-table-cart-count]");
  const cartItems = document.querySelector("[data-table-cart-items]");
  const cartTotal = document.querySelector("[data-table-cart-total]");
  const cartSend = document.querySelector("[data-table-cart-send]");
  const orderNoteInput = document.querySelector("[data-table-order-note]");
  const dialog = document.getElementById("table-item-dialog");
  const qtyInput = document.getElementById("table-item-qty");
  const itemNoteInput = document.getElementById("table-item-note");

  const t = (key) => dict[key] || "";
  const localized = (entity) => {
    if (!entity) return "";
    if (locale === "en" && entity.name_en) return entity.name_en;
    if (locale === "es" && entity.name_es) return entity.name_es;
    return entity.name || "";
  };
  const money = (centavos) => {
    const safe = Math.max(0, Math.trunc(Number(centavos) || 0));
    const whole = Math.floor(safe / 100);
    const frac = String(safe % 100).padStart(2, "0");
    if (locale === "en") return `R$ ${whole}.${frac}`;
    return `R$ ${whole},${frac}`;
  };
  const show = (msg) => {
    if (feedback) feedback.textContent = msg;
  };
  const makeKey = () =>
    typeof crypto !== "undefined" && crypto.randomUUID
      ? crypto.randomUUID()
      : `${Date.now()}-${Math.random().toString(16).slice(2)}`;

  const productIndex = new Map();
  for (const cat of catalog.categories || []) {
    for (const prod of cat.products || []) {
      productIndex.set(prod.id, { product: prod, categoryProducts: cat.products || [] });
    }
  }

  const storageKey = `qrc:table-cart:${sessionId}:v${catalogVersion || 0}`;
  const loadState = () => {
    try {
      const parsed = JSON.parse(localStorage.getItem(storageKey) || "null");
      if (parsed && Array.isArray(parsed.lines) && typeof parsed.idempotency_key === "string") {
        return { lines: parsed.lines, note: typeof parsed.note === "string" ? parsed.note : "", idempotencyKey: parsed.idempotency_key };
      }
    } catch {
      // Storage may be unavailable in private browsing.
    }
    return { lines: [], note: "", idempotencyKey: makeKey() };
  };
  const state = loadState();
  const persist = () => {
    try {
      localStorage.setItem(
        storageKey,
        JSON.stringify({ lines: state.lines, note: state.note, idempotency_key: state.idempotencyKey }),
      );
    } catch {
      // Ignore storage quota errors.
    }
  };
  const renewKey = () => {
    state.idempotencyKey = makeKey();
  };

  if (orderNoteInput) {
    orderNoteInput.value = state.note;
    orderNoteInput.addEventListener("input", () => {
      state.note = orderNoteInput.value.slice(0, 240);
      renewKey();
      persist();
    });
  }

  const linePreview = (line) => {
    const entry = productIndex.get(line.product_id);
    if (!entry) return { title: "", details: [], total: 0 };
    const { product } = entry;
    const v1 = line.variation_id
      ? (product.variations || []).find((v) => v.id === line.variation_id)
      : null;
    const p1 = v1 ? v1.price_centavos : product.price_centavos;
    let unitBase = p1;
    let title = localized(product);
    const details = [];
    if (v1) details.push(localized(v1));
    if (line.half) {
      const second = productIndex.get(line.half.product_id)?.product;
      const v2 = second && line.half.variation_id
        ? (second.variations || []).find((v) => v.id === line.half.variation_id)
        : null;
      if (second) {
        const p2 = v2 ? v2.price_centavos : second.price_centavos;
        unitBase = combineHalfPrice(halfRule, p1, p2);
        title = `½ ${localized(product)} + ½ ${localized(second)}`;
      }
    }
    let addonSum = 0;
    const optMap = new Map();
    for (const group of product.addon_groups || []) {
      for (const opt of group.options || []) optMap.set(opt.id, opt);
    }
    for (const sel of line.options || []) {
      const opt = optMap.get(sel.option_id);
      if (!opt) continue;
      addonSum += opt.price_centavos * sel.quantity;
      details.push(`${sel.quantity}× ${localized(opt)}`);
    }
    if (line.note) details.push(`${t("tables.public.cart_note_label")}: ${line.note}`);
    const total = (unitBase + addonSum) * line.quantity;
    return { title, details, total };
  };

  const renderCart = () => {
    if (!cartSection || !cartItems || !cartCount || !cartTotal) return;
    if (!state.lines.length) {
      cartSection.hidden = true;
      cartItems.replaceChildren();
      return;
    }
    cartSection.hidden = false;
    const totalItems = state.lines.reduce((acc, l) => acc + l.quantity, 0);
    cartCount.textContent = totalItems === 1
      ? t("tables.public.cart_items_one")
      : t("tables.public.cart_items_many").replace("{count}", String(totalItems));
    let grandTotal = 0;
    cartItems.replaceChildren();
    state.lines.forEach((line, index) => {
      const info = linePreview(line);
      grandTotal += info.total;
      const li = document.createElement("li");
      li.className = "tables-list-row";
      const left = document.createElement("div");
      const title = document.createElement("strong");
      title.textContent = `${line.quantity}× ${info.title}`;
      left.append(title);
      if (info.details.length) {
        const sub = document.createElement("div");
        sub.className = "field-hint";
        sub.textContent = info.details.join(" · ");
        left.append(sub);
      }
      const right = document.createElement("div");
      right.className = "inline-actions";
      const price = document.createElement("span");
      price.textContent = money(info.total);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "btn btn-secondary table-touch-btn";
      remove.textContent = t("tables.public.cart_remove");
      remove.addEventListener("click", () => {
        state.lines.splice(index, 1);
        renewKey();
        persist();
        renderCart();
      });
      right.append(price, remove);
      li.append(left, right);
      cartItems.append(li);
    });
    cartTotal.textContent = money(grandTotal);
  };

  document.querySelectorAll("[data-waiter-call]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const kind = btn.getAttribute("data-waiter-call");
      try {
        const resp = await fetch(`/api/tables/v1/sessions/${sessionId}/waiter-calls`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ kind, tab_id: tabId }),
        });
        show(resp.ok ? t("tables.public.msg_call_ok") : t("tables.public.msg_call_err"));
      } catch {
        show(t("tables.public.msg_call_err"));
      }
    });
  });

  if (dialog) {
    const cancelBtn = dialog.querySelector("[data-table-dialog-cancel]");
    if (cancelBtn) cancelBtn.addEventListener("click", () => dialog.close());
    document.querySelectorAll("[data-open-product]").forEach((btn) => {
      btn.addEventListener("click", () => {
        const prodId = btn.getAttribute("data-open-product");
        const entry = productIndex.get(prodId);
        if (!entry) return;
        if (qtyInput) qtyInput.value = "1";
        if (itemNoteInput) itemNoteInput.value = "";
        showProductOptions(
          dialog,
          entry.product,
          { t, localized, money },
          (line) => {
            const qty = Math.min(99, Math.max(1, Math.trunc(Number(qtyInput?.value) || 1)));
            const note = (itemNoteInput?.value || "").trim().slice(0, 140);
            state.lines.push({ ...line, quantity: qty, note });
            renewKey();
            persist();
            renderCart();
            return true;
          },
          { categoryProducts: entry.categoryProducts, halfPricingRule: halfRule },
        );
      });
    });
  }

  if (cartSend) {
    cartSend.addEventListener("click", async () => {
      if (!state.lines.length) return;
      cartSend.disabled = true;
      try {
        const payload = {
          tab_id: tabId,
          catalog_version: catalogVersion,
          note: state.note.trim(),
          items: state.lines.map((l) => {
            const item = {
              product_id: l.product_id,
              variation_id: l.variation_id || null,
              quantity: l.quantity,
              addons: (l.options || []).map((o) => ({ option_id: o.option_id, quantity: o.quantity })),
            };
            if (l.note) item.note = l.note;
            if (l.half) {
              item.half = {
                product_id: l.half.product_id,
                variation_id: l.half.variation_id || null,
              };
            }
            return item;
          }),
        };
        const resp = await fetch(`/api/tables/v1/sessions/${sessionId}/orders`, {
          method: "POST",
          headers: {
            "Content-Type": "application/json",
            "Idempotency-Key": state.idempotencyKey,
          },
          body: JSON.stringify(payload),
        });
        if (resp.ok) {
          const data = await resp.json();
          state.lines = [];
          state.note = "";
          renewKey();
          persist();
          if (orderNoteInput) orderNoteInput.value = "";
          renderCart();
          show(t("tables.public.msg_order_ok").replace("{num}", String(data.order_number)));
          window.location.reload();
          return;
        }
        if (resp.status === 409) {
          show(t("tables.public.msg_order_repriced"));
          return;
        }
        show(t("tables.public.msg_order_err"));
      } catch {
        // Keep cart and idempotency key so retrying sends the exact same order once.
        show(t("tables.public.msg_order_err"));
      } finally {
        cartSend.disabled = false;
      }
    });
  }

  renderCart();
}
