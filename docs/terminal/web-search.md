# Search the web

Ask Ragon to find public sources or read a web page from your terminal session.

In a session, try:

> Find the official Git documentation for git status and summarize what the short output means. Include the source link.

You can also search directly from your shell:

```bash
ragon-search --read "git status documentation"
ragon-fetch "https://git-scm.com/docs/git-status"
```

## What you get

`ragon-search` returns links and snippets. Add `--read` to get numbered sources with excerpts from the top pages. It reads three pages by default. Use `--pages` with `--read` to choose between one and five. Use `ragon-fetch` when you already know the URL and want readable text from that page.

For more options, run `ragon-search --help` or `ragon-fetch --help`.

## Where requests go

Your node's search service sends the search terms to public search engines. Fetching a page sends a request to the site hosting it. Keep sensitive project details out of queries and URLs. Use an air-gapped session to switch these tools off. See [Privacy and security](../reference/privacy.md).

## When you need a browser

On Linux and macOS, in an interactive session with browser use allowed, ask Ragon to inspect the page. A browser can read pages that need JavaScript. If Ragon asks for permission, check the site before you approve it. Browser use depends on your workspace policy and is unavailable in an air-gapped session.
