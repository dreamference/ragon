// Find in thread (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.1; Ctrl+F, Ctrl+G, Shift+F3):
// the matches in the shown thread's text, marked with the CSS Custom Highlight API (nothing in the
// page's DOM is changed, so a streaming turn is not disturbed), the current one scrolled to.
// Works the same in the app and in a browser on `ragon web`.

export const FIND_MATCH_LIMIT = 2_000;

/** The first `limit` case-insensitive match offsets, in text order. */
export function occurrences(text: string, query: string, limit = FIND_MATCH_LIMIT): number[] {
  if (!query) return [];
  // The text itself is searched, not a lowered copy: lower case can change a length ("İ" becomes two
  // code units), which would move every offset after it. Without the `u` flag, case is compared per
  // code unit, so a match is always `query.length` long.
  const pattern = new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "gi");
  const offsets: number[] = [];
  for (const match of text.matchAll(pattern)) {
    if (offsets.length === limit) break;
    offsets.push(match.index);
  }
  return offsets;
}

/** Elements that format text within a line: a phrase is read across them. Any other element ends it. */
const INLINE = new Set(["a", "abbr", "b", "bdi", "bdo", "cite", "code", "del", "dfn", "em", "i", "ins", "kbd", "mark", "q", "s", "samp", "small", "span", "strong", "sub", "sup", "time", "u", "var"]);

/** The text under `root` as it is read: the text nodes of one unbroken run within a block, in order. */
function textRuns(root: Element): Text[][] {
  const runs: Text[][] = [];
  let run: Text[] = [];
  let block: Element | null = null;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    if (node instanceof Element) {
      if (!INLINE.has(node.localName)) run = [];
      continue;
    }
    let parent = node.parentElement;
    while (parent && parent !== root && INLINE.has(parent.localName)) parent = parent.parentElement;
    // Text after a nested block has the same parent block as text before it, but does not follow it.
    if (parent !== block || run.length === 0) runs.push((run = []));
    block = parent;
    run.push(node as Text);
  }
  return runs;
}

/** The node and offset of the character at `at` in a run's joined text. */
function position(run: Text[], at: number): [Text, number] {
  let index = 0;
  while (at >= run[index].length) at -= run[index++].length;
  return [run[index], at];
}

const PROSE_BLOCK = "p, li, td, th, h1, h2, h3, h4, h5, h6";
const COLLAPSIBLE_SPACE = /[ \t\n\r\f]+/g;

/** Up to FIND_MATCH_LIMIT matches under `root`, in document order. */
export function findRanges(root: Element, query: string): Range[] {
  const ranges: Range[] = [];
  if (!query.trim()) return ranges;
  for (const run of textRuns(root)) {
    const source = run.map((node) => node.data).join("");
    // Prose blocks collapse HTML whitespace. Keep the original offsets for the DOM Range,
    // including any whitespace that spans more than one text node.
    const parent = run[0].parentElement;
    const collapseWhitespace = parent?.closest(PROSE_BLOCK) && !parent.closest("pre, .item.user");
    const gaps: { at: number; extra: number }[] = [];
    let removed = 0;
    const text = collapseWhitespace ? source.replace(COLLAPSIBLE_SPACE, (space: string, offset: number) => {
      const extra = space.length - 1;
      if (extra) gaps.push({ at: offset - removed, extra });
      removed += extra;
      return " ";
    }) : source;
    const needle = collapseWhitespace ? query.replace(COLLAPSIBLE_SPACE, " ") : query;
    let gap = 0;
    let extra = 0;
    const sourceBoundary = (offset: number) => {
      while (gap < gaps.length && gaps[gap].at < offset) extra += gaps[gap++].extra;
      return offset + extra;
    };
    for (const at of occurrences(text, needle, FIND_MATCH_LIMIT - ranges.length)) {
      const range = document.createRange();
      range.setStart(...position(run, sourceBoundary(at)));
      // The end is after the match's last character, in the node that holds it.
      const [end, offset] = position(run, sourceBoundary(at + needle.length) - 1);
      range.setEnd(end, offset + 1);
      ranges.push(range);
    }
    if (ranges.length === FIND_MATCH_LIMIT) break;
  }
  return ranges;
}

const supported = () => typeof CSS !== "undefined" && "highlights" in CSS && typeof Highlight !== "undefined";

/** Marks `ranges`, the `current` one apart, and scrolls it into view; clears with no ranges. */
export function mark(ranges: Range[], current: number): void {
  if (!supported()) return;
  CSS.highlights.delete("find");
  CSS.highlights.delete("find-current");
  if (ranges.length === 0) return;
  CSS.highlights.set("find", new Highlight(...ranges));
  const now = ranges[current];
  if (now) {
    CSS.highlights.set("find-current", new Highlight(now));
    const box = now.getBoundingClientRect();
    const element = now.startContainer.parentElement;
    if (element && (box.top < 80 || box.bottom > window.innerHeight - 120)) element.scrollIntoView({ block: "center" });
  }
}
