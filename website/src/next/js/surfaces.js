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
    const step = getComputedStyle(tab.parentElement).direction === "rtl" ? -1 : 1;
    let next;
    switch (event.key) {
      case "ArrowRight": next = (index + tabs.length + step) % tabs.length; break;
      case "ArrowLeft": next = (index + tabs.length - step) % tabs.length; break;
      case "Home": next = 0; break;
      case "End": next = tabs.length - 1; break;
      default: return;
    }
    event.preventDefault();
    activate(tabs[next]);
  });
})();
