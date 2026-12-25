// Isolated Courier PWA helper: registers establishment-scoped service worker and sets idempotency keys.
const appRoot = document.querySelector("[data-courier-app]");
if (appRoot) {
  if ("serviceWorker" in navigator) {
    navigator.serviceWorker.register("/courier/sw.js", { scope: "/courier" }).catch(() => {
      // Offline shell caching is progressive enhancement only.
    });
  }

  document.querySelectorAll("form[data-courier-transition-form]").forEach((form) => {
    const keyInput = form.querySelector('input[name="idempotency_key"]');
    if (keyInput && !keyInput.value) {
      keyInput.value = crypto.randomUUID
        ? crypto.randomUUID()
        : `${Date.now()}-${Math.random().toString(36).slice(2)}`;
    }
  });

  // Optional foreground-only location sharing (integer microdegrees; never runs in background).
  // The attribute exists only for an opted-in courier with an assigned delivery.
  const csrf = appRoot.dataset.locationCsrf || "";
  if (csrf && "geolocation" in navigator) {
    let timerId = null;
    let stopped = false;

    const showMessage = (name) => {
      appRoot.querySelectorAll("[data-location-message]").forEach((message) => {
        message.hidden = message.dataset.locationMessage !== name;
      });
    };

    const pause = () => {
      window.clearInterval(timerId);
      timerId = null;
    };

    // Final until the page is reloaded: the phone must not keep reading its position.
    const stop = (message) => {
      stopped = true;
      pause();
      document.removeEventListener("visibilitychange", syncVisibility);
      showMessage(message);
    };

    const canShare = () => !stopped && document.visibilityState === "visible";

    const sendPosition = () => {
      if (!canShare()) return;
      navigator.geolocation.getCurrentPosition(
        (pos) => {
          if (!canShare()) return;
          showMessage("");
          const body = new URLSearchParams({
            _csrf: csrf,
            latitude_e6: String(Math.round(pos.coords.latitude * 1_000_000)),
            longitude_e6: String(Math.round(pos.coords.longitude * 1_000_000)),
            accuracy_m: String(Math.max(0, Math.round(pos.coords.accuracy || 0))),
          });
          fetch("/courier/location", {
            method: "POST",
            headers: { "Content-Type": "application/x-www-form-urlencoded" },
            body,
            credentials: "same-origin",
          })
            .then((response) => {
              // 404: no assigned delivery. 403 or a redirect: consent, access or session ended.
              if (response.redirected || response.status === 403 || response.status === 404) {
                stop("stopped");
              }
            })
            .catch(() => {
              // Transient network failures are ignored; only last position matters.
            });
        },
        (error) => {
          if (stopped) return;
          if (error.code === error.PERMISSION_DENIED) stop("blocked");
          else showMessage("blocked");
        },
        { enableHighAccuracy: false, maximumAge: 15000, timeout: 10000 }
      );
    };

    const syncVisibility = () => {
      if (document.visibilityState !== "visible") {
        pause();
      } else if (timerId === null && !stopped) {
        timerId = window.setInterval(sendPosition, 20000);
        sendPosition();
      }
    };

    document.addEventListener("visibilitychange", syncVisibility);
    syncVisibility();
  }
}
