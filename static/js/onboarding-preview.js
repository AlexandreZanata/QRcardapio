// Live preview of the menu header while the owner fills in onboarding.
const preview = document.querySelector("[data-onboarding-preview]");
const form = document.querySelector("[data-onboarding-form]");

const slugify = (value) =>
  value
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 64);

if (preview && form) {
  const field = (id) => form.querySelector(`#${id}`);
  const part = (name) => preview.querySelector(`[data-preview-${name}]`);
  const phone = preview.querySelector(".journey-preview-phone");

  const show = (name, value) => {
    const text = value.trim();
    part(name).textContent = text;
    preview.querySelector(`[data-preview-fallback="${name}"]`).hidden = text !== "";
  };

  const render = () => {
    const name = field("name")?.value ?? "";
    show("name", name);
    show("description", field("description")?.value ?? "");
    part("initial").textContent = name.trim().charAt(0).toUpperCase();
    part("slug").textContent = slugify(field("slug")?.value ?? "") || slugify(name) || "…";
    const color = field("accent_color")?.value ?? "";
    if (/^#[0-9a-f]{6}$/i.test(color)) {
      phone.style.setProperty("--preview-accent", color);
    }
  };

  form.addEventListener("input", render);
  form.addEventListener("change", render);
  render();
}
