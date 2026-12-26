const EN_MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

function parseIsoDateUtc(isoDate) {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(isoDate || ""));
  if (!match) return null;
  return Date.UTC(Number(match[1]), Number(match[2]) - 1, Number(match[3]), 12, 0, 0);
}

function formatDayMonth(parts, currentLocale) {
  const norm = String(currentLocale || "").toLowerCase();
  if (norm === "en" || norm.startsWith("en-")) {
    const month = EN_MONTHS[Number(parts[1]) - 1];
    if (month) return `${parts[2]} ${month}`;
  }
  return `${parts[2]}/${parts[1]}`;
}

export function formatScheduleDateLabel(isoDate, todayIso, currentLocale, t) {
  const parts = String(isoDate || "").split("-");
  if (parts.length !== 3) return isoDate;
  const dm = formatDayMonth(parts, currentLocale);
  const targetMs = parseIsoDateUtc(isoDate);
  const todayMs = parseIsoDateUtc(todayIso);
  if (targetMs !== null && todayMs !== null) {
    const dayDiff = Math.round((targetMs - todayMs) / 86_400_000);
    if (dayDiff === 0) return `${t("storefront.today")} · ${dm}`;
    if (dayDiff === 1) return `${t("storefront.tomorrow")} · ${dm}`;
  }
  if (targetMs !== null) {
    const weekday = new Intl.DateTimeFormat(currentLocale || "pt-BR", {
      weekday: "short",
      timeZone: "UTC",
    }).format(new Date(targetMs));
    return `${weekday} · ${dm}`;
  }
  return dm;
}

export function createSchedule({
  data,
  $id,
  t,
  locale,
  request,
  configuration,
  online,
  getPinnedSlot,
  onBeforeLoad,
  onLoaded,
  onSelectionChanged,
  onSelectionCleared,
}) {
  const scheduleSection = $id("sf-schedule-section");
  const whenAsap = $id("sf-when-asap");
  const whenScheduled = $id("sf-when-scheduled");
  const scheduleFields = $id("sf-schedule-fields");
  const scheduleDate = $id("sf-schedule-date");
  const scheduleTime = $id("sf-schedule-time");
  const scheduleNote = $id("sf-schedule-note");
  const scheduleEmpty = $id("sf-schedule-empty");
  const enabled = Boolean(data.schedule?.scheduling_enabled);

  let slots = [];
  let today = "";
  let slotsLoaded = false;
  let slotsMode = "";
  let slotsErrorKey = "";
  let refusedSlotError = "";
  let missingSlotPrompt = false;
  let lastChosenSlot = "";
  let lastChosenDate = "";
  let lastChosenTime = "";
  let hasChosenSlot = false;
  let userChoseWhen = false;
  let storeKnownClosed = false;
  let selectionSeq = 0;
  let slotsController;

  const isScheduled = () => Boolean(enabled && whenScheduled?.checked);
  const currentLocale = () => (typeof locale === "function" ? locale() : "pt-BR");

  function effectiveSlots(pinnedSlot = getPinnedSlot()) {
    if (!pinnedSlot?.scheduled_for) return slots;
    if (slots.some(slot => slot.scheduled_for === pinnedSlot.scheduled_for)) return slots;
    return [...slots, pinnedSlot].sort((a, b) => a.scheduled_for.localeCompare(b.scheduled_for));
  }

  function isPinnedSelected(pinnedSlot) {
    return Boolean(pinnedSlot?.scheduled_for && hasChosenSlot && lastChosenSlot === pinnedSlot.scheduled_for);
  }

  function renderNote() {
    if (!scheduleNote) return;
    const show = Boolean(
      enabled && isScheduled() && storeKnownClosed && !slotsErrorKey && effectiveSlots().length > 0,
    );
    scheduleNote.hidden = !show;
    scheduleNote.dataset.i18n = show ? "storefront.closed_can_schedule" : "";
    scheduleNote.textContent = show ? t("storefront.closed_can_schedule") : "";
  }

  function renderEmpty(hasSlots) {
    if (!scheduleEmpty) return;
    const key = slotsErrorKey || "storefront.no_slots";
    scheduleEmpty.dataset.i18n = key;
    scheduleEmpty.textContent = t(key);
    scheduleEmpty.hidden = !isScheduled() || hasSlots || (!slotsLoaded && !slotsErrorKey);
  }

  function renderTimes(preferredSlot = "", options = {}) {
    if (!scheduleTime || !scheduleDate) return;
    const { keepMissingSelection = false, pinnedSlot = getPinnedSlot() } = options;
    const available = effectiveSlots(pinnedSlot);
    const chosenDate = scheduleDate.value;
    const matching = available.filter(slot => slot.local_date === chosenDate);
    const usePinned = Boolean(
      isPinnedSelected(pinnedSlot) && matching.some(slot => slot.scheduled_for === pinnedSlot.scheduled_for),
    );
    scheduleTime.replaceChildren();
    if (usePinned) {
      matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
      scheduleTime.value = pinnedSlot.scheduled_for;
      missingSlotPrompt = false;
    } else if (preferredSlot && matching.some(slot => slot.scheduled_for === preferredSlot)) {
      matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
      scheduleTime.value = preferredSlot;
      missingSlotPrompt = false;
    } else if (keepMissingSelection || (hasChosenSlot && preferredSlot)) {
      scheduleTime.add(new Option(t("storefront.choose_slot"), ""));
      matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
      scheduleTime.value = "";
      missingSlotPrompt = true;
      if (preferredSlot && !available.some(slot => slot.scheduled_for === preferredSlot) && !refusedSlotError && !slotsErrorKey) {
        refusedSlotError = "delivery.slot_unavailable";
      }
    } else {
      matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
      scheduleTime.value = matching.length ? matching[0].scheduled_for : "";
      missingSlotPrompt = false;
    }
  }

  function renderDates(preferredSlot = "", options = {}) {
    if (!scheduleDate || !scheduleFields || !scheduleEmpty) return;
    const { keepMissingSelection = false, pinnedSlot = getPinnedSlot() } = options;
    const previousDate = scheduleDate.value;
    const available = effectiveSlots(pinnedSlot);
    const usePinned = isPinnedSelected(pinnedSlot);
    const matchedDate = preferredSlot
      ? available.find(slot => slot.scheduled_for === preferredSlot)?.local_date || ""
      : "";
    const dates = [...new Set(available.map(slot => slot.local_date))];
    scheduleDate.replaceChildren();
    dates.forEach(date => {
      scheduleDate.add(new Option(formatScheduleDateLabel(date, today, currentLocale(), t), date));
    });
    const hasSlots = dates.length > 0;
    scheduleFields.hidden = !isScheduled() || !hasSlots;
    renderEmpty(hasSlots);
    renderNote();
    if (hasSlots) {
      const nextDate = usePinned && dates.includes(pinnedSlot.local_date)
        ? pinnedSlot.local_date
        : matchedDate || (dates.includes(lastChosenDate) ? lastChosenDate
          : dates.includes(previousDate) ? previousDate : dates[0]);
      scheduleDate.value = nextDate;
      const lostDay = Boolean(lastChosenDate && !dates.includes(lastChosenDate));
      renderTimes(preferredSlot, { keepMissingSelection: keepMissingSelection || lostDay, pinnedSlot });
    } else if (scheduleTime) {
      scheduleTime.replaceChildren();
      scheduleTime.value = "";
      if (keepMissingSelection || (hasChosenSlot && preferredSlot)) {
        missingSlotPrompt = true;
        if (preferredSlot && !available.some(slot => slot.scheduled_for === preferredSlot) && !refusedSlotError && !slotsErrorKey) {
          refusedSlotError = "delivery.slot_unavailable";
        }
      }
    }
  }

  function updateVisibility() {
    if (!scheduleSection) return;
    scheduleSection.hidden = !enabled;
    const hasSlots = effectiveSlots().length > 0;
    if (scheduleFields && scheduleEmpty) {
      scheduleFields.hidden = !isScheduled() || !hasSlots;
      renderEmpty(hasSlots);
    }
    renderNote();
  }

  async function load(options = {}) {
    if (!enabled || !scheduleSection) return;
    const { probe = false } = options;
    const startSeq = selectionSeq;
    const startPreferred = options.preferred ?? (hasChosenSlot ? lastChosenSlot : "");
    const startKeepMissing = options.keepMissing ?? hasChosenSlot;
    slotsController?.abort();
    onBeforeLoad();
    const controller = new AbortController();
    slotsController = controller;
    const mode = configuration().mode;
    const pinnedSlot = getPinnedSlot();
    slotsErrorKey = "";

    const applyResult = () => {
      const changedDuringLoad = selectionSeq !== startSeq;
      const resolvedPreferred = changedDuringLoad
        ? (hasChosenSlot ? scheduleTime?.value || "" : "")
        : startPreferred;
      const resolvedKeepMissing = changedDuringLoad ? hasChosenSlot : startKeepMissing;
      if (isScheduled() || !probe) {
        renderDates(resolvedPreferred, { keepMissingSelection: resolvedKeepMissing, pinnedSlot });
      } else {
        updateVisibility();
      }
      onLoaded();
    };

    if (!online()) {
      slots = [];
      slotsLoaded = false;
      slotsMode = mode;
      slotsErrorKey = "storefront.offline";
      applyResult();
      return;
    }
    try {
      const { response, body } = await request(
        "/slots?mode=" + encodeURIComponent(mode),
        undefined,
        { signal: controller.signal },
      );
      if (controller.signal.aborted) return;
      if (response.ok && Array.isArray(body.slots)) {
        slots = body.slots;
        slotsLoaded = true;
        slotsMode = mode;
        slotsErrorKey = "";
        if (typeof body.today === "string" && body.today) today = body.today;
        if (typeof body.open_now === "boolean") storeKnownClosed = !body.open_now;
        if (!isScheduled() && !userChoseWhen && body.open_now === false && effectiveSlots(pinnedSlot).length > 0 && whenScheduled) {
          whenScheduled.checked = true;
          if (whenAsap) whenAsap.checked = false;
          updateVisibility();
        }
      } else {
        slots = [];
        slotsLoaded = false;
        slotsMode = mode;
        slotsErrorKey = body.code || (response.status === 429 ? "error.rate_limited" : "error.internal");
      }
    } catch {
      if (controller.signal.aborted) return;
      slots = [];
      slotsLoaded = false;
      slotsMode = mode;
      slotsErrorKey = online() ? "error.internal" : "storefront.offline";
    }
    if (controller.signal.aborted) return;
    applyResult();
  }

  function bindEvents() {
    whenAsap?.addEventListener("change", () => {
      userChoseWhen = true;
      refusedSlotError = "";
      missingSlotPrompt = false;
      slotsController?.abort();
      updateVisibility();
      onSelectionChanged();
    });
    whenScheduled?.addEventListener("change", () => {
      userChoseWhen = true;
      updateVisibility();
      onBeforeLoad();
      load();
    });
    whenScheduled?.addEventListener("click", () => {
      if (isScheduled() && slotsErrorKey) load();
    });
    scheduleDate?.addEventListener("change", () => {
      selectionSeq += 1;
      lastChosenDate = scheduleDate.value;
      refusedSlotError = "";
      missingSlotPrompt = false;
      const matching = effectiveSlots().filter(slot => slot.local_date === lastChosenDate);
      if (scheduleTime) {
        scheduleTime.replaceChildren();
        matching.forEach(slot => scheduleTime.add(new Option(slot.local_time, slot.scheduled_for)));
        if (matching.length) {
          const sameClock = hasChosenSlot && lastChosenTime
            ? matching.find(slot => slot.local_time === lastChosenTime)
            : null;
          scheduleTime.value = sameClock ? sameClock.scheduled_for : matching[0].scheduled_for;
          if (hasChosenSlot) lastChosenSlot = scheduleTime.value;
          onSelectionChanged();
          return;
        }
        scheduleTime.value = "";
      }
      onSelectionCleared();
    });
    scheduleTime?.addEventListener("change", () => {
      selectionSeq += 1;
      if (scheduleTime.value) {
        hasChosenSlot = true;
        lastChosenSlot = scheduleTime.value;
        lastChosenDate = scheduleDate?.value || lastChosenDate;
        const match = effectiveSlots().find(slot => slot.scheduled_for === scheduleTime.value);
        lastChosenTime = match?.local_time ||
          Array.from(scheduleTime.options || []).find(opt => opt.value === scheduleTime.value)?.text || "";
        refusedSlotError = "";
        missingSlotPrompt = false;
        slotsErrorKey = "";
        onSelectionChanged();
      } else {
        hasChosenSlot = true;
        lastChosenSlot = "";
        lastChosenTime = "";
        refusedSlotError = "";
        onSelectionCleared();
      }
    });
  }

  return {
    enabled,
    isScheduled,
    selectedSlot: () => (isScheduled() ? scheduleTime?.value || "" : ""),
    hasSlots: () => effectiveSlots().length > 0,
    emptyConfirmed: () => Boolean(slotsLoaded && !slotsErrorKey && effectiveSlots().length === 0),
    errorKey: () => refusedSlotError || slotsErrorKey,
    setStoreKnownClosed(closed) { storeKnownClosed = closed; },
    tryAutoSwitchClosed() {
      storeKnownClosed = true;
      if (!enabled || isScheduled() || userChoseWhen || !whenScheduled) return "none";
      const mode = configuration().mode;
      if (slotsLoaded && !slotsErrorKey && slotsMode === mode && effectiveSlots().length === 0) {
        return "none";
      }
      if (slotsMode === mode && slotsErrorKey) return "none";
      whenScheduled.checked = true;
      if (whenAsap) whenAsap.checked = false;
      updateVisibility();
      if (slotsLoaded && slotsMode === mode && !slotsErrorKey && effectiveSlots().length > 0) {
        renderDates(hasChosenSlot ? lastChosenSlot : "", { keepMissingSelection: hasChosenSlot });
        return "switched";
      }
      load();
      return "loading";
    },
    onOpen() {
      updateVisibility();
      if (!enabled || !scheduleSection) return false;
      if (isScheduled()) {
        load();
        return true;
      }
      if (!userChoseWhen) {
        load({ probe: true });
        return true;
      }
      return false;
    },
    onModeChange(sectionHidden) {
      if (sectionHidden || !enabled || !scheduleSection) return false;
      if (isScheduled()) {
        load();
        return true;
      }
      if (!userChoseWhen) {
        load({ probe: true });
        return true;
      }
      return false;
    },
    reconnect() {
      if (enabled && isScheduled() && (slotsErrorKey || !effectiveSlots().length)) {
        load();
        return true;
      }
      return false;
    },
    renderNote,
    updateVisibility,
    refreshLabels() {
      updateVisibility();
      if (scheduleDate?.options?.length) {
        const selectedDate = scheduleDate.value;
        Array.from(scheduleDate.options).forEach(opt => {
          opt.text = formatScheduleDateLabel(opt.value, today, currentLocale(), t);
        });
        scheduleDate.value = selectedDate;
      }
      if (missingSlotPrompt && scheduleTime?.options?.[0]?.value === "") {
        scheduleTime.options[0].text = t("storefront.choose_slot");
      }
    },
    captureForSubmit() {
      userChoseWhen = true;
      if (!isScheduled() || !scheduleTime?.value) return null;
      const value = scheduleTime.value;
      const chosenSlot = effectiveSlots().find(slot => slot.scheduled_for === value) || {
        scheduled_for: value,
        local_date: scheduleDate?.value || "",
        local_time: Array.from(scheduleTime.options || []).find(opt => opt.value === value)?.text || "",
      };
      hasChosenSlot = true;
      lastChosenSlot = chosenSlot.scheduled_for;
      lastChosenDate = chosenSlot.local_date || lastChosenDate;
      lastChosenTime = chosenSlot.local_time || lastChosenTime;
      userChoseWhen = true;
      return chosenSlot;
    },
    restoreAttempt(attempt) {
      for (const [name, value] of Object.entries(attempt.form)) {
        if (name === "when") {
          userChoseWhen = true;
          if (whenScheduled) whenScheduled.checked = value === "scheduled";
          if (whenAsap) whenAsap.checked = value !== "scheduled";
        } else if (name === "scheduled_for" && value) {
          lastChosenSlot = value;
          hasChosenSlot = true;
        } else if (name === "schedule_date" && value) {
          lastChosenDate = value;
        }
      }
      if (attempt.slot?.scheduled_for) {
        lastChosenSlot = attempt.slot.scheduled_for;
        lastChosenDate = attempt.slot.local_date || lastChosenDate;
        lastChosenTime = attempt.slot.local_time || lastChosenTime;
        hasChosenSlot = true;
        userChoseWhen = true;
        renderDates(lastChosenSlot, { pinnedSlot: attempt.slot });
      }
      updateVisibility();
    },
    markRefused() {
      refusedSlotError = "delivery.slot_unavailable";
      hasChosenSlot = true;
      lastChosenSlot = scheduleTime?.value || lastChosenSlot;
      lastChosenDate = scheduleDate?.value || lastChosenDate;
      load({ preferred: lastChosenSlot, keepMissing: true });
    },
    reset() {
      refusedSlotError = "";
      missingSlotPrompt = false;
      hasChosenSlot = false;
      lastChosenSlot = "";
      lastChosenDate = "";
      lastChosenTime = "";
      userChoseWhen = false;
      updateVisibility();
    },
    abort() { slotsController?.abort(); },
    bindEvents,
  };
}
