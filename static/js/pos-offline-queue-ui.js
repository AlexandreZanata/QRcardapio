// Queue banners, "Vendas para resolver" cards, and sale-form error display.
import { describeSaleEntry } from "./pos-offline-describe.js";
import { loadQueue, removeSale, saveSale } from "./pos-queue.js";

export function createQueueUi(refs, state, deps) {
  const { t, fmt, storage, estId, meta, pageOperatorId, lookup, onReloadIntoForm, onFlushQueue } = deps;
  const {
    queueWrap,
    banner,
    bannerText,
    retryBtn,
    sessionEndedBox,
    unitChangedBox,
    unknownBox,
    unknownText,
    otherBanner,
    otherText,
    otherCard,
    otherList,
    sentBanner,
    sentHeading,
    sentList,
    queueErr,
    attentionCard,
    attentionList,
    saleErr,
    mismatchBox,
    mismatchLink,
    priceBox,
    priceReloadBtn,
  } = refs;

  const operatorLabel = (opId) => meta.operator_codes?.[opId] || opId;

  const setQueueError = (key, rawMessage = "") => {
    if (!queueErr) return;
    const text = rawMessage || (key ? t(key) : "");
    if (key && !rawMessage) queueErr.dataset.i18n = key;
    else delete queueErr.dataset.i18n;
    queueErr.textContent = text;
    queueErr.hidden = !text;
  };

  const showSaleError = (key, { receiptId = null, rawMessage = "", priceReloadHandler = null } = {}) => {
    if (!saleErr) return;
    state.formStopShown = false;
    const text = rawMessage || (key ? t(key) : "");
    if (key && !rawMessage) saleErr.dataset.i18n = key;
    else delete saleErr.dataset.i18n;
    saleErr.textContent = text;
    saleErr.hidden = !text;

    if (mismatchBox && mismatchLink) {
      if (receiptId) {
        mismatchLink.href = `/dashboard/pos/receipts/${encodeURIComponent(receiptId)}`;
        mismatchBox.hidden = false;
      } else {
        mismatchBox.hidden = true;
      }
    }
    if (priceBox && priceReloadBtn) {
      if (priceReloadHandler) {
        state.priceReloadHandler = priceReloadHandler;
        priceBox.hidden = false;
      } else {
        state.priceReloadHandler = null;
        priceBox.hidden = true;
      }
    }
  };

  const renderSentReceipts = () => {
    if (!sentBanner || !sentHeading || !sentList) return;
    if (state.sentReceipts.length === 0) {
      sentBanner.hidden = true;
      return;
    }
    const key = state.sentReceipts.length === 1 ? "pos.offline.sent_one" : "pos.offline.sent_many";
    sentHeading.dataset.i18n = key;
    sentHeading.dataset.i18nArgs = JSON.stringify({ count: state.sentReceipts.length });
    sentHeading.textContent = t(key, { count: state.sentReceipts.length });
    sentList.replaceChildren();
    for (const r of state.sentReceipts) {
      const a = document.createElement("a");
      a.className = "btn btn-secondary btn-sm pos-touch";
      a.href = `/dashboard/pos/receipts/${encodeURIComponent(r.receipt_id)}`;
      a.textContent = `#${r.receipt_number} · ${fmt(r.total_centavos)}`;
      sentList.append(a);
    }
    sentBanner.hidden = false;
  };

  const buildQueueItem = (item, isOtherOperator, openDiscardDialog) => {
    const card = document.createElement("article");
    card.className = "pos-queue-item";
    const head = document.createElement("div");
    head.className = "pos-sale-top";
    const strong = document.createElement("strong");
    strong.textContent = isOtherOperator
      ? `${operatorLabel(item.operatorId)} — ${fmt(item.entry.total)}`
      : fmt(item.entry.total);
    head.append(strong);
    card.append(head);

    const locale = window.QRI18n?.getActiveLocale?.() || "pt-BR";
    const desc = describeSaleEntry(item, lookup, { t, fmt, locale, timeZone: meta.time_zone });
    if (desc.items.length > 0 || desc.soldTime || desc.paidText) {
      const metaWrap = document.createElement("div");
      metaWrap.className = "pos-queue-meta";
      if (desc.items.length > 0) {
        const ul = document.createElement("ul");
        ul.className = "pos-queue-items";
        for (const label of desc.items) {
          const li = document.createElement("li");
          li.textContent = label;
          ul.append(li);
        }
        metaWrap.append(ul);
      }
      const details = [];
      if (desc.soldTime) details.push(`${t("pos.offline.sold_time")} ${desc.soldTime}`);
      if (desc.paidText) details.push(`${t("pos.offline.paid_with")} ${desc.paidText}`);
      if (details.length > 0) {
        const line = document.createElement("span");
        line.textContent = details.join(" · ");
        metaWrap.append(line);
      }
      card.append(metaWrap);
    }

    if (item.entry.error) {
      const reason = document.createElement("p");
      reason.className = "field-hint";
      if (item.entry.error === "pos.error.tender_mismatch") {
        if (desc.currentTotal !== null && desc.currentTotal !== item.entry.total) {
          reason.textContent = t("pos.offline.price_changed_detail", {
            old: desc.oldTotalText,
            new: desc.newTotalText,
          });
        } else {
          reason.textContent = t("pos.offline.price_changed");
        }
      } else {
        reason.textContent = t(item.entry.error) || t("pos.offline.refused_other");
      }
      card.append(reason);
    }

    const actions = document.createElement("div");
    actions.className = "pos-queue-actions";

    if (item.entry.error === "pos.error.idempotency_mismatch") {
      if (item.entry.receipt_id) {
        const link = document.createElement("a");
        link.className = "btn btn-secondary btn-sm pos-touch";
        link.href = `/dashboard/pos/receipts/${encodeURIComponent(item.entry.receipt_id)}`;
        link.textContent = t("pos.action.receipt");
        actions.append(link);
      }
      const dropBtn = document.createElement("button");
      dropBtn.type = "button";
      dropBtn.className = "btn btn-secondary btn-sm pos-touch";
      dropBtn.textContent = t("pos.offline.remove_from_list");
      dropBtn.addEventListener("click", () => {
        removeSale(storage, item.storageKey);
        renderQueue(openDiscardDialog);
      });
      actions.append(dropBtn);
      card.append(actions);
      return card;
    }

    if (item.entry.error === "pos.error.session_not_open" && state.openSessions.length > 0) {
      const select = document.createElement("select");
      select.className = "dashboard-control pos-touch";
      const labelText = t("pos.offline.choose_drawer");
      if (labelText) {
        select.setAttribute("aria-label", labelText);
        select.dataset.i18nAria = "pos.offline.choose_drawer";
      }
      for (const s of state.openSessions) {
        const opt = document.createElement("option");
        opt.value = s.id;
        opt.textContent = s.label;
        select.append(opt);
      }
      const moveBtn = document.createElement("button");
      moveBtn.type = "button";
      moveBtn.className = "btn btn-secondary btn-sm pos-touch";
      moveBtn.disabled = !state.isOnline;
      moveBtn.dataset.posOnlineOnly = "";
      moveBtn.textContent = t("pos.offline.send_other_drawer");
      moveBtn.addEventListener("click", () => {
        const updatedFields = item.entry.fields.map(([k, v]) =>
          k === "cash_session_id" ? [k, select.value] : [k, v],
        );
        saveSale(storage, estId, item.operatorId, item.idempotencyKey, {
          ...item.entry,
          fields: updatedFields,
          state: "waiting",
          error: null,
        });
        renderQueue(openDiscardDialog);
        onFlushQueue();
      });
      actions.append(select, moveBtn);
    }

    const reregBtn = document.createElement("button");
    reregBtn.type = "button";
    reregBtn.className = "btn btn-secondary btn-sm pos-touch";
    reregBtn.dataset.posReregister = "";
    reregBtn.disabled = !state.isOnline;
    reregBtn.textContent = isOtherOperator ? t("pos.offline.open_in_form") : t("pos.offline.reregister");
    reregBtn.addEventListener("click", () => onReloadIntoForm(item));
    actions.append(reregBtn);

    const discBtn = document.createElement("button");
    discBtn.type = "button";
    discBtn.className = "btn btn-secondary btn-sm pos-touch";
    discBtn.textContent = t("pos.offline.discard_button");
    discBtn.addEventListener("click", () => openDiscardDialog(item));
    actions.append(discBtn);

    card.append(actions);
    return card;
  };

  const renderQueue = (openDiscardDialog = () => {}) => {
    const { entries, unknownCount } = loadQueue(storage, estId);
    const ownWaiting = entries.filter(
      (i) => i.entry.state === "waiting" && i.operatorId === pageOperatorId,
    );
    const otherEntries = entries.filter((i) => i.operatorId !== pageOperatorId);
    const attention = entries.filter(
      (i) => i.entry.state === "attention" && i.operatorId === pageOperatorId,
    );

    if (banner && bannerText) {
      const waitingTotal = entries.filter((i) => i.entry.state === "waiting").length;
      const pendingDiscards = entries.filter(
        (i) => i.entry.state === "discarding" && (i.operatorId === pageOperatorId || meta.can_manage),
      ).length;
      if (!state.isOnline || waitingTotal > 0 || state.rateLimited) {
        let key;
        if (!state.isOnline) {
          key =
            waitingTotal === 0
              ? "pos.offline.banner_no_sales"
              : waitingTotal === 1
                ? "pos.offline.banner_one"
                : "pos.offline.banner_many";
        } else if (state.rateLimited && waitingTotal > 0) {
          key = "pos.offline.rate_limited";
        } else {
          key = waitingTotal === 1 ? "pos.offline.waiting_one" : "pos.offline.waiting_many";
        }
        bannerText.dataset.i18n = key;
        bannerText.dataset.i18nArgs = JSON.stringify({ count: waitingTotal });
        bannerText.textContent = t(key, { count: waitingTotal });
        banner.hidden = false;
        if (retryBtn) retryBtn.hidden = waitingTotal + pendingDiscards === 0;
      } else {
        banner.hidden = true;
      }
    }

    if (unknownBox && unknownText) {
      if (unknownCount > 0) {
        const key = unknownCount === 1 ? "pos.offline.unknown_one" : "pos.offline.unknown_many";
        unknownText.dataset.i18n = key;
        unknownText.dataset.i18nArgs = JSON.stringify({ count: unknownCount });
        unknownText.textContent = t(key, { count: unknownCount });
        unknownBox.hidden = false;
      } else {
        unknownBox.hidden = true;
      }
    }

    if (otherBanner && otherText) {
      if (otherEntries.length > 0) {
        const names = [...new Set(otherEntries.map((i) => operatorLabel(i.operatorId)))].join(", ");
        const key = otherEntries.length === 1 ? "pos.offline.other_one" : "pos.offline.other_many";
        otherText.dataset.i18n = key;
        otherText.dataset.i18nArgs = JSON.stringify({ count: otherEntries.length, name: names });
        otherText.textContent = t(key, { count: otherEntries.length, name: names });
        otherBanner.hidden = false;
      } else {
        otherBanner.hidden = true;
      }
    }

    if (otherCard && otherList) {
      if (meta.can_manage && otherEntries.length > 0) {
        otherList.replaceChildren();
        for (const item of otherEntries) {
          otherList.append(buildQueueItem(item, true, openDiscardDialog));
        }
        otherCard.hidden = false;
      } else {
        otherCard.hidden = true;
      }
    }

    if (attentionCard && attentionList) {
      if (attention.length > 0) {
        attentionList.replaceChildren();
        for (const item of attention) {
          attentionList.append(buildQueueItem(item, false, openDiscardDialog));
        }
        attentionCard.hidden = false;
      } else {
        attentionCard.hidden = true;
      }
    }

    if (sessionEndedBox) sessionEndedBox.hidden = !state.sessionEnded;
    if (unitChangedBox) unitChangedBox.hidden = !state.unitChanged;
    renderSentReceipts();
    if (queueWrap) {
      for (const el of queueWrap.querySelectorAll("[data-pos-reregister]")) {
        el.disabled = !state.isOnline;
      }
    }
    return { entries, ownWaiting };
  };

  return { renderQueue, renderSentReceipts, setQueueError, showSaleError };
}
