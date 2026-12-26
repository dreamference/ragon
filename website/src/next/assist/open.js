// Only the button is on the page; the panel is fetched on the first click.
(() => {
  const root = document.getElementById("assist");
  if (!root || !window.fetch || !window.AbortController) {
    return;
  }
  const opener = root.querySelector("button");
  let loading = false;
  const add = (tag, parts) => document.head.appendChild(Object.assign(document.createElement(tag), parts));
  const load = async () => {
    if (loading) {
      return;
    }
    loading = true;
    try {
      const response = await fetch(root.dataset.panel, { credentials: "omit" });
      if (!response.ok) {
        throw new Error();
      }
      // Our own static file; answers are never parsed as markup.
      root.insertAdjacentHTML("beforeend", await response.text());
      add("link", {
        rel: "stylesheet",
        href: "/next/assist.css",
        onload: () => add("script", {
          src: "/next/assist.js",
          onload: () => opener.removeEventListener("click", load),
        }),
      });
    } catch {
      loading = false;
    }
  };
  root.hidden = false;
  opener.addEventListener("click", load);
})();
