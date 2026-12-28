// Progressive enhancement for QR Fleet board: preserves trip checkbox order (including
// boxes already checked before the script runs), shows that order, ticks open-offer countdowns
// using server time and refreshes the board while an offer can still appear.
const OFFER_EXPIRY_GRACE_MS = 2500; // the worker needs a tick to make the next offer
const WAITING_STORE = "qr-fleet-board-waiting";
const WAITING_TRIES = 6;
const form = document.querySelector("[data-trip-create-form]");
const orderedHost = form?.querySelector("[data-trip-ordered-inputs]");

if (form && orderedHost) {
  const order = [];
  const boxes = Array.from(document.querySelectorAll("input[data-trip-stop]"));

  const submit = form.querySelector("[data-trip-submit]");
  const summary = form.querySelector("[data-trip-summary]");
  const template = (name) => form.querySelector(`[data-trip-template="${name}"]`)?.textContent || "";

  // Texts come from hidden elements that the language switcher translates.
  function renderOrder() {
    for (const box of boxes) {
      const tag = box.parentElement?.querySelector("[data-trip-order]");
      if (!tag) continue;
      const position = order.indexOf(box.value) + 1;
      tag.hidden = position === 0;
      tag.textContent = position ? template("nth").replace("{number}", String(position)) : "";
    }
    const count = order.length;
    if (summary) {
      summary.hidden = false;
      summary.textContent = template(count === 1 ? "one" : "other").replace("{count}", String(count));
    }
    if (submit) submit.disabled = count < 2 || count > 10;
  }

  function syncHiddenInputs() {
    renderOrder();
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
  window.addEventListener("qr:langchange", renderOrder);
  syncFromChecked();
}

const offerNodes = Array.from(document.querySelectorAll("[data-board-offer-expires]"));
const waiting = document.querySelector("[data-board-offer-waiting]");

let reloading = false;
let reloadTimer = null;

function changedSelect(select) {
  const options = Array.from(select.options || []);
  const initial = Math.max(0, options.findIndex((o) => o.defaultSelected));
  return select.selectedIndex !== initial;
}

function isFormInUse() {
  const active = document.activeElement;
  if (active && ["INPUT", "SELECT", "TEXTAREA"].includes(active.tagName)) return true;
  if (document.querySelector("input[data-trip-stop]:checked")) return true;
  for (const el of document.querySelectorAll("input, textarea")) {
    if (el.type === "hidden" || el.type === "checkbox" || el.type === "radio") continue;
    if (el.value !== el.defaultValue) return true;
  }
  return Array.from(document.querySelectorAll("select")).some(changedSelect);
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

function storedTries(value) {
  try {
    if (value === undefined) return Number(sessionStorage.getItem(WAITING_STORE)) || 0;
    sessionStorage.setItem(WAITING_STORE, String(value));
  } catch {
    // Without storage the page refreshes only once per load, which is still bounded by the server.
  }
  return value ?? 0;
}

// A delivery that can still be offered: look again, a few times, ever further apart.
if (waiting && offerNodes.length === 0) {
  const tries = storedTries();
  if (tries < WAITING_TRIES) {
    window.setTimeout(() => {
      storedTries(tries + 1);
      tryReload();
    }, 4000 * (tries + 1));
  }
} else {
  storedTries(0);
}

if (offerNodes.length > 0) {
  const serverNow = Number(offerNodes[0].dataset.serverNow || 0);
  const serverOffsetSecs = serverNow > 0 ? serverNow - Math.floor(Date.now() / 1000) : 0;
  let pendingReload = false;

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
      window.setTimeout(tryReload, OFFER_EXPIRY_GRACE_MS);
    }
  }

  window.setInterval(tickBoardOffers, 1000);
  tickBoardOffers();
}
