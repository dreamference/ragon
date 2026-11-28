/* Plays the hero demo recording: timed text frames ({"frames": [{"t": ms, "text": "..."}]}) from the slot's data-src.
   Under reduced motion the slot shows the last frame, static. Loads nothing from other hosts. */
(function () {
  "use strict";

  function show(screen, frame) {
    screen.textContent = frame && typeof frame.text === "string" ? frame.text : "";
  }

  function play(slot, frames) {
    var screen = slot.querySelector("[data-demo-screen]") || slot;
    if (!frames.length) { return; }
    var reduce = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (reduce) {
      show(screen, frames[frames.length - 1]);
      slot.setAttribute("data-demo-state", "static");
      return;
    }
    slot.setAttribute("data-demo-state", "playing");
    var start = Number(frames[0].t) || 0;
    frames.forEach(function (frame, index) {
      var delay = Math.max(0, (Number(frame.t) || 0) - start);
      setTimeout(function () {
        show(screen, frame);
        if (index === frames.length - 1) { slot.setAttribute("data-demo-state", "done"); }
      }, delay);
    });
  }

  function load(slot) {
    var src = slot.getAttribute("data-src");
    if (!src || src.charAt(0) !== "/" || src.charAt(1) === "/") { return; }
    fetch(src, { credentials: "same-origin" })
      .then(function (response) { return response.ok ? response.json() : { frames: [] }; })
      .then(function (data) { play(slot, Array.isArray(data.frames) ? data.frames : []); })
      .catch(function () {});
  }

  function start() {
    var slot = document.getElementById("hero-demo");
    if (slot) { load(slot); }
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start);
  } else {
    start();
  }
})();
