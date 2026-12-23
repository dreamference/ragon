/**
 * The addresses taken out of the editor panel, a fixed list: one that is on neither this list nor the package's
 * own (ide/vscode/test/bundle.test.ts) fails the bundle test. None is a link the panel shows. The first four are
 * help pages inside the libraries' error texts; the last is what marked puts before a bare `www.` name.
 */
export const REMOVED_ADDRESSES: readonly string[] = [
  "https://react.dev/errors/",
  "https://github.com/highlightjs/highlight.js/issues/2277",
  "https://github.com/highlightjs/highlight.js/wiki/security",
  "https://github.com/markedjs/marked",
  "http://",
];

/** An address exactly as the bundle test reads one (URL_PATTERN in ide/vscode/test/bundle.test.ts): keep the two the same. */
export const ADDRESS = /(?:https?|wss?|ftp):\/\/[^\s"'`<>()[\]{}\\,;]*/gi;

/** `code` without `address`. Only the whole address goes (a sentence's last period stays), never part of a longer one. */
export function takeOut(code: string, address: string): string {
  return code.replace(ADDRESS, (found) => (found === address ? "" : found === `${address}.` ? "." : found));
}
