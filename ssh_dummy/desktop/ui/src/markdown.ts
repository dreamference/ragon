// Markdown for the agent's messages, with nothing in it that can act: raw HTML is shown as text,
// links are not followable (navigating would replace the Work window, and `target="_blank"` does
// nothing in this webview: specs/DREAMFERENCE_RAGON_DESKTOP.md §9), and images show their alt text,
// except the pictures the `image_search` tool kept on this machine, which the host serves itself at
// `/images/<id>.jpg` (specs/DREAMFERENCE_RAGON_ASK.md §6): those are shown, from the same origin.
// Two kinds of link act. A citation of the user's own documents, `docs:<collection>/<id>`
// (specs/DREAMFERENCE_RAGON_LOCAL_INDEX.md §8.3), which names an indexed document by its id,
// never by a path; clicking it asks the host to open that document (see `openDocument`). And a web
// address (http or https, `webLink`): clicking it shows the full address and, once the user says so,
// opens it in the system's browser, never at `/airgapped on` (DESKTOP_PARITY_CLAUDE §2.4, decided).
// Nothing navigates the page itself.

import { Marked } from "marked";

const escape = (text: string): string =>
  text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

/** A picture the image search service stored: the only image source a message may name. */
const STORED_IMAGE = /^\/images\/[0-9a-f]{16}\.jpg$/;

/** A citation of an indexed document: `docs:documents/42`, `#page=7` for a PDF's page. */
export const DOC_LINK = /^docs:([A-Za-z0-9_-][A-Za-z0-9._-]{0,63})\/(\d{1,18})(?:#page=(\d{1,6}))?$/;

/** The document a citation link names, or null. */
export function docLink(href: string): { doc: string; page: number | null } | null {
  const found = DOC_LINK.exec(href);
  return found ? { doc: `${found[1]}/${found[2]}`, page: found[3] ? Number(found[3]) : null } : null;
}

/** The longest address a link may carry and be offered for opening. */
export const WEB_LINK_MAX = 2048;

/**
 * The address a link opens in the browser, written out in full, or null for anything that is not a
 * plain web address: http or https with a host, no user name or password in it (they hide the real
 * host: `https://bank.example@evil.example`), at most WEB_LINK_MAX characters.
 */
export function webLink(href: string): string | null {
  if (!href || href.length > WEB_LINK_MAX) return null;
  let url: URL;
  try {
    url = new URL(href);
  } catch {
    return null;
  }
  if ((url.protocol !== "http:" && url.protocol !== "https:") || !url.hostname || url.username || url.password) return null;
  return url.href;
}

function external(href: string, inner: string): string | null {
  const url = webLink(href);
  if (!url) return null;
  return `<span class="link web-link" role="link" tabindex="0" data-url="${escape(url)}" title="${escape(url)}">${inner}</span>`;
}

function citation(href: string, inner: string): string | null {
  const target = docLink(href);
  if (!target) return null;
  const page = target.page === null ? "" : ` data-page="${target.page}"`;
  return `<span class="link doc-link" role="link" tabindex="0" data-doc="${escape(target.doc)}"${page} title="Open ${escape(target.doc)}">${inner}</span>`;
}

/** A file's name in an answer, `notes/missing.txt` or `src/app.py:12`: no space, a folder part or not, a short extension (study F358). */
const FILE_NAME = /^(?:\.{0,2}\/)?(?:[\w.@+-]+\/)*[\w.@+-]+\.[A-Za-z][A-Za-z0-9]{0,7}(?::\d+)?$/;

/** Whether an inline code span names a file the answer can open: a name like `a/b.py`, not a web address or a number. */
export function fileChipTarget(text: string): { path: string; line: number | null } | null {
  if (!FILE_NAME.test(text) || /^\d+\.\d+$/.test(text) || /^www\./i.test(text)) return null;
  const line = /:(\d+)$/.exec(text);
  return { path: line ? text.slice(0, -line[0].length) : text, line: line ? Number(line[1]) : null };
}

const marked = new Marked({
  gfm: true,
  breaks: false,
  async: false,
  renderer: {
    html({ text }) {
      return escape(text);
    },
    codespan({ text }) {
      const target = fileChipTarget(text);
      if (!target) return `<code>${escape(text)}</code>`;
      const line = target.line === null ? "" : ` data-line="${target.line}"`;
      return `<code class="file-chip" role="link" tabindex="0" data-file="${escape(target.path)}"${line} title="Open ${escape(target.path)}">${escape(text)}</code>`;
    },
    link({ href, tokens }) {
      const inner = this.parser.parseInline(tokens);
      return citation(href, inner) ?? external(href, inner) ?? `<span class="link" title="${escape(href)}">${inner}</span>`;
    },
    image({ href, text }) {
      if (STORED_IMAGE.test(href)) return `<img class="found-image" src="${href}" alt="${escape(text)}" title="${escape(text)}" loading="lazy" />`;
      return `<span class="image-alt">[${escape(text)}]</span>`;
    },
  },
});

/** Renders markdown to HTML that carries no script, no raw HTML, no navigation and no remote load. */
export function renderMarkdown(text: string): string {
  return marked.parse(text, { async: false }) as string;
}

/**
 * Markdown as a document in the artifacts viewer (Phase 3 item 3): the same rules as a message,
 * except that an image keeps its reference (`data-ref`) for the viewer to show a local file from
 * the server's bytes, and a link keeps its target (`data-href`) so a local one opens in a tab.
 * Nothing loads or navigates by itself; raw HTML stays text.
 */
const documentMarked = new Marked({
  gfm: true,
  breaks: false,
  async: false,
  renderer: {
    html({ text }) {
      return escape(text);
    },
    link({ href, tokens }) {
      return `<span class="link" data-href="${escape(href)}" title="${escape(href)}">${this.parser.parseInline(tokens)}</span>`;
    },
    image({ href, text }) {
      return `<img data-ref="${escape(href)}" alt="${escape(text)}">`;
    },
  },
});

export function renderDocument(text: string): string {
  return documentMarked.parse(text, { async: false }) as string;
}
