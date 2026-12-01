/* "Copy as Markdown": copies the Markdown source of this page, published beside it as index.md. */
(() => {
  const title = document.querySelector(".md-content__inner h1");
  if (!title || !navigator.clipboard) return;

  const button = document.createElement("button");
  button.type = "button";
  button.className = "copy-markdown";
  button.textContent = "Copy as Markdown";
  const status = document.createElement("span");
  status.className = "copy-markdown-status";
  status.setAttribute("role", "status");

  button.addEventListener("click", async () => {
    try {
      const response = await fetch(new URL("index.md", location.href));
      if (!response.ok) throw new Error(String(response.status));
      await navigator.clipboard.writeText(await response.text());
      status.textContent = "Copied.";
    } catch (error) {
      status.textContent = "Could not copy this page.";
    }
  });

  title.after(button, status);
})();
