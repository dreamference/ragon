// Only the button is on the page; the panel is fetched on the first click.
(function () {
  "use strict";
  var root = document.getElementById("assist");
  if (!root || !window.fetch || !window.AbortController) {
    return;
  }
  var opener = root.querySelector(".assist-open");
  var loading = false;

  function load() {
    if (loading) {
      return;
    }
    loading = true;
    fetch(root.getAttribute("data-panel"), { credentials: "omit" }).then(function (response) {
      if (!response.ok) {
        throw new Error("no panel");
      }
      return response.text();
    }).then(function (markup) {
      // Our own static file; answers are never parsed as markup.
      root.insertAdjacentHTML("beforeend", markup);
      var style = document.createElement("link");
      style.rel = "stylesheet";
      style.href = "/next/assist.css";
      style.onload = function () {
        var script = document.createElement("script");
        script.src = "/next/assist.js";
        script.onload = function () { opener.removeEventListener("click", load); };
        document.body.appendChild(script);
      };
      document.head.appendChild(style);
    }).catch(function () { loading = false; });
  }

  root.hidden = false;
  opener.addEventListener("click", load);
})();
