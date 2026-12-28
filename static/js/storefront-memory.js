const COUPON = /^[A-Za-z0-9]{3,20}$/;
const REFERRAL = /^[A-HJ-NP-Z2-9]{10}$/;

/**
 * What this browser tab remembers about the checkout: the coupon that came from the loyalty card,
 * the referral code from `#indica=`, and the last order sent without an answer.
 */
export function createCheckoutMemory(establishmentId) {
  const couponKey = "qrc:coupon:" + establishmentId;
  const refKey = "qrc:ref:" + establishmentId;
  const attemptKey = "qrc:attempt:" + establishmentId;
  // Used when the browser blocks the storage.
  const fallback = new Map();

  function read(key) {
    try {
      return sessionStorage.getItem(key) ?? fallback.get(key) ?? null;
    } catch {
      return fallback.get(key) ?? null;
    }
  }

  function write(key, value) {
    fallback.set(key, value);
    try {
      sessionStorage.setItem(key, value);
    } catch {
      // The tab still remembers it until the page is closed.
    }
  }

  function remove(key) {
    fallback.delete(key);
    try {
      sessionStorage.removeItem(key);
    } catch {
      // Nothing was stored.
    }
  }

  return {
    get coupon() {
      const saved = read(couponKey) ?? "";
      return COUPON.test(saved) ? saved.toUpperCase() : "";
    },
    /** Keeps the code when it has the format of a coupon, and says whether it did. */
    saveCoupon(code) {
      if (!COUPON.test(code)) return false;
      write(couponKey, code.toUpperCase());
      return true;
    },
    forgetCoupon: () => remove(couponKey),
    get referral() {
      const saved = read(refKey) ?? "";
      return REFERRAL.test(saved) ? saved : "";
    },
    saveReferral(code) {
      const norm = String(code ?? "").trim().toUpperCase();
      if (!REFERRAL.test(norm)) return false;
      write(refKey, norm);
      return true;
    },
    forgetReferral: () => remove(refKey),
    get attempt() {
      try {
        const saved = JSON.parse(read(attemptKey));
        return saved?.key && saved.order && saved.quote && saved.form ? saved : null;
      } catch {
        return null;
      }
    },
    saveAttempt: attempt => write(attemptKey, JSON.stringify(attempt)),
    forgetAttempt: () => remove(attemptKey),
  };
}
