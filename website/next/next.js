"use strict";

// Base script of the new front page; the sections add their own scripts beside this file.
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
// Language switch in the top bar. The select lists the twenty languages, each in its own script, and
// going to one of them opens /<code>/. On the root page (/) the page goes to the first browser
// language that the site has; when none matches, the page stays on the English root. The select shows
// the language of the page it is on.
(function () {
  "use strict";
  var select = document.querySelector(".top-lang");
  if (!select) {
    return;
  }
  var ROOT = /^\/?(index\.html)?$/;
  var CURRENT = /^\/([a-z]+)\//;
  var offered = {};
  Array.prototype.forEach.call(select.options, function (option) {
    offered[option.value] = true;
  });

  function hasLanguage(code) {
    return offered["/" + code + "/"] === true;
  }

  var path = window.location.pathname;
  if (ROOT.test(path)) {
    var tags = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || ""];
    for (var i = 0; i < tags.length; i++) {
      var primary = String(tags[i]).split("-")[0].toLowerCase();
      if (primary && hasLanguage(primary)) {
        window.location.replace("/" + primary + "/");
        return;
      }
    }
    return;
  }

  var match = CURRENT.exec(path);
  if (match && hasLanguage(match[1])) {
    select.value = "/" + match[1] + "/";
  }
  select.addEventListener("change", function () {
    window.location.href = select.value;
  });
})();
// Picture motion: a surface picture gets .is-visible the first time it scrolls into view, which
// starts its animations (see motion.css). Under reduced motion, or without IntersectionObserver,
// the pictures are marked at once so nothing waits for a scroll.
(function () {
  "use strict";
  var pictures = document.querySelectorAll(".surface-pic");
  if (pictures.length === 0) {
    return;
  }
  var reduceMotion =
    window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (reduceMotion || !("IntersectionObserver" in window)) {
    Array.prototype.forEach.call(pictures, function (picture) {
      picture.classList.add("is-visible");
    });
    return;
  }
  var observer = new IntersectionObserver(
    function (entries) {
      entries.forEach(function (entry) {
        if (entry.isIntersecting) {
          entry.target.classList.add("is-visible");
          observer.unobserve(entry.target);
        }
      });
    },
    { threshold: 0.25 }
  );
  Array.prototype.forEach.call(pictures, function (picture) {
    observer.observe(picture);
  });
})();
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

// Phone menu: under 768 px a menu button (created here, so the section markup is unchanged) folds the
// header open. The button's label is the nav's own translated aria-label. Escape closes it and
// returns focus to the button; growing past 767 px closes it.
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
  bars.setAttribute("fill", "currentColor");
  bars.setAttribute("d", "M4 7h16v2H4zM4 11h16v2H4zM4 15h16v2H4z");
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
  var wide = window.matchMedia && window.matchMedia("(min-width: 768px)");
  if (wide && wide.addEventListener) {
    wide.addEventListener("change", function (event) {
      if (event.matches) {
        setOpen(false);
      }
    });
  }
})();
