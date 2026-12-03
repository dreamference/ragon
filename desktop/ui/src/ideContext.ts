/**
 * N2: a message that starts with the editor's context block is shown as a chip plus the request.
 *
 * The block is the text the IDE extension (and Codex's own clients) put before the user's request:
 * `# Context from my IDE setup:` … `## My request for Codex:`. Threads started in the editor then
 * replay in the desktop app and in `ragon web` without the raw block. The split follows Codex's
 * stripping rule: the request is what follows the LAST delimiter, trimmed.
 */

export const IDE_CONTEXT_HEADER = "# Context from my IDE setup:";
export const IDE_REQUEST_DELIMITER = "## My request for Codex:";

const ACTIVE_FILE = "## Active file: ";
const SELECTION_TEXT = "\n## Active selection of the file:\n";
const RANGE_HEADINGS = ["\n## Active selection range:\n", "\n## Active selection ranges:\n"];
const TABS = "\n## Open tabs:\n";
const DIAGNOSTICS = "\n## Diagnostics:\n";

/** What the chip lists: the active file, the selection and the tab count. */
export interface IdeContextChip {
  activeFile: string | null;
  /** Lines of selected text (0 when only a range, or nothing, was sent). */
  selectionLines: number;
  /** Selected ranges named in the block (several selections list several). */
  selectionRanges: number;
  openTabs: number;
  diagnostics: number;
}

export interface FoldedMessage {
  /** What the user typed. */
  request: string;
  /** Where `request` starts in the original text, in UTF-8 bytes (Codex's offset for text elements). */
  requestOffset: number;
  chip: IdeContextChip;
}

const utf8 = (text: string) => new TextEncoder().encode(text).length;

function countItems(section: string, noun: string): number {
  let count = 0;
  let omitted = 0;
  for (const line of section.split("\n")) {
    if (line.startsWith("- ")) count += 1;
    const note = line.match(new RegExp(`^\\[(\\d+) ${noun} omitted\\.\\]$`));
    if (note) omitted += Number(note[1]);
  }
  return count + omitted;
}

// The format has no escaping: selected text that itself contains a section heading can fool the
// chip's counts. The request split is exact; only the chip's summary is a best reading.
function parseChip(block: string): IdeContextChip {
  let rest = block;
  let diagnostics = 0;
  const diagnosticsAt = rest.lastIndexOf(DIAGNOSTICS);
  if (diagnosticsAt >= 0) {
    diagnostics = countItems(rest.slice(diagnosticsAt + DIAGNOSTICS.length), "diagnostics");
    rest = rest.slice(0, diagnosticsAt + 1);
  }
  let openTabs = 0;
  const tabsAt = rest.lastIndexOf(TABS);
  if (tabsAt >= 0) {
    openTabs = countItems(rest.slice(tabsAt + TABS.length), "open tabs");
    rest = rest.slice(0, tabsAt + 1);
  }
  const head = rest.slice(IDE_CONTEXT_HEADER.length);
  const fileAt = head.indexOf(`\n${ACTIVE_FILE}`);
  const fileEnd = fileAt < 0 ? -1 : head.indexOf("\n", fileAt + 1 + ACTIVE_FILE.length);
  const activeFile = fileAt < 0 ? null : head.slice(fileAt + 1 + ACTIVE_FILE.length, fileEnd < 0 ? undefined : fileEnd);

  let selectionLines = 0;
  const textAt = head.indexOf(SELECTION_TEXT);
  if (textAt >= 0) {
    const body = head.slice(textAt + SELECTION_TEXT.length).replace(/\n\[Selection truncated to \d+ characters\.\]\n*$/, "").replace(/\n+$/, "");
    selectionLines = body === "" ? 0 : body.split("\n").length;
  }
  let selectionRanges = 0;
  for (const heading of RANGE_HEADINGS) {
    const at = head.indexOf(heading);
    if (at < 0) continue;
    const body = head.slice(at + heading.length);
    const end = textAt > at ? textAt - at - heading.length : body.length;
    selectionRanges = body.slice(0, end).split("\n").filter((line) => line.startsWith("- ")).length;
  }
  // The text of one selection counts as one selected range when no range lines were sent.
  if (selectionRanges === 0 && selectionLines > 0) selectionRanges = 1;
  return { activeFile, selectionLines, selectionRanges, openTabs, diagnostics };
}

/** The chip and the request of a context-prefixed message, or null when the message has no block. */
export function foldIdeContext(message: string): FoldedMessage | null {
  if (!message.startsWith(IDE_CONTEXT_HEADER)) return null;
  const at = message.lastIndexOf(IDE_REQUEST_DELIMITER);
  if (at < 0) return null;
  const rest = message.slice(at + IDE_REQUEST_DELIMITER.length);
  const leading = rest.length - rest.trimStart().length;
  return {
    request: rest.trim(),
    requestOffset: utf8(message.slice(0, at + IDE_REQUEST_DELIMITER.length + leading)),
    chip: parseChip(message.slice(0, at)),
  };
}

/** The chip's one-line summary, for a title or a plain-text view. */
export function chipSummary(chip: IdeContextChip): string {
  const parts: string[] = [];
  if (chip.activeFile) parts.push(chip.activeFile);
  if (chip.selectionLines > 0) parts.push(`${chip.selectionLines} selected line${chip.selectionLines === 1 ? "" : "s"}`);
  else if (chip.selectionRanges > 0) parts.push(`${chip.selectionRanges} selected range${chip.selectionRanges === 1 ? "" : "s"}`);
  if (chip.openTabs > 0) parts.push(`${chip.openTabs} open tab${chip.openTabs === 1 ? "" : "s"}`);
  if (chip.diagnostics > 0) parts.push(`${chip.diagnostics} problem${chip.diagnostics === 1 ? "" : "s"}`);
  return parts.join(" · ");
}
