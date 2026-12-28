// Progressive enhancement for QR Fleet trip creation: preserves checkbox click order.
const form = document.querySelector("[data-trip-create-form]");
const orderedHost = form?.querySelector("[data-trip-ordered-inputs]");

if (form && orderedHost) {
  const order = [];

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

  document.querySelectorAll("input[data-trip-stop]").forEach((box) => {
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
}
