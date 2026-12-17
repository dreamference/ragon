// Top bar dropdowns. Each menu is a <details> whose summary is the button. A click or Enter on the
// button opens or closes it; on a fine pointer when the horizontal bar is expanded, hovering a menu
// opens it and leaving closes it again, unless a click opened it. Escape closes the open menu and
// returns focus to its button. aria-expanded on each button follows the open state.
(function () {
  "use strict";
  var finePointer = window.matchMedia && window.matchMedia("(hover: hover)");
  var menus = Array.prototype.slice.call(document.querySelectorAll(".top-menu"));

  function canHover() {
    var toggle = document.querySelector(".top-menu-toggle");
    var compact = toggle && window.getComputedStyle(toggle).display !== "none";
    return Boolean(!compact && finePointer && finePointer.matches);
  }

  function buttonOf(menu) {
    return menu.querySelector("summary");
  }

  function sync(menu) {
    buttonOf(menu).setAttribute("aria-expanded", menu.open ? "true" : "false");
  }

  function closeOthers(keep) {
    menus.forEach(function (other) {
      if (other !== keep && other.open) {
        other.open = false;
        sync(other);
      }
    });
  }

  function itemsOf(menu) {
    return Array.prototype.slice.call(menu.querySelectorAll(".top-menu-list a"));
  }

  menus.forEach(function (menu) {
    var button = buttonOf(menu);
    if (!button) {
      return;
    }
    var hoverOpened = false;
    sync(menu);

    // Open or close at once (no delay, no animation). Opening by click or key puts focus on the first item.
    function toggle(focusItem) {
      // A click on a menu the pointer opened by hovering pins it open instead of closing it.
      var pin = hoverOpened && menu.open;
      hoverOpened = false;
      menu.open = pin ? true : !menu.open;
      sync(menu);
      if (menu.open) {
        closeOthers(menu);
        var items = itemsOf(menu);
        if (focusItem !== false && items.length) {
          items[0].focus();
        }
      }
    }

    menu.addEventListener("toggle", function () {
      if (!menu.open) {
        hoverOpened = false;
      } else {
        closeOthers(menu);
      }
      sync(menu);
    });
    button.addEventListener("click", function (event) {
      event.preventDefault();
      toggle();
    });
    button.addEventListener("keydown", function (event) {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        toggle();
      } else if (event.key === "ArrowDown" && !menu.classList.contains("top-langmenu")) {
        event.preventDefault();
        if (!menu.open) {
          toggle();
        } else if (itemsOf(menu).length) {
          itemsOf(menu)[0].focus();
        }
      }
    });
    // Arrow keys move through the open panel; Escape is handled for the whole page below.
    menu.addEventListener("keydown", function (event) {
      if (menu.classList.contains("top-langmenu")) {
        return; // lang.js moves through the language list
      }
      var items = itemsOf(menu);
      var at = items.indexOf(document.activeElement);
      if (at < 0) {
        return;
      }
      var step = { ArrowDown: 1, ArrowRight: 1, ArrowUp: -1, ArrowLeft: -1 }[event.key];
      if (event.key === "Home") {
        at = 0;
      } else if (event.key === "End") {
        at = items.length - 1;
      } else if (step) {
        at = (at + step + items.length) % items.length;
      } else {
        return;
      }
      event.preventDefault();
      items[at].focus();
    });
    menu.addEventListener("mouseenter", function () {
      if (canHover() && !menu.open) {
        closeOthers(menu);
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

// Compact menu: when the bar cannot fit its items on one horizontal line (via CSS @container or
// live content-width measurement for arbitrarily long translations), a menu button folds the header
// open. The button's label is the nav's own translated aria-label. Escape closes it and returns
// focus to the button; growing wide enough to fit closes it.
(function () {
  "use strict";
  var header = document.querySelector(".top");
  var nav = header && header.querySelector(".top-nav");
  if (!nav) {
    return;
  }
  var logo = header.querySelector(".top-logo");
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

  var neededWidth = 0;
  function measureNeeded() {
    header.setAttribute("data-measuring", "1");
    var style = window.getComputedStyle(header);
    var gap = parseFloat(style.columnGap || style.gap) || 12;
    var logoWidth = logo ? logo.getBoundingClientRect().width : 0;
    var navWidth = nav.getBoundingClientRect().width;
    header.removeAttribute("data-measuring");
    neededWidth = Math.ceil(logoWidth + gap + navWidth);
  }

  function syncCompact() {
    if (!neededWidth) {
      measureNeeded();
    }
    var style = window.getComputedStyle(header);
    var pad = (parseFloat(style.paddingLeft) || 0) + (parseFloat(style.paddingRight) || 0);
    var available = Math.floor(header.clientWidth - pad);
    var overflow = neededWidth > available;
    header.classList.toggle("is-compact", overflow);
    if (window.getComputedStyle(button).display === "none" && header.classList.contains("is-open")) {
      setOpen(false);
    }
  }

  measureNeeded();
  syncCompact();
  if (document.fonts && document.fonts.ready) {
    document.fonts.ready.then(function () {
      measureNeeded();
      syncCompact();
    });
  }
  if (typeof ResizeObserver === "function") {
    var ro = new ResizeObserver(function () {
      syncCompact();
    });
    ro.observe(header);
  } else {
    window.addEventListener("resize", syncCompact);
  }
  if (typeof MutationObserver === "function") {
    var mo = new MutationObserver(function () {
      measureNeeded();
      syncCompact();
    });
    mo.observe(nav, { characterData: true, childList: true, subtree: true });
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
})();
