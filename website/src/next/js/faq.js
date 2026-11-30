// FAQ: every entry starts closed. Opening one eases in unless the visitor asks for reduced motion;
// closing and the no-motion path use the browser's own toggle.
(function () {
  "use strict";
  var reduceMotion = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  document.querySelectorAll("#faq details").forEach(function (item) {
    item.open = false;
    var summary = item.querySelector("summary");
    var answer = item.querySelector("p");
    if (!summary || !answer || reduceMotion || typeof answer.animate !== "function") {
      return;
    }
    summary.addEventListener("click", function (event) {
      event.preventDefault();
      if (item.open) {
        item.open = false;
        return;
      }
      item.open = true;
      answer.animate(
        [
          { opacity: 0, transform: "translateY(-6px)" },
          { opacity: 1, transform: "translateY(0)" }
        ],
        { duration: 220, easing: "ease-out" }
      );
    });
  });
})();
