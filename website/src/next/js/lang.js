// Language switch in the top bar. The switcher is a <details> of plain links, one per language, each in
// its own script, so it works without this script. This script adds two things: on the root page
// (/next/) it goes to the first browser language the site has (when none matches, the page stays on the
// English root), and the arrow keys, Home and End move between the links of the open list.
(function () {
  "use strict";
  var menu = document.querySelector(".top-langmenu");
  if (!menu) {
    return;
  }
  var links = Array.prototype.slice.call(menu.querySelectorAll(".top-lang-list a"));
  var ROOT = /^\/next\/?(index\.html)?$/;
  var offered = {};
  links.forEach(function (link) {
    offered[link.getAttribute("href")] = true;
  });

  var path = window.location.pathname;
  if (ROOT.test(path)) {
    var tags = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || ""];
    for (var i = 0; i < tags.length; i++) {
      var primary = String(tags[i]).split("-")[0].toLowerCase();
      if (primary && offered["/next/" + primary + "/"] === true) {
        window.location.replace("/next/" + primary + "/");
        return;
      }
    }
  }

  var summary = menu.querySelector("summary");
  function move(from, step) {
    var items = [summary].concat(links);
    var at = items.indexOf(from);
    var target = step === "first" ? links[0] : step === "last" ? links[links.length - 1] : items[(at + step + items.length) % items.length];
    if (target) {
      target.focus();
    }
  }
  menu.addEventListener("keydown", function (event) {
    var keys = { ArrowDown: 1, ArrowUp: -1, ArrowRight: 1, ArrowLeft: -1, Home: "first", End: "last" };
    if (!(event.key in keys)) {
      return;
    }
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
