// Tooltips and locale formats for QR Analytics. The data tables stay the source of the values.

const ACTIVE = "is-active";

function attachTooltip(chart) {
  const tooltip = chart.querySelector("[data-analytics-tooltip]");
  const scroller = chart.querySelector(".analytics-chart-scroll");
  const columns = [...chart.querySelectorAll("[data-analytics-row]")];
  const headers = [...chart.querySelectorAll("thead th")];
  const rows = [...chart.querySelectorAll("tbody tr")];
  if (!tooltip || !scroller || columns.length === 0) return;
  let current = -1;
  let byKeyboard = false;

  const hide = () => {
    columns[current]?.classList.remove(ACTIVE);
    current = -1;
    tooltip.hidden = true;
  };

  const show = (index) => {
    const column = columns[index];
    if (!column) return;
    columns[current]?.classList.remove(ACTIVE);
    current = index;
    column.classList.add(ACTIVE);
    const [date, ...values] = [...rows[index].cells].map((cell) => cell.textContent.trim());
    const lines = values.map((value, at) => `${headers[at + 1].textContent.trim()}: ${value}`);
    tooltip.hidden = false;
    tooltip.textContent = [date, ...lines].join("\n");

    const frame = chart.getBoundingClientRect();
    const target = column.getBoundingClientRect();
    const center = target.left + target.width / 2 - frame.left;
    const left = Math.min(
      Math.max(center - tooltip.offsetWidth / 2, 0),
      frame.width - tooltip.offsetWidth,
    );
    tooltip.style.transform = `translate(${left}px, ${scroller.offsetTop}px)`;
  };

  scroller.addEventListener("pointermove", (event) => {
    byKeyboard = false;
    const column = event.target.closest("[data-analytics-row]");
    if (column) show(Number(column.dataset.analyticsRow));
    else hide();
  });
  scroller.addEventListener("pointerdown", (event) => {
    const column = event.target.closest("[data-analytics-row]");
    if (column) show(Number(column.dataset.analyticsRow));
  });
  scroller.addEventListener("pointerleave", hide);
  // Scrolling to the column chosen with the keyboard must not close its tooltip.
  scroller.addEventListener("scroll", () => (byKeyboard ? show(current) : hide()), {
    passive: true,
  });

  // One tab stop per chart. The arrow keys walk through its columns.
  scroller.tabIndex = 0;
  scroller.setAttribute("role", "group");
  scroller.setAttribute("aria-labelledby", scroller.dataset.analyticsTitle);
  scroller.setAttribute("aria-describedby", scroller.dataset.analyticsHint);
  scroller.addEventListener("blur", hide);
  scroller.addEventListener("keydown", (event) => {
    const last = columns.length - 1;
    const next = {
      ArrowRight: current < 0 ? 0 : Math.min(current + 1, last),
      ArrowLeft: current < 0 ? last : Math.max(current - 1, 0),
      Home: 0,
      End: last,
    }[event.key];
    if (event.key === "Escape") hide();
    if (next === undefined) return;
    event.preventDefault();
    byKeyboard = true;
    columns[next].scrollIntoView({ block: "nearest", inline: "nearest" });
    show(next);
  });
}

function formatDates(locale) {
  const iso = locale === "en";
  for (const time of document.querySelectorAll("[data-analytics-date]")) {
    const [year, month, day] = time.dateTime.split("-");
    time.textContent = iso ? time.dateTime : `${day}/${month}/${year}`;
  }
  for (const time of document.querySelectorAll("[data-analytics-month]")) {
    const [year, month] = time.dateTime.split("-");
    time.textContent = iso ? time.dateTime : `${month}/${year}`;
  }
  for (const time of document.querySelectorAll("[data-analytics-datetime]")) {
    const [datePart, timePart] = time.dateTime.split("T");
    if (!datePart || !timePart) continue;
    const [year, month, day] = datePart.split("-");
    time.textContent = iso ? `${datePart} ${timePart}` : `${day}/${month}/${year} ${timePart}`;
  }
  for (const label of document.querySelectorAll("[data-analytics-day]")) {
    const [, month, day] = label.dataset.analyticsDay.split("-");
    label.textContent = iso ? `${month}-${day}` : `${day}/${month}`;
  }
}

function formatRates(locale) {
  for (const rate of document.querySelectorAll("[data-bps]")) {
    const bps = Number(rate.dataset.bps);
    const tenths = Math.round(Math.abs(bps) / 10);
    const sign = bps < 0 && tenths > 0 ? "-" : bps > 0 && "signed" in rate.dataset ? "+" : "";
    const mark = locale === "en" ? "." : ",";
    rate.textContent = `${sign}${Math.floor(tenths / 10)}${mark}${tenths % 10}%`;
  }
}

function formatDurations() {
  for (const el of document.querySelectorAll("[data-seconds]")) {
    const secs = Number(el.dataset.seconds);
    if (!Number.isFinite(secs) || secs < 0) {
      el.textContent = "—";
      continue;
    }
    const minutes = Math.round(secs / 60);
    if (minutes <= 0) el.textContent = "< 1 min";
    else if (minutes < 60) el.textContent = `${minutes} min`;
    else el.textContent = `${Math.floor(minutes / 60)} h ${String(minutes % 60).padStart(2, "0")}`;
  }
}

for (const chart of document.querySelectorAll("[data-analytics-chart]")) attachTooltip(chart);

window.addEventListener("qr:langchange", (event) => {
  formatDates(event.detail.locale);
  formatRates(event.detail.locale);
  formatDurations();
});
