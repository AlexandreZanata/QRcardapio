// Progressive enhancement for QR Fleet board: preserves trip checkbox order (including
// boxes already checked before the script runs) and ticks open-offer countdowns using server time.
const form = document.querySelector("[data-trip-create-form]");
const orderedHost = form?.querySelector("[data-trip-ordered-inputs]");

if (form && orderedHost) {
  const order = [];
  const boxes = Array.from(document.querySelectorAll("input[data-trip-stop]"));

  function syncHiddenInputs() {
    orderedHost.replaceChildren();
    for (const value of order) {
      const input = document.createElement("input");
      input.type = "hidden";
      input.name = "ordered_stop";
      input.value = value;
      orderedHost.append(input);
    }
  }

  function syncFromChecked() {
    const checkedValues = new Set(boxes.filter((b) => b.checked).map((b) => b.value));
    for (let i = order.length - 1; i >= 0; i--) {
      if (!checkedValues.has(order[i])) order.splice(i, 1);
    }
    for (const box of boxes) {
      if (box.checked && !order.includes(box.value)) order.push(box.value);
    }
    syncHiddenInputs();
  }

  boxes.forEach((box) => {
    box.addEventListener("change", () => {
      const idx = order.indexOf(box.value);
      if (box.checked && idx === -1) {
        order.push(box.value);
      } else if (!box.checked && idx !== -1) {
        order.splice(idx, 1);
      }
      syncHiddenInputs();
    });
  });

  window.addEventListener("pageshow", syncFromChecked);
  syncFromChecked();
}

const offerNodes = Array.from(document.querySelectorAll("[data-board-offer-expires]"));
if (offerNodes.length > 0) {
  const serverNow = Number(offerNodes[0].dataset.serverNow || 0);
  const serverOffsetSecs = serverNow > 0 ? serverNow - Math.floor(Date.now() / 1000) : 0;
  let reloading = false;
  let pendingReload = false;
  let reloadTimer = null;

  function isFormInUse() {
    const active = document.activeElement;
    if (active && ["INPUT", "SELECT", "TEXTAREA"].includes(active.tagName)) return true;
    if (document.querySelector("input[data-trip-stop]:checked")) return true;
    for (const el of document.querySelectorAll("input, textarea")) {
      if (el.type === "hidden" || el.type === "checkbox" || el.type === "radio") continue;
      if (el.value !== el.defaultValue) return true;
    }
    return false;
  }

  function tryReload() {
    if (reloading) return;
    if (!isFormInUse()) {
      reloading = true;
      window.location.reload();
    } else if (reloadTimer === null) {
      reloadTimer = window.setInterval(() => {
        if (!reloading && !isFormInUse()) {
          window.clearInterval(reloadTimer);
          reloadTimer = null;
          reloading = true;
          window.location.reload();
        }
      }, 2000);
    }
  }

  function formatOffer(name, seconds, fallbackTpl) {
    const dictTpl = window.QRI18n && window.QRI18n.t("fleet.offers.offered_to");
    const tpl = dictTpl || fallbackTpl;
    return tpl.replace("{name}", name).replace("{seconds}", String(seconds));
  }

  const initialTemplates = new Map();
  offerNodes.forEach((el) => {
    let initialSecs = 0;
    try {
      const parsed = JSON.parse(el.dataset.i18nArgs || "{}");
      if (typeof parsed.seconds === "number") initialSecs = parsed.seconds;
    } catch {
      // Ignore malformed JSON.
    }
    const name = el.dataset.boardOfferName || "";
    const tpl = el.textContent.replace(name, "{name}").replace(String(initialSecs), "{seconds}");
    initialTemplates.set(el, tpl);
  });

  function tickBoardOffers() {
    if (document.visibilityState !== "visible") return;
    const nowUnix = Math.floor(Date.now() / 1000) + serverOffsetSecs;
    let expired = false;
    for (const el of offerNodes) {
      const exp = Number(el.dataset.boardOfferExpires || 0);
      const name = el.dataset.boardOfferName || "";
      const left = Math.max(0, exp - nowUnix);
      el.dataset.i18nArgs = JSON.stringify({ name, seconds: left });
      el.textContent = formatOffer(name, left, initialTemplates.get(el) || "{name} ({seconds} s)");
      if (left === 0) expired = true;
    }
    if (expired && !pendingReload) {
      pendingReload = true;
      tryReload();
    }
  }

  window.setInterval(tickBoardOffers, 1000);
  tickBoardOffers();
}
