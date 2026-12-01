/* Keep the browser's disclosure controls and Material's search and drawer in step. */
(() => {
  const header = document.querySelector(".product-header");
  if (!header) return;

  for (const button of header.querySelectorAll("[data-doc-control]")) {
    const toggle = document.getElementById(button.dataset.docControl);
    button.setAttribute("aria-expanded", String(toggle.checked));
    button.addEventListener("click", () => toggle.click());
    toggle.addEventListener("change", () => {
      button.setAttribute("aria-expanded", String(toggle.checked));
      if (toggle.checked && toggle.id === "__search") {
        document.querySelector(".md-search__input").focus();
      }
    });
  }

  document.addEventListener("click", event => {
    for (const menu of header.querySelectorAll("details[open]")) {
      if (!menu.contains(event.target) || event.target.closest("a")) menu.open = false;
    }
  });
  header.addEventListener("keydown", event => {
    if (event.key !== "Escape") return;
    const menu = event.target.closest("details[open]");
    if (menu) {
      menu.open = false;
      menu.querySelector("summary").focus();
      event.stopPropagation();
    }
  });
})();
