// Top bar dropdowns. Each menu is a <details> whose summary is the button. A click or Enter on the
// button opens or closes it; on a fine pointer wider than 1023 px, hovering a menu opens it and leaving
// closes it again, unless a click opened it. Escape closes the open menu and returns focus to its button.
// aria-expanded on each button follows the open state.
(function () {
  "use strict";
  var hoverMenus = window.matchMedia && window.matchMedia("(hover: hover) and (min-width: 1024px)").matches;
  var menus = Array.prototype.slice.call(document.querySelectorAll(".top-menu"));

  function buttonOf(menu) {
    return menu.querySelector("summary");
  }

  function sync(menu) {
    buttonOf(menu).setAttribute("aria-expanded", menu.open ? "true" : "false");
  }

  menus.forEach(function (menu) {
    var button = buttonOf(menu);
    if (!button) {
      return;
    }
    var hoverOpened = false;
    sync(menu);

    function toggle() {
      hoverOpened = false;
      menu.open = !menu.open;
      sync(menu);
    }

    menu.addEventListener("toggle", function () {
      if (!menu.open) {
        hoverOpened = false;
      }
      sync(menu);
    });
    button.addEventListener("click", function (event) {
      event.preventDefault();
      toggle();
    });
    button.addEventListener("keydown", function (event) {
      if (event.key === "Enter") {
        event.preventDefault();
        toggle();
      }
    });
    if (hoverMenus) {
      menu.addEventListener("mouseenter", function () {
        if (!menu.open) {
          menu.open = true;
          hoverOpened = true;
          sync(menu);
        }
      });
      menu.addEventListener("mouseleave", function () {
        if (hoverOpened) {
          menu.open = false;
          hoverOpened = false;
          sync(menu);
        }
      });
    }
  });

  document.addEventListener("keydown", function (event) {
    if (event.key !== "Escape") {
      return;
    }
    menus.forEach(function (menu) {
      if (menu.open) {
        menu.open = false;
        sync(menu);
        buttonOf(menu).focus();
      }
    });
  });

  document.addEventListener("click", function (event) {
    menus.forEach(function (menu) {
      if (menu.open && !menu.contains(event.target)) {
        menu.open = false;
        sync(menu);
      }
    });
  });
})();

// Phone menu: under 1024 px a menu button (created here, so the section markup is unchanged) folds the
// header open. The button's label is the nav's own translated aria-label. Escape closes it and
// returns focus to the button; growing past 1023 px closes it.
(function () {
  "use strict";
  var header = document.querySelector(".top");
  var nav = header && header.querySelector(".top-nav");
  if (!nav) {
    return;
  }
  if (!nav.id) {
    nav.id = "top-nav";
  }
  var button = document.createElement("button");
  button.type = "button";
  button.className = "top-menu-toggle";
  button.setAttribute("aria-controls", nav.id);
  button.setAttribute("aria-label", nav.getAttribute("aria-label") || "");
  button.setAttribute("aria-expanded", "false");
  var icon = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  icon.setAttribute("aria-hidden", "true");
  icon.setAttribute("width", "20");
  icon.setAttribute("height", "20");
  icon.setAttribute("viewBox", "0 0 24 24");
  var bars = document.createElementNS("http://www.w3.org/2000/svg", "path");
  icon.setAttribute("fill", "none");
  icon.setAttribute("stroke", "currentColor");
  icon.setAttribute("stroke-width", "2");
  bars.setAttribute("d", "M4 6h16M4 12h16M4 18h16");
  icon.appendChild(bars);
  button.appendChild(icon);
  header.insertBefore(button, nav);

  function setOpen(open) {
    header.classList.toggle("is-open", open);
    button.setAttribute("aria-expanded", open ? "true" : "false");
  }

  button.addEventListener("click", function () {
    setOpen(!header.classList.contains("is-open"));
  });
  document.addEventListener("keydown", function (event) {
    if (event.key === "Escape" && header.classList.contains("is-open")) {
      setOpen(false);
      button.focus();
    }
  });
  var wide = window.matchMedia && window.matchMedia("(min-width: 1024px)");
  if (wide && wide.addEventListener) {
    wide.addEventListener("change", function (event) {
      if (event.matches) {
        setOpen(false);
      }
    });
  }
})();
