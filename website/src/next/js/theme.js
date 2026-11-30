// Theme switch. The page is dark by default; the top bar's light switch sets data-theme on <html>.
// The choice is kept in localStorage under front.theme, on the device. No cookie is set.
(function () {
  "use strict";
  var KEY = "front.theme";
  var root = document.documentElement;

  function stored() {
    try {
      return window.localStorage.getItem(KEY);
    } catch (error) {
      return null;
    }
  }

  function remember(theme) {
    try {
      window.localStorage.setItem(KEY, theme);
    } catch (error) {
      return;
    }
  }

  function apply(theme) {
    root.setAttribute("data-theme", theme);
  }

  // Dark unless the reader chose light before.
  apply(stored() === "light" ? "light" : "dark");

  var button = document.querySelector(".top-theme");
  if (!button) {
    return;
  }

  function sync() {
    button.setAttribute("aria-pressed", root.getAttribute("data-theme") === "light" ? "true" : "false");
  }

  sync();
  button.addEventListener("click", function () {
    var next = root.getAttribute("data-theme") === "light" ? "dark" : "light";
    apply(next);
    remember(next);
    sync();
  });
})();
