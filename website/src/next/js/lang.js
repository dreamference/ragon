// Language menu: remembers a picked language, redirects the root keeping query and fragment.
(function () {
  "use strict";
  var menu = document.querySelector(".top-langmenu");
  if (!menu) return;
  var links = Array.prototype.slice.call(menu.querySelectorAll(".top-lang-list a"));
  var ROOT = /^\/next\/?(index\.html)?$/;
  var CODE = /^\/next\/([a-z]+)\//;
  var offered = {};
  links.forEach(function (link) {
    var m = CODE.exec(link.getAttribute("href") || "");
    if (m) {
      offered["/next/" + m[1] + "/"] = true;
      link.addEventListener("click", function () {
        try { window.localStorage.setItem("lang", m[1]); } catch (e) {}
      });
    }
  });
  var path = window.location.pathname;
  if (ROOT.test(path)) {
    var saved = "";
    try { saved = window.localStorage.getItem("lang") || ""; } catch (e) {}
    var prefs = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || ""];
    var tags = (saved ? [saved] : []).concat(prefs);
    var tail = (window.location.search || "") + (window.location.hash || "");
    // An old install link is legacy-anchors.js's to forward: one navigation, not two.
    var legacy = /^#install(-linux-node|-linux-client|-macos|-windows)?$/.test(window.location.hash || "");
    for (var i = 0; !legacy && i < tags.length; i++) {
      var primary = String(tags[i]).replace("_", "-").split("-")[0].toLowerCase();
      if (primary && offered["/next/" + primary + "/"] === true) {
        window.location.replace("/next/" + primary + "/" + tail);
        return;
      }
    }
  }
  var summary = menu.querySelector("summary");
  function move(from, step) {
    var items = [summary].concat(links);
    var at = items.indexOf(from);
    var target = step === "first" ? links[0] : step === "last" ? links[links.length - 1] : items[(at + step + items.length) % items.length];
    if (target) target.focus();
  }
  menu.addEventListener("keydown", function (event) {
    var keys = { ArrowDown: 1, ArrowUp: -1, ArrowRight: 1, ArrowLeft: -1, Home: "first", End: "last" };
    if (!(event.key in keys)) return;
    if (!menu.open) {
      if (event.target === summary && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
        event.preventDefault();
        menu.open = true;
        move(summary, event.key === "ArrowDown" ? "first" : "last");
      }
      return;
    }
    event.preventDefault();
    move(event.target, keys[event.key]);
  });
})();
