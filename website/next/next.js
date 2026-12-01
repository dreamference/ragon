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
"use strict";
// Install box: system tabs, node or client role, copy. Without this script every variant stays visible.
(function () {
  var box = document.getElementById("install");
  if (!box) { return; }
  var q = function (s, r) { return Array.prototype.slice.call((r || box).querySelectorAll(s)); };
  var tabs = q(".install-tabs button"), roleBtns = q(".install-role"), vars = q(".install-variant");
  var roles = box.querySelector(".install-roles");
  var os = "linux", role = "node";

  function pick(o, r, quiet) {
    os = o; role = o === "linux" ? r : "client";
    var id = "";
    vars.forEach(function (v) {
      var on = v.getAttribute("data-os") === os && (os !== "linux" || v.getAttribute("data-role") === role);
      v.hidden = !on;
      if (on) { id = v.id; }
      v.querySelector(".install-status").textContent = "";
    });
    tabs.forEach(function (t) {
      var on = t.getAttribute("data-os") === os;
      t.setAttribute("aria-selected", on);
      t.tabIndex = on ? 0 : -1;
      if (on) { t.setAttribute("aria-controls", id); }
    });
    roles.hidden = os !== "linux";
    roleBtns.forEach(function (b) { b.setAttribute("aria-pressed", b.getAttribute("data-role") === role); });
    if (!quiet) { try { history.replaceState(null, "", "#" + id); } catch (e) { /* not saved */ } }
  }

  box.querySelector(".install-tabs").hidden = false;
  tabs.forEach(function (t, i) {
    t.addEventListener("click", function () { pick(t.getAttribute("data-os"), role); });
    t.addEventListener("keydown", function (e) {
      var s = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
      if (!s) { return; }
      if (document.documentElement.dir === "rtl") { s = -s; }
      var n = tabs[(i + s + tabs.length) % tabs.length];
      n.focus();
      pick(n.getAttribute("data-os"), role);
      e.preventDefault();
    });
  });
  roleBtns.forEach(function (b) { b.addEventListener("click", function () { pick("linux", b.getAttribute("data-role")); }); });

  q(".install-copy").forEach(function (b) {
    b.addEventListener("click", function () {
      var v = b.closest(".install-variant"), st = v.querySelector(".install-status"), c = v.querySelector("code");
      var ok = function () { st.textContent = box.getAttribute("data-done"); };
      var no = function () {
        var r = document.createRange(), s = getSelection(), done = false;
        r.selectNodeContents(c); s.removeAllRanges(); s.addRange(r);
        try { done = document.execCommand("copy"); } catch (e) { /* none */ }
        if (done) { ok(); } else { st.textContent = box.getAttribute("data-failed"); }
      };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(b.getAttribute("data-copy")).then(ok, no);
      } else { no(); }
    });
  });

  var h = vars.filter(function (v) { return v.id === location.hash.slice(1); })[0];
  var ua = ((navigator.userAgentData && navigator.userAgentData.platform) || "") + " " + navigator.userAgent;
  if (h) { pick(h.getAttribute("data-os"), h.getAttribute("data-role"), true); }
  else { pick(/iPhone|iPad|Android/i.test(ua) ? "linux" : /Win/i.test(ua) ? "windows" : /Mac/i.test(ua) ? "macos" : "linux", "node", true); }
})();
// Language switch in the top bar. The switcher is a <details> of plain links, one per language, each in
// its own script, so it works without this script. This script adds two things: on the root page
// (/) it goes to the first browser language the site has (when none matches, the page stays on the
// English root), and the arrow keys, Home and End move between the links of the open list.
(function () {
  "use strict";
  var menu = document.querySelector(".top-langmenu");
  if (!menu) {
    return;
  }
  var links = Array.prototype.slice.call(menu.querySelectorAll(".top-lang-list a"));
  var ROOT = /^\/?(index\.html)?$/;
  var offered = {};
  links.forEach(function (link) {
    offered[link.getAttribute("href")] = true;
  });

  var path = window.location.pathname;
  if (ROOT.test(path)) {
    var tags = navigator.languages && navigator.languages.length ? navigator.languages : [navigator.language || ""];
    for (var i = 0; i < tags.length; i++) {
      var primary = String(tags[i]).split("-")[0].toLowerCase();
      if (primary && offered["/" + primary + "/"] === true) {
        window.location.replace("/" + primary + "/");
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
/* All samples are local to this page. Both network views show the same session setting. */
(() => {
  const views = document.querySelectorAll(".live-window");
  if (!views.length) return;
  let airgapped = false;
  function setNetwork(value) {
    airgapped = value;
    for (const view of views) {
      const toggle = view.querySelector("[data-airgap]");
      if (!toggle) continue;
      toggle.setAttribute("aria-checked", String(value));
      toggle.querySelector("[data-level]").textContent = value ? "on" : "off";
      view.querySelector("[data-net-on]").hidden = !value;
      view.querySelector("[data-net-off]").hidden = value;
    }
  }

  function clock(view) {
    const button = view.querySelector("[data-clock]");
    const ticks = [...view.querySelectorAll("[data-tick]")];
    let frame = 0, visible = false, timer;
    let playing = !matchMedia("(prefers-reduced-motion: reduce)").matches;
    function sync() {
      clearInterval(timer);
      button.textContent = playing ? button.dataset.pause : button.dataset.play;
      if (visible && playing && !document.hidden) {
        timer = setInterval(() => {
          frame += 1;
          const clockText = Math.floor(frame * 1.2 / 60) + ":" + String(Math.floor(frame * 1.2) % 60).padStart(2, "0");
          ticks.forEach((tick) => { tick.textContent = clockText; });
        }, 1200);
      }
    }
    button.addEventListener("click", () => { playing = !playing; sync(); });
    document.addEventListener("visibilitychange", sync);
    return inView => { visible = inView; sync(); };
  }

  const started = new WeakSet();
  let setClockVisible;
  function start(view) {
    if (started.has(view)) return;
    started.add(view);
    if (view.querySelector("[data-clock]")) setClockVisible = clock(view);
    const query = view.querySelector("[data-query]");
    if (query) {
      query.addEventListener("input", () => {
        const words = query.value.toLowerCase().trim().split(/\s+/);
        const hits = [...view.querySelectorAll("[data-hit]")];
        for (const hit of hits) {
          const terms = (hit.dataset.hit + " " + hit.textContent).toLowerCase();
          hit.hidden = !words.every(word => terms.includes(word));
        }
        view.querySelector("[data-empty]").hidden = hits.some(hit => !hit.hidden);
      });
    }
    view.addEventListener("click", event => {
      const button = event.target.closest("button");
      if (!button) return;
      if (button.hasAttribute("data-airgap")) setNetwork(!airgapped);
      if (button.hasAttribute("data-disclose")) {
        const panel = document.getElementById(button.getAttribute("aria-controls"));
        panel.hidden = !panel.hidden;
        button.setAttribute("aria-expanded", String(!panel.hidden));
      }
      if (button.hasAttribute("data-verdict") || button.hasAttribute("data-undo")) {
        const reset = view.querySelector("[data-undo]");
        const decided = button !== reset;
        view.querySelector("[data-verdict-text]").textContent =
          decided ? button.dataset.verdict : reset.dataset.undo;
        view.querySelector(".live-actions").hidden = decided;
        reset.hidden = !decided;
        (decided ? reset : view.querySelector("[data-verdict]")).focus();
      }
    });
  }
  if ("IntersectionObserver" in window) {
    const observer = new IntersectionObserver(entries => {
      for (const {target, isIntersecting} of entries) {
        if (isIntersecting) start(target);
        if (target.dataset.productView === "agents") setClockVisible?.(isIntersecting);
        else if (isIntersecting) observer.unobserve(target);
      }
    });
    views.forEach(view => observer.observe(view));
    // Keyboard or pointer input can arrive before the first intersection callback.
    for (const event of ["focusin", "click"]) {
      document.addEventListener(event, e => {
        const view = e.target.closest(".live-window");
        if (view) start(view);
      }, true);
    }
  } else {
    views.forEach(start);
    setClockVisible?.(true);
  }
})();
// Handle terminal tabs only when a visitor uses them.
(() => {
  function activate(tab) {
    const tabs = tab.closest("[data-terminal]").querySelectorAll('[role="tab"]');
    for (const other of tabs) {
      const active = tab === other;
      other.setAttribute("aria-selected", String(active));
      other.tabIndex = active ? 0 : -1;
      document.getElementById(other.getAttribute("aria-controls")).hidden = !active;
    }
    tab.focus();
  }
  document.addEventListener("click", event => {
    const tab = event.target.closest('[data-terminal] [role="tab"]');
    if (tab) activate(tab);
  });
  document.addEventListener("keydown", event => {
    const tab = event.target.closest('[data-terminal] [role="tab"]');
    if (!tab) return;
    const tabs = [...tab.parentElement.querySelectorAll('[role="tab"]')];
    const index = tabs.indexOf(tab);
    let next;
    switch (event.key) {
      case "ArrowRight": next = (index + 1) % tabs.length; break;
      case "ArrowLeft": next = (index + tabs.length - 1) % tabs.length; break;
      case "Home": next = 0; break;
      case "End": next = tabs.length - 1; break;
      default: return;
    }
    event.preventDefault();
    activate(tabs[next]);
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
    if (hoverMenus) {
      menu.addEventListener("mouseenter", function () {
        if (!menu.open) {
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
/* A local sample workspace. Scenario prose comes from the translated document. */
(() => {
  const root = document.getElementById("hero-demo");
  if (!root) return;
  const one = selector => root.querySelector(selector);
  const all = selector => [...root.querySelectorAll(selector)];
  const words = Object.fromEntries([...one("#demo-words").content.querySelectorAll("[data-word]")]
    .map(node => [node.dataset.word, node.textContent]));
  const sessions = {
    test: {
      files: ["src/parser.py", "tests/test_parser.py"],
      patches: [
        "@@ parse_lines(lines)\n  for line in lines:\n-     rows.append(line.strip())\n+     if line.strip():\n+         rows.append(line.strip())",
        "@@ tests/test_parser.py\n+ def test_blank_line():\n+     assert parse_lines(['']) == []"
      ],
      command: "$ pytest tests/test_parser.py",
      failure: "FAILED test_blank_line"
    },
    night: {
      files: ["src/export.py", "tests/test_export.py"],
      patches: [
        "@@ export_rows(lines)\n- return lines.split('\\n')\n+ return [row for row in lines.split('\\n') if row]",
        "@@ tests/test_export.py\n+ def test_trailing_newline():\n+     assert export_rows('one\\n') == ['one']"
      ],
      command: "$ pytest tests/test_export.py",
      failure: "FAILED test_trailing_newline"
    }
  };
  const sources = ["src/parser.py · parse_lines", "tests/test_parser.py · test_blank_line",
    "src/export.py · export_rows"];
  const fresh = () => ({ step: 0, rejected: false, pane: "conversation", file: 0 });
  const work = { test: fresh(), night: fresh() };
  const motion = matchMedia("(prefers-reduced-motion: reduce)");
  let thread = "test", lastWork = "test", question = null, info = "", timer = null;
  let sample = false;

  function select(key, value) {
    for (const button of all(`[data-${key}]`)) {
      button.setAttribute("aria-pressed", String(button.dataset[key] === String(value)));
    }
  }

  function showWork() {
    const current = work[thread];
    const session = sessions[thread];
    const { step, rejected, file, pane } = current;
    const final = step === 2;
    const summary = final && rejected ? words.declined : words[thread + step];
    const command = step === 1 ? "$ git diff --stat" : session.command;
    const output = step === 1 ? session.files.join("\n") : final && !rejected ? "2 passed" : session.failure;
    const shell = `${command}\n${output}`;
    select("pane", pane);
    select("step", step);
    select("file", file);
    one("[data-prompt]").textContent = words[thread + "Prompt"];
    one("[data-reply]").textContent = summary;
    one("[data-output]").textContent = shell;
    one("[data-shell]").textContent = shell;
    all("[data-file]").forEach((button, i) => { button.textContent = session.files[i]; });
    one("[data-diff-code]").textContent = session.patches[file];
    one("[data-verdict]").textContent = final ? (rejected ? words.declined : words.approved)
      : step === 1 ? words.pending : words.none;
    one("[data-decision]").hidden = step !== 1 || !["conversation", "approvals"].includes(pane);
    one("[data-count]").textContent = `${step + 1} / 3`;
    one('[data-player="back"]').disabled = step === 0;
    one('[data-player="next"]').disabled = final;
    one('[data-player="play"]').textContent = timer === null ? words.play : words.pause;
  }

  function render() {
    const asking = thread === "code";
    const view = asking ? "ask" : work[thread].pane;
    select("thread", thread);
    select("mode", asking ? "ask" : "work");
    one("[data-heading]").textContent = one(`[data-thread="${thread}"]`).textContent;
    for (const node of all("[data-work]")) node.hidden = asking;
    for (const node of all("[data-view]")) node.hidden = node.dataset.view !== view;
    one("[data-decision]").hidden = true;
    const popup = one("#demo-info");
    popup.hidden = !info;
    popup.textContent = words[info] || "";
    all("[data-info]").forEach(b => b.setAttribute("aria-expanded", String(b.dataset.info === info)));
    if (!asking) {
      showWork();
      return;
    }
    select("question", question);
    one(".demo-answer").hidden = question === null;
    if (question !== null) {
      one("[data-answer]").textContent = words["a" + question];
      one("[data-source]").textContent = sources[question];
    }
    one("[data-sample]").hidden = !sample;
    one('.demo-form button').disabled = !one(".demo-form input").value.trim();
  }

  function pause() {
    clearTimeout(timer);
    timer = null;
  }

  function play() {
    pause();
    const current = work[thread];
    if (current.step === 2) {
      current.step = 0;
      current.rejected = false;
    }
    timer = setTimeout(() => {
      timer = null;
      current.step++;
      if (current.step === 1) play();
      render();
    }, 5500);
  }

  function seek(step) {
    const current = work[thread];
    current.step = Math.max(0, Math.min(2, step));
    if (current.step < 2) current.rejected = false;
  }

  function openThread(name) {
    thread = name;
    if (name !== "code") lastWork = name;
    info = "";
    one(".demo-desk").scrollTop = 0;
  }

  const actions = {
    thread: openThread,
    mode: value => openThread(value === "work" ? lastWork : "code"),
    pane: value => { work[thread].pane = value; },
    step: value => seek(Number(value)),
    choice: value => {
      work[thread].rejected = value === "reject";
      seek(2);
      work[thread].pane = "conversation";
    },
    file: value => { work[thread].file = Number(value); },
    info: value => { info = info === value ? "" : value; },
    question: value => {
      question = Number(value);
      sample = false;
      one(".demo-form input").value = "";
    },
    reset: () => {
      Object.assign(work, { test: fresh(), night: fresh() });
      openThread("test");
      question = null;
      sample = false;
      one(".demo-form input").value = "";
    }
  };

  function transport(action, wasPlaying) {
    if (action === "back" || action === "next") {
      seek(work[thread].step + (action === "back" ? -1 : 1));
    } else if (action === "replay") {
      seek(0);
      work[thread].pane = "conversation";
      play();
    } else if (!wasPlaying) play();
  }

  // A click anywhere on the page ends the introductory playback. Remember the
  // old play state until the click reaches the transport's own handler.
  let playingAtClick = false;
  document.addEventListener("click", () => {
    playingAtClick = timer !== null;
    if (playingAtClick) { pause(); render(); }
  }, true);
  root.addEventListener("click", event => {
    const button = event.target.closest("button");
    if (!button) return;
    if (button.dataset.player) transport(button.dataset.player, playingAtClick);
    else for (const [key, apply] of Object.entries(actions)) {
      if (key in button.dataset) { apply(button.dataset[key]); break; }
    }
    render();
    if (button.dataset.choice) one("[data-heading]").focus({ preventScroll: true });
  });
  const input = one(".demo-form input");
  input.addEventListener("input", () => {
    sample = false;
    one("[data-sample]").hidden = true;
    one(".demo-form button").disabled = !input.value.trim();
  });
  one(".demo-form").addEventListener("submit", event => {
    event.preventDefault();
    if (!input.value.trim()) return;
    const match = all("[data-question]").find(b => b.textContent === input.value.trim());
    if (match) actions.question(match.dataset.question);
    else {
      question = null;
      sample = true;
      input.value = "";
    }
    render();
  });
  root.addEventListener("keydown", event => {
    if (thread === "code" || !["ArrowLeft", "ArrowRight"].includes(event.key)) return;
    event.preventDefault();
    pause();
    const forward = getComputedStyle(root).direction === "rtl" ? "ArrowLeft" : "ArrowRight";
    seek(work[thread].step + (event.key === forward ? 1 : -1));
    render();
  });
  motion.addEventListener("change", () => {
    if (motion.matches) { pause(); render(); }
  });
  one("[data-static]").hidden = true;
  root.dataset.ready = "";
  if (!motion.matches) play();
  render();
})();
