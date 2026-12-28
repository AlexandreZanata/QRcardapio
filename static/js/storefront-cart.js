const CART_TTL = 24 * 60 * 60 * 1000;

function uuid() {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = (bytes[6] & 15) | 64;
  bytes[8] = (bytes[8] & 63) | 128;
  const hex = Array.from(bytes, byte => byte.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

export function readLocal(key, fallback) {
  try {
    return JSON.parse(localStorage.getItem(key)) ?? fallback;
  } catch {
    return fallback;
  }
}

export function writeLocal(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
    return true;
  } catch {
    return false;
  }
}

export function createCart(establishmentId, catalogVersion) {
  const prefix = "qrc:cart:" + establishmentId + ":v";
  const key = prefix + catalogVersion;
  let olderKeys = [];
  try {
    olderKeys = Object.keys(localStorage)
      .filter(candidate => candidate.startsWith(prefix))
      .map(candidate => [candidate, Number(candidate.slice(prefix.length))])
      .filter(([, version]) => Number.isSafeInteger(version) && version < catalogVersion)
      .sort((a, b) => b[1] - a[1])
      .map(([candidate]) => candidate);
  } catch {
    // Storage can be unavailable in restrictive browser modes.
  }
  const saved = readLocal(key, null);
  const previous = saved ?? olderKeys.reduce((found, olderKey) => found ?? readLocal(olderKey, null), null);
  const keep = previous && Array.isArray(previous.lines) && Number.isFinite(previous.updated_at) &&
    Date.now() - previous.updated_at < CART_TTL;
  let lines = keep ? previous.lines : [];
  let idempotencyKey = keep && typeof previous.idempotency_key === "string"
    ? previous.idempotency_key : uuid();

  function persist() {
    return writeLocal(key, { lines, idempotency_key: idempotencyKey, updated_at: Date.now() });
  }

  const migrated = !keep || Boolean(saved) || persist();
  try {
    if (migrated) olderKeys.forEach(olderKey => localStorage.removeItem(olderKey));
  } catch {
    // A newer storefront will still prefer its own versioned key.
  }

  return {
    get lines() { return lines; },
    get idempotencyKey() { return idempotencyKey; },
    update(nextLines) {
      lines = nextLines;
      idempotencyKey = uuid();
      persist();
    },
    renewKey() {
      idempotencyKey = uuid();
      persist();
    },
    persist,
  };
}

export function combineHalfPrice(rule, firstCentavos, secondCentavos) {
  if (rule === "average") {
    return Math.floor((firstCentavos + secondCentavos + 1) / 2);
  }
  return Math.max(firstCentavos, secondCentavos);
}

export function normalizeSizeName(name) {
  return String(name || "").trim().toLowerCase();
}

export function validHalfCandidates(product, selectedVariation, categoryProducts) {
  if (!product?.half_and_half || !Array.isArray(categoryProducts)) return [];
  const firstGroups = new Set((product.addon_groups || []).map(group => group.id));
  const selectedSize = selectedVariation ? normalizeSizeName(selectedVariation.name) : null;
  const out = [];
  for (const candidate of categoryProducts) {
    if (!candidate || candidate.id === product.id || !candidate.half_and_half || !candidate.is_available) continue;
    const candidateVars = (candidate.variations || []).filter(v => v.is_available);
    let matchedVar = null;
    if (selectedSize === null) {
      if ((product.variations || []).length || (candidate.variations || []).length) continue;
    } else {
      matchedVar = candidateVars.find(v => normalizeSizeName(v.name) === selectedSize) || null;
      if (!matchedVar) continue;
    }
    const hasExtraRequired = (candidate.addon_groups || []).some(
      group => group.min_select > 0 && !firstGroups.has(group.id),
    );
    if (hasExtraRequired) continue;
    out.push({ product: candidate, variation: matchedVar });
  }
  return out;
}

// The same choice as `choice_rule_key` on the server.
function choiceRuleKey(min, max) {
  if (max <= 0) return null;
  if (min >= max) return max === 1 ? "storefront.option_exact_one" : "storefront.option_exact_many";
  if (min <= 0) return max === 1 ? "storefront.option_upto_one" : "storefront.option_upto_many";
  return "storefront.option_range";
}

// In a group that accepts one option, choosing another one replaces the first.
export function keepSingleChoice(group, chosen) {
  const selected = chosen.type === "checkbox" ? chosen.checked : Number(chosen.value) > 0;
  if (!selected) return;
  for (const input of group.querySelectorAll("input")) {
    if (input === chosen) continue;
    if (input.type === "checkbox") input.checked = false;
    else if (input.type === "number") input.value = "0";
  }
}

export function showProductOptions(dialog, product, labels, onAdd, catalogContext = {}) {
  const { t, localized, money } = labels;
  // A menu published before a key existed renders nothing for it instead of an error text.
  const optional = labels.optional || t;
  const { categoryProducts = [], halfPricingRule = "highest" } = catalogContext;
  const form = dialog.querySelector("form");
  const options = dialog.querySelector("#sf-modal-options");
  const error = dialog.querySelector("#sf-modal-error");
  options.replaceChildren();
  error.hidden = true;
  dialog.querySelector("#sf-modal-title").textContent = localized(product);
  const fieldset = (label) => {
    const set = document.createElement("fieldset");
    const legend = document.createElement("legend");
    legend.textContent = label;
    set.append(legend);
    options.append(set);
    return set;
  };
  const addField = (set, caption, field) => {
    const label = document.createElement("label");
    label.className = "sf-option";
    label.append(field, document.createTextNode(caption));
    set.append(label);
  };
  const variations = product.variations.filter(variation => variation.is_available);
  let variationRadios = [];
  if (variations.length) {
    const set = fieldset(t("commerce.catalog.variations"));
    variations.forEach((variation, index) => {
      const radio = document.createElement("input");
      radio.type = "radio";
      radio.name = "variation";
      radio.value = variation.id;
      radio.checked = index === 0;
      variationRadios.push(radio);
      addField(set, localized(variation) + " · " + money(variation.price_centavos), radio);
    });
  }
  let halfSelect = null;
  let halfMap = new Map();
  let halfLabel = null;
  const currentVariation = () => {
    const selectedId = variationRadios.find(radio => radio.checked)?.value || null;
    return selectedId ? variations.find(v => v.id === selectedId) || null : null;
  };
  const populateHalves = () => {
    if (!halfSelect || !halfLabel) return;
    const prev = halfSelect.value;
    const selVar = currentVariation();
    const firstWhole = selVar ? selVar.price_centavos : product.price_centavos;
    const candidates = validHalfCandidates(product, selVar, categoryProducts);
    halfMap = new Map();
    halfSelect.replaceChildren();
    const wholeOpt = document.createElement("option");
    wholeOpt.value = "";
    wholeOpt.textContent = t("storefront.whole_item") + " · " + money(firstWhole);
    halfSelect.append(wholeOpt);
    for (const entry of candidates) {
      const secondWhole = entry.variation ? entry.variation.price_centavos : entry.product.price_centavos;
      const combined = combineHalfPrice(halfPricingRule, firstWhole, secondWhole);
      const opt = document.createElement("option");
      opt.value = entry.product.id;
      opt.textContent = localized(entry.product) + " · " + money(combined);
      halfSelect.append(opt);
      halfMap.set(entry.product.id, {
        product_id: entry.product.id,
        variation_id: entry.variation ? entry.variation.id : null,
      });
    }
    halfSelect.value = halfMap.has(prev) ? prev : "";
    halfLabel.hidden = candidates.length === 0;
  };
  if (product.half_and_half) {
    halfLabel = document.createElement("label");
    halfLabel.className = "sf-field";
    const caption = document.createElement("span");
    caption.textContent = t("storefront.half_and_half_label");
    halfSelect = document.createElement("select");
    halfSelect.name = "half_product";
    halfLabel.append(caption, halfSelect);
    options.append(halfLabel);
    populateHalves();
    variationRadios.forEach(radio => radio.addEventListener("change", populateHalves));
  }
  product.addon_groups.forEach(group => {
    const set = fieldset(localized(group));
    if (group.min_select > 0 && optional("storefront.required_badge")) {
      const badge = document.createElement("span");
      badge.className = "choice-badge";
      badge.textContent = optional("storefront.required_badge");
      set.children[0].append(" ", badge);
    }
    const ruleKey = choiceRuleKey(group.min_select, group.max_select);
    const rule = ruleKey && (optional(ruleKey) || optional("storefront.option_range"));
    if (rule) {
      const hint = document.createElement("small");
      hint.textContent = rule
        .replace("{min}", group.min_select)
        .replace("{max}", group.max_select);
      set.append(hint);
    }
    group.options.filter(option => option.is_available).forEach(option => {
      const field = document.createElement("input");
      field.type = option.max_quantity > 1 ? "number" : "checkbox";
      if (field.type === "number") {
        field.min = 0;
        field.max = option.max_quantity;
        field.value = 0;
      }
      field.dataset.optionId = option.id;
      if (group.max_select === 1) {
        field.addEventListener(field.type === "number" ? "input" : "change", () => keepSingleChoice(set, field));
      }
      const extra = option.price_centavos > 0 ? " · +" + money(option.price_centavos) : "";
      addField(set, localized(option) + extra, field);
    });
  });
  form.onsubmit = event => {
    event.preventDefault();
    const optionsById = new Map();
    options.querySelectorAll("[data-option-id]").forEach(field => {
      const quantity = field.type === "checkbox" ? Number(field.checked) : Number(field.value);
      if (quantity > 0) optionsById.set(field.dataset.optionId, quantity);
    });
    const valid = product.addon_groups.every(group => {
      const count = group.options.reduce((total, option) => total + Number(optionsById.has(option.id)), 0);
      return count >= group.min_select && count <= group.max_select;
    });
    if (!valid || (product.variations.length && !variations.length)) {
      error.textContent = t("storefront.invalid_options");
      error.hidden = false;
      return;
    }
    const variation = new FormData(form).get("variation");
    const selected = Array.from(optionsById, ([option_id, quantity]) => ({ option_id, quantity }));
    const chosenHalf = halfSelect && halfSelect.value ? halfMap.get(halfSelect.value) : null;
    const line = { product_id: product.id, variation_id: variation, quantity: 1, options: selected };
    if (chosenHalf) line.half = chosenHalf;
    if (onAdd(line)) {
      dialog.close();
    }
  };
  dialog.showModal();
}
