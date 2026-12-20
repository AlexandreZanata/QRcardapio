// Carries the optional referral code typed on /register into "Continue with Google", a plain
// link that skips the form. The server normalizes the value (a bare code or a pasted referral
// link) and keeps it with the Google flow; the `qr_ref` link cookie still wins. Without
// JavaScript the typed code applies to the form sign-up only.
const input = document.querySelector("#referral_code");
const links = document.querySelectorAll("a.google-signin[href^='/auth/google/start']");

if (input && links.length > 0) {
  const sync = () => {
    const value = input.value.trim().slice(0, input.maxLength > 0 ? input.maxLength : 200);
    links.forEach((link) => {
      const url = new URL(link.getAttribute("href"), window.location.origin);
      if (value) {
        url.searchParams.set("ref", value);
      } else {
        url.searchParams.delete("ref");
      }
      link.setAttribute("href", `${url.pathname}${url.search}`);
    });
  };

  input.addEventListener("input", sync);
  input.addEventListener("change", sync);
  sync();
}
