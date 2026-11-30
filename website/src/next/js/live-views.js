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
    const rates = [...view.querySelectorAll("[data-rate]")];
    const samples = [0, 2, -1, 1, -2];
    let frame = 0, visible = false, timer;
    let playing = !matchMedia("(prefers-reduced-motion: reduce)").matches;
    function sync() {
      clearInterval(timer);
      button.textContent = playing ? button.dataset.pause : button.dataset.play;
      if (visible && playing && !document.hidden) {
        timer = setInterval(() => {
          frame += 1;
          rates.forEach((rate, index) => {
            rate.textContent = Number(rate.dataset.rate) + samples[(frame + index) % samples.length];
          });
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
