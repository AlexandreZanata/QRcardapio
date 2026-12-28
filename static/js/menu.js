(() => {
  "use strict";

  const COOKIE_NAME = "qr_lang";
  const STORAGE_KEY = "qr_lang";

  function readBundle() {
    const el = document.getElementById("qr-menu-i18n");
    if (!el) return {};
    try {
      return JSON.parse(el.textContent || "{}");
    } catch {
      return {};
    }
  }

  const bundle = readBundle();

  function normalizeLocale(raw) {
    if (!raw) return "pt-BR";
    const s = String(raw).trim().toLowerCase().replace("_", "-");
    if (s === "en" || s.startsWith("en-")) return "en";
    if (s === "es" || s.startsWith("es-")) return "es";
    return "pt-BR";
  }

  function formatPriceCentavos(centavosRaw, locale) {
    const num = Number(centavosRaw);
    if (!Number.isFinite(num)) return "";
    const abs = Math.abs(Math.trunc(num));
    const whole = Math.floor(abs / 100);
    const cents = String(abs % 100).padStart(2, "0");
    const thousandsSep = locale === "en" ? "," : ".";
    const decimalSep = locale === "en" ? "." : ",";
    const digits = String(whole);
    let grouped = "";
    for (let i = 0; i < digits.length; i++) {
      if (i > 0 && (digits.length - i) % 3 === 0) grouped += thousandsSep;
      grouped += digits[i];
    }
    return (num < 0 ? "-R$ " : "R$ ") + grouped + decimalSep + cents;
  }

  function pickText(el, locale) {
    const pt = el.dataset.pt || "";
    if (locale === "en") return el.dataset.en || pt;
    if (locale === "es") return el.dataset.es || pt;
    return pt;
  }

  function applyLocale(nextRaw, persist) {
    const locale = normalizeLocale(nextRaw);
    const dict = bundle[locale] || bundle["pt-BR"] || {};

    document.documentElement.lang = locale;

    document.querySelectorAll("[data-i18n]").forEach((el) => {
      const k = el.dataset.i18n;
      if (k && dict[k]) el.textContent = dict[k];
    });

    document.querySelectorAll("[data-i18n-placeholder]").forEach((el) => {
      const k = el.dataset.i18nPlaceholder;
      if (k && dict[k]) el.setAttribute("placeholder", dict[k]);
    });

    document.querySelectorAll("[data-i18n-aria]").forEach((el) => {
      const k = el.dataset.i18nAria;
      if (k && dict[k]) el.setAttribute("aria-label", dict[k]);
    });

    document.querySelectorAll("[data-pt]").forEach((el) => {
      const txt = pickText(el, locale);
      el.textContent = txt;
      if (el.hasAttribute("data-hide-if-empty")) {
        el.classList.toggle("is-hidden", txt.trim().length === 0);
      }
    });

    document.querySelectorAll("[data-price-centavos]").forEach((el) => {
      el.textContent = formatPriceCentavos(el.dataset.priceCentavos, locale);
    });

    document.querySelectorAll("[data-lang-btn]").forEach((btn) => {
      const active = normalizeLocale(btn.dataset.langBtn) === locale;
      btn.classList.toggle("is-active", active);
      btn.setAttribute(btn.matches("a") ? "aria-current" : "aria-pressed", String(active));
    });

    document.querySelectorAll("[data-menu-localized-link]").forEach((link) => {
      const url = new URL(link.href);
      url.searchParams.set("lang", locale);
      link.href = url.pathname + url.search + url.hash;
    });

    if (persist) {
      try {
        localStorage.setItem(STORAGE_KEY, locale);
      } catch {
        // Ignore storage errors.
      }
      const secure = window.location.protocol === "https:" ? "; Secure" : "";
      document.cookie =
        COOKIE_NAME +
        "=" +
        encodeURIComponent(locale) +
        "; Path=/; Max-Age=31536000; SameSite=Lax" +
        secure;
    }

    window.dispatchEvent(new CustomEvent("qr:langchange", { detail: { locale, dict } }));
  }

  // Zero-reload instant language switcher inside static public menus
  document.addEventListener("click", (ev) => {
    const btn = ev.target.closest("[data-lang-btn]");
    if (!btn) return;
    ev.preventDefault();
    applyLocale(btn.dataset.langBtn, true);
  });

  // Category filter pills + live instant search
  const searchInput = document.getElementById("menu-search");
  const noResultsBox = document.getElementById("menu-no-results");
  const categoryFilters = Array.from(document.querySelectorAll("[data-cat-filter]"));
  const sections = Array.from(document.querySelectorAll("[data-cat-section]"));
  const hasAnyItems = Boolean(document.querySelector("[data-menu-item]"));
  // A custom domain serves the same menu at "/" and at "/c/{slug}", so the key comes from the
  // product addresses, which are equal on both.
  const firstProduct = document.querySelector("[data-menu-product-link]");
  const menuPath = (firstProduct || window.location).pathname.replace(/\/[^/]+\/[^/]+$/, "");
  const returnKey = "qr_menu_return:" + menuPath;
  let activeCategory = "all";

  function searchText(value) {
    return value.normalize("NFD").replace(/\p{Diacritic}/gu, "").toLowerCase().trim();
  }

  function filterMenu() {
    const q = searchText(searchInput?.value || "");
    let totalVisible = 0;

    sections.forEach((sec) => {
      const catId = sec.dataset.catSection;
      const catMatches = activeCategory === "all" || activeCategory === catId;
      if (!catMatches) {
        sec.classList.add("is-hidden");
        return;
      }

      let secVisible = 0;
      sec.querySelectorAll("[data-menu-item]").forEach((card) => {
        const title = card.querySelector(".catalog-product-name");
        const description = card.querySelector("[data-menu-search-description]");
        const text = title
          ? (title.textContent || "") + " " + (description?.textContent || "")
          : card.textContent || "";
        const show = !q || searchText(text).includes(q);
        card.classList.toggle("is-hidden", !show);
        if (show) secVisible++;
      });

      sec.classList.toggle("is-hidden", secVisible === 0);
      totalVisible += secVisible;
    });

    if (noResultsBox) {
      noResultsBox.classList.toggle("is-hidden", !hasAnyItems || totalVisible > 0);
    }
  }

  function selectCategory(category) {
    activeCategory = category;
    categoryFilters.forEach((control) => {
      const active = control.dataset.catFilter === category;
      control.classList.toggle("is-active", active);
      if (control.matches("a")) {
        if (active) control.setAttribute("aria-current", "true");
        else control.removeAttribute("aria-current");
      } else {
        control.setAttribute("aria-pressed", String(active));
      }
    });
    filterMenu();
  }

  categoryFilters.forEach((control) => {
    control.addEventListener("click", (event) => {
      if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      event.preventDefault();
      selectCategory(control.dataset.catFilter);
      if (control.matches("a")) {
        document.getElementById("menu-content")?.scrollIntoView({ block: "start" });
      }
    });
  });

  if (searchInput) searchInput.addEventListener("input", filterMenu);
  if (sections.length) window.addEventListener("qr:langchange", filterMenu);
  document.querySelectorAll("[data-menu-search-control]").forEach((control) => {
    control.hidden = false;
  });

  document.querySelectorAll("[data-menu-product-link]").forEach((link) => {
    link.addEventListener("click", (event) => {
      if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      try {
        sessionStorage.setItem(returnKey, JSON.stringify({
          productPath: new URL(link.href).pathname,
          productId: link.id,
          query: searchInput?.value || "",
          category: activeCategory,
        }));
      } catch {
        // The product link still works when session storage is unavailable.
      }
    });
  });

  function restoreMenu() {
    if (!searchInput || !document.querySelector("[data-menu-product-link]")) return;
    let saved;
    try {
      saved = JSON.parse(sessionStorage.getItem(returnKey));
      if (!saved) return;
      const referrer = document.referrer && new URL(document.referrer);
      const isProductReturn = referrer?.origin === location.origin &&
        referrer.pathname === saved.productPath;
      const isHistoryReturn = performance.getEntriesByType("navigation")[0]?.type === "back_forward";
      if (!isProductReturn && !isHistoryReturn) return;
      sessionStorage.removeItem(returnKey);
    } catch {
      return;
    }

    searchInput.value = typeof saved.query === "string" ? saved.query : "";
    const category = categoryFilters.some((control) => control.dataset.catFilter === saved.category)
      ? saved.category
      : "all";
    selectCategory(category);
    const product = document.getElementById(saved.productId);
    if (product && product.getClientRects().length) {
      // The browser can reset focus while resolving the category fragment on load.
      const focusProduct = () => requestAnimationFrame(() => {
        product.focus({ preventScroll: true });
        product.scrollIntoView({ block: "center" });
      });
      if (document.readyState === "complete") focusProduct();
      else window.addEventListener("pageshow", focusProduct, { once: true });
    }
  }

  function initMenuHours() {
    const el = document.getElementById("qr-menu-hours");
    if (!el) return;
    let data;
    try {
      data = JSON.parse(el.textContent || "");
    } catch {
      return;
    }
    if (!data || !data.timeZone || !Array.isArray(data.weekly) || data.weekly.length !== 7) {
      return;
    }
    const statusEl = document.querySelector("[data-menu-hours-status]");
    const specialBox = document.querySelector("[data-menu-hours-special]");
    const specialList = document.querySelector("[data-menu-hours-special-list]");
    const exceptions = data.exceptions || {};

    function localDateMinute(now) {
      const fmt = new Intl.DateTimeFormat("en-CA", {
        timeZone: data.timeZone,
        year: "numeric",
        month: "2-digit",
        day: "2-digit",
        hour: "2-digit",
        minute: "2-digit",
        hourCycle: "h23",
      });
      const parts = Object.create(null);
      for (const p of fmt.formatToParts(now)) parts[p.type] = p.value;
      const hour = Number(parts.hour) % 24;
      const minute = Number(parts.minute);
      return {
        date: parts.year + "-" + parts.month + "-" + parts.day,
        minute: hour * 60 + minute,
      };
    }

    function addDays(dateStr, delta) {
      const [y, m, d] = dateStr.split("-").map(Number);
      const dt = new Date(Date.UTC(y, m - 1, d + delta));
      return (
        String(dt.getUTCFullYear()).padStart(4, "0") +
        "-" +
        String(dt.getUTCMonth() + 1).padStart(2, "0") +
        "-" +
        String(dt.getUTCDate()).padStart(2, "0")
      );
    }

    function weekdayMon0(dateStr) {
      const [y, m, d] = dateStr.split("-").map(Number);
      return (new Date(Date.UTC(y, m - 1, d)).getUTCDay() + 6) % 7;
    }

    function hasException(dateStr) {
      return Object.prototype.hasOwnProperty.call(exceptions, dateStr);
    }

    function windowsFor(dateStr) {
      if (hasException(dateStr)) return exceptions[dateStr] || [];
      return data.weekly[weekdayMon0(dateStr)] || [];
    }

    function formatTime(minute, locale) {
      const norm = minute === 1440 ? 1440 : minute % 1440;
      const h = Math.floor(norm / 60);
      const m = norm % 60;
      if (locale === "pt-BR") {
        return m === 0 ? h + "h" : h + "h" + String(m).padStart(2, "0");
      }
      return String(h).padStart(2, "0") + ":" + String(m).padStart(2, "0");
    }

    function formatDateShort(dateStr, locale) {
      const [y, m, d] = dateStr.split("-");
      if (locale === "en") return y + "-" + m + "-" + d;
      return d + "/" + m;
    }

    function fillTemplate(tpl, vars) {
      return String(tpl || "").replace(/\{([a-zA-Z0-9_]+)\}/g, (_, k) =>
        Object.prototype.hasOwnProperty.call(vars, k) ? String(vars[k]) : ""
      );
    }

    function findOpenMatch(date, minute) {
      if (hasException(date)) {
        const list = exceptions[date] || [];
        for (const [start, end] of list) {
          if (minute >= start && (end < start || minute < end)) {
            return { end, fromYesterday: false };
          }
        }
        return null;
      }
      const prev = windowsFor(addDays(date, -1));
      for (const [start, end] of prev) {
        if (end < start && minute < end) {
          return { end, fromYesterday: true };
        }
      }
      const today = windowsFor(date);
      for (const [start, end] of today) {
        if (minute >= start && (end < start || minute < end)) {
          return { end, fromYesterday: false };
        }
      }
      return null;
    }

    function resolveClose(date, match) {
      if (match.fromYesterday || match.end < 1440) {
        return { is24h: false, minute: match.end };
      }
      let cursor = date;
      for (let step = 1; step <= 7; step++) {
        cursor = addDays(cursor, 1);
        const list = windowsFor(cursor);
        const midnight = list.find(([start]) => start === 0);
        if (!midnight) {
          return { is24h: false, minute: 1440 };
        }
        if (midnight[1] < 1440) {
          return { is24h: false, minute: midnight[1] };
        }
      }
      return { is24h: true, minute: 1440 };
    }

    function findNextOpening(date, minute) {
      const today = windowsFor(date);
      for (const [start] of today) {
        if (start > minute) return { offset: 0, start };
      }
      for (let offset = 1; offset <= 7; offset++) {
        const day = addDays(date, offset);
        const list = windowsFor(day);
        if (list.length > 0) {
          return { offset, start: list[0][0], weekday: weekdayMon0(day) };
        }
      }
      return null;
    }

    function render(localeRaw) {
      const locale = normalizeLocale(localeRaw);
      const labels = (data.labels && (data.labels[locale] || data.labels["pt-BR"])) || {};
      const nowParts = localDateMinute(new Date());
      const match = findOpenMatch(nowParts.date, nowParts.minute);

      if (statusEl) {
        statusEl.classList.remove("is-open", "is-closed");
        if (match) {
          const closing = resolveClose(nowParts.date, match);
          statusEl.textContent = closing.is24h
            ? labels.open_24h || ""
            : fillTemplate(labels.open_until, { time: formatTime(closing.minute, locale) });
          statusEl.classList.add("is-open");
        } else {
          const next = findNextOpening(nowParts.date, nowParts.minute);
          if (!next) {
            statusEl.textContent = labels.closed || "";
          } else if (next.offset === 0) {
            statusEl.textContent = fillTemplate(labels.closed_opens_today, {
              time: formatTime(next.start, locale),
            });
          } else if (next.offset === 1) {
            statusEl.textContent = fillTemplate(labels.closed_opens_tomorrow, {
              time: formatTime(next.start, locale),
            });
          } else {
            const dayName = (labels.weekdays && labels.weekdays[next.weekday]) || "";
            statusEl.textContent = fillTemplate(labels.closed_opens_day, {
              day: dayName,
              time: formatTime(next.start, locale),
            });
          }
          statusEl.classList.add("is-closed");
        }
        statusEl.hidden = !statusEl.textContent;
      }

      if (specialBox && specialList) {
        const upcoming = Object.keys(exceptions)
          .filter((d) => d >= nowParts.date)
          .sort()
          .slice(0, 5);
        while (specialList.firstChild) specialList.removeChild(specialList.firstChild);
        if (upcoming.length === 0) {
          specialBox.hidden = true;
        } else {
          for (const d of upcoming) {
            const li = document.createElement("li");
            const list = exceptions[d] || [];
            const desc =
              list.length === 0
                ? labels.closed || ""
                : list
                    .map(([s, e]) => {
                      const h1 = String(Math.floor(s / 60)).padStart(2, "0") + ":" + String(s % 60).padStart(2, "0");
                      const h2 = String(Math.floor(e / 60)).padStart(2, "0") + ":" + String(e % 60).padStart(2, "0");
                      return h1 + "–" + h2;
                    })
                    .join(", ");
            li.textContent = formatDateShort(d, locale) + ": " + desc;
            specialList.appendChild(li);
          }
          specialBox.hidden = false;
        }
      }
    }

    let activeLocale = document.documentElement.lang || "pt-BR";
    window.addEventListener("qr:langchange", (ev) => {
      activeLocale = (ev.detail && ev.detail.locale) || document.documentElement.lang || "pt-BR";
      render(activeLocale);
    });
    render(activeLocale);
    setInterval(() => render(activeLocale), 60000);
    document.addEventListener("visibilitychange", () => {
      if (!document.hidden) render(activeLocale);
    });
  }

  initMenuHours();

  // Initialize from saved preference on static pages without reloading
  const paramLang = new URLSearchParams(window.location.search).get("lang");
  let savedLocale;
  try {
    savedLocale = localStorage.getItem(STORAGE_KEY);
  } catch {
    // Ignore storage access errors.
  }
  const initialLocale = paramLang || savedLocale;
  if (initialLocale) applyLocale(initialLocale, Boolean(paramLang));
  restoreMenu();

  if (document.querySelector(".lang-switcher")) {
    import("/static/js/language-picker.js").catch(() => {});
  }
})();
