"use strict";

// Base script of the new front page; the sections add their own scripts beside this file.
(function () {
  document.querySelectorAll("button.copy").forEach(function (button) {
    var label = button.textContent;
    var timer = 0;
    button.addEventListener("click", function () {
      var text = button.getAttribute("data-copy");
      if (!navigator.clipboard || !navigator.clipboard.writeText) {
        return;
      }
      navigator.clipboard.writeText(text).then(function () {
        button.textContent = button.getAttribute("data-done") || label;
        if (timer) {
          clearTimeout(timer);
        }
        timer = setTimeout(function () {
          button.textContent = label;
          timer = 0;
        }, 1600);
      });
    });
  });
})();
