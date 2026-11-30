// Top bar dropdowns. Each menu is a <details> whose summary is the button. A click or Enter on the
// button opens or closes it; on a fine pointer wider than 720 px, hovering a menu opens it and leaving
// closes it again, unless a click opened it. Escape closes the open menu and returns focus to its button.
// aria-expanded on each button follows the open state.
(function () {
  "use strict";
  var hoverMenus = window.matchMedia && window.matchMedia("(hover: hover) and (min-width: 721px)").matches;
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
