// Small glue around htmx. No inline script is allowed by the CSP, so this is
// served from the UI origin.
(function () {
  "use strict";

  function isPoll(e) {
    var d = e.detail || {};
    var el = (d.requestConfig && d.requestConfig.elt) || d.elt;
    return el && el.hasAttribute && el.hasAttribute("data-poll") ? el : null;
  }

  // Polling pauses while the tab is hidden: the timer keeps ticking but the
  // request is cancelled, and the first tick after the tab is shown refreshes.
  document.addEventListener("htmx:beforeRequest", function (e) {
    if (isPoll(e) && document.hidden) e.preventDefault();
  });

  // A refresh must not wipe what the Reviewer is typing: skip the swap while a
  // compose form is open or any textarea holds text. The next poll retries.
  document.addEventListener("htmx:beforeSwap", function (e) {
    var el = isPoll(e);
    if (!el) return;
    if (el.querySelector("form.compose")) {
      e.detail.shouldSwap = false;
      return;
    }
    var boxes = el.querySelectorAll("textarea");
    for (var i = 0; i < boxes.length; i++) {
      if (boxes[i].value.trim() !== "" || boxes[i] === document.activeElement) {
        e.detail.shouldSwap = false;
        return;
      }
    }
  });

  document.addEventListener("click", function (e) {
    var b = e.target.closest && e.target.closest("[data-cancel]");
    var f = b && b.closest("form");
    if (f) f.remove();
  });

  document.addEventListener("click", function (e) {
    var t = e.target.closest && e.target.closest("[data-open],[data-close]");
    if (!t) return;
    if (t.hasAttribute("data-open")) {
      var d = document.getElementById(t.getAttribute("data-open"));
      if (d && d.showModal) d.showModal();
    } else {
      var dlg = t.closest("dialog");
      if (dlg) dlg.close();
    }
  });

  // A successful comment from the dialog closes it and clears the draft.
  document.addEventListener("htmx:afterRequest", function (e) {
    var el = e.detail && e.detail.elt;
    var dlg = el && el.closest && el.closest("dialog");
    if (dlg && e.detail.successful) {
      if (el.reset) el.reset();
      dlg.close();
    }
  });

  document.addEventListener("htmx:responseError", function (e) {
    // A failed background poll retries on the next tick; do not interrupt.
    if (isPoll(e)) return;
    window.alert(e.detail.xhr.responseText || "request failed");
  });

  // Hide each player's fallback sentence when the browser can play Ogg Opus.
  // htmx:load covers players that arrive in a swap.
  function hideNoSupport() {
    var audios = document.querySelectorAll("audio");
    for (var i = 0; i < audios.length; i++) {
      var sib = audios[i].nextElementSibling;
      if (sib && sib.classList.contains("audio-nosupport") &&
          audios[i].canPlayType('audio/ogg; codecs="opus"')) sib.hidden = true;
    }
  }
  document.addEventListener("htmx:load", hideNoSupport);
  hideNoSupport();

  // Chrome draws the native controls of a player blank after htmx moves it with
  // moveBefore (hx-preserve). Rebuilding them does not interrupt playback.
  document.addEventListener("htmx:afterSwap", function () {
    var kept = document.querySelectorAll("audio[hx-preserve]");
    for (var i = 0; i < kept.length; i++) {
      kept[i].controls = false;
      kept[i].controls = true;
    }
  });
})();
