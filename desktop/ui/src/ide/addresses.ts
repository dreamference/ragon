/**
 * The addresses taken out of the editor panel, a fixed list with how often each occurs: one that is on neither this
 * list nor the package's own (ide/vscode/test/bundle.test.ts) fails the bundle test. None is a link the panel shows.
 * The first four are help pages inside the libraries' error texts; the last is what marked puts before a bare `www.` name.
 */
export const REMOVED_ADDRESSES: Readonly<Record<string, number>> = {
  "https://react.dev/errors/": 2,
  "https://github.com/highlightjs/highlight.js/issues/2277": 1,
  "https://github.com/highlightjs/highlight.js/wiki/security": 1,
  "https://github.com/markedjs/marked": 1,
  "http://": 1,
};

/** An address exactly as the bundle test reads one (URL_PATTERN in ide/vscode/test/bundle.test.ts): keep the two the same. */
export const ADDRESS = /(?:https?|wss?|ftp):\/\/[^\s"'`<>()[\]{}\\,;]*/gi;

/**
 * `code` without the listed addresses. Only a whole address goes (a sentence's last period stays), never part of a
 * longer one. Code can also join a listed address to more text, which no pattern sees: so each occurs exactly as often
 * as listed, and any other number throws, for a person to look at the new place.
 */
export function takeOut(code: string): string {
  const found = new Map<string, number>();
  const left = code.replace(ADDRESS, (text) => {
    const address = Object.hasOwn(REMOVED_ADDRESSES, text) ? text : text.replace(/\.$/, "");
    if (!Object.hasOwn(REMOVED_ADDRESSES, address)) return text;
    found.set(address, (found.get(address) ?? 0) + 1);
    return text.slice(address.length);
  });
  for (const [address, times] of Object.entries(REMOVED_ADDRESSES)) {
    const now = found.get(address) ?? 0;
    if (now !== times) throw new Error(`the panel has ${address} ${now} times, not ${times}: look at each place, then correct REMOVED_ADDRESSES`);
  }
  return left;
}
