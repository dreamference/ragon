// Terminal tabs: one tab per workflow. Arrow keys, Home and End move between tabs and show the
// chosen panel at once (automatic activation, as the ARIA tabs pattern describes). Only the
// selected tab sits in the Tab order.
(function () {
  "use strict";
  var terminals = document.querySelectorAll("[data-terminal]");
  terminals.forEach(function (terminal) {
    var tabs = Array.prototype.slice.call(terminal.querySelectorAll('[role="tab"]'));
    if (tabs.length === 0) {
      return;
    }
    function select(tab) {
      tabs.forEach(function (other) {
        var active = other === tab;
        other.setAttribute("aria-selected", active ? "true" : "false");
        other.tabIndex = active ? 0 : -1;
        var panel = document.getElementById(other.getAttribute("aria-controls"));
        if (panel) {
          panel.hidden = !active;
        }
      });
      tab.focus();
    }
    tabs.forEach(function (tab, index) {
      tab.addEventListener("click", function () {
        select(tab);
      });
      tab.addEventListener("keydown", function (event) {
        var next = null;
        if (event.key === "ArrowRight") {
          next = tabs[(index + 1) % tabs.length];
        } else if (event.key === "ArrowLeft") {
          next = tabs[(index - 1 + tabs.length) % tabs.length];
        } else if (event.key === "Home") {
          next = tabs[0];
        } else if (event.key === "End") {
          next = tabs[tabs.length - 1];
        }
        if (next) {
          event.preventDefault();
          select(next);
        }
      });
    });
  });
})();
