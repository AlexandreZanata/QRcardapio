(() => {
  "use strict";
  const btn = document.getElementById("lcard-referral-share");
  if (!btn) return;
  const target = document.getElementById(btn.dataset.copyTarget);
  if (!target) return;
  const canShare = typeof navigator.share === "function";
  const canCopy = Boolean(navigator.clipboard?.writeText);
  if (!canShare && !canCopy) return;

  const original = btn.textContent;
  btn.hidden = false;
  btn.addEventListener("click", async () => {
    const url = target.textContent.trim();
    if (canShare) {
      try {
        await navigator.share({
          title: btn.dataset.shareTitle || "",
          text: btn.dataset.shareText || "",
          url,
        });
        return;
      } catch (err) {
        if (err?.name === "AbortError") return;
      }
    }
    try {
      await navigator.clipboard.writeText(url);
      btn.textContent = btn.dataset.copiedLabel || original;
      setTimeout(() => { btn.textContent = original; }, 2000);
    } catch {
      const range = document.createRange();
      range.selectNodeContents(target);
      const sel = window.getSelection();
      if (sel) {
        sel.removeAllRanges();
        sel.addRange(range);
      }
    }
  });
})();
