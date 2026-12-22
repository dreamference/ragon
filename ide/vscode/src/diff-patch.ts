/** Reconstruct text from the agent’s unified diffs and streamed apply-patch chunks. */

import * as vscode from "vscode";

export type PatchChangeKind =
  | { type: "add" }
  | { type: "delete" }
  | { type: "update"; movePath?: string | null; move_path?: string | null };

export interface FileUpdateChange {
  path: string;
  kind: PatchChangeKind;
  diff: string;
}

export type PatchOutcome = { ok: true; content: string } | { ok: false; reason: string };

interface SplitText {
  lines: string[];
  eol: "\n" | "\r\n";
  trailingNewline: boolean;
}

export const PATCH_LINE_ENDINGS = "the patch line endings do not match the file";

interface HunkOp {
  kind: "context" | "remove" | "add";
  text: string;
  noEol: boolean;
  crlf: boolean;
}

type ParsedHunk =
  | {
      kind: "numbered";
      oldStart: number;
      oldCount: number;
      newStart: number;
      newCount: number;
      ops: HunkOp[];
    }
  | {
      kind: "context";
      changeContext: string | null;
      isEndOfFile: boolean;
      ops: HunkOp[];
    };

const PREAMBLE_LINE =
  /^(?:diff --git |index |new file mode |deleted file mode |old mode |new mode |similarity index |dissimilarity index |rename from |rename to |copy from |copy to |--- |\+\+\+ )/;
const NUMBERED_HUNK_HEADER = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@(?: .*)?$/;
const CONTEXT_HUNK_HEADER = /^@@(?:\s+(.*))?$/;

/** Target move destination when an update renames or moves a file, else null. */
export function moveTargetOf(kind: PatchChangeKind): string | null {
  if (kind.type !== "update") return null;
  const raw = kind.movePath ?? kind.move_path ?? null;
  return typeof raw === "string" && raw.length > 0 ? raw : null;
}

function stripMoveFooter(diff: string, moveTarget: string | null): string {
  if (!moveTarget) return diff;
  const footer = `\n\nMoved to: ${moveTarget}`;
  if (diff.endsWith(footer)) return diff.slice(0, -footer.length);
  if (diff.endsWith(`${footer}\n`)) return diff.slice(0, -(footer.length + 1));
  return diff;
}

function splitText(raw: string): SplitText {
  const hasCrlf = raw.includes("\r\n");
  const hasBareLf = /(?:^|[^\r])\n/.test(raw);
  const eol: "\n" | "\r\n" = hasCrlf && !hasBareLf ? "\r\n" : "\n";
  const normalized = raw.replace(/\r\n/g, "\n");
  if (normalized.length === 0) {
    return { lines: [], eol, trailingNewline: false };
  }
  if (normalized.endsWith("\n")) {
    return { lines: normalized.slice(0, -1).split("\n"), eol, trailingNewline: true };
  }
  return { lines: normalized.split("\n"), eol, trailingNewline: false };
}

function joinText(lines: readonly string[], eol: "\n" | "\r\n", trailingNewline: boolean): string {
  if (lines.length === 0) return "";
  const body = lines.join(eol);
  return trailingNewline ? `${body}${eol}` : body;
}

/** Parses unified diff hunks (both standard numbered hunks and Codex streaming `@@` progress chunks). */
export function parseUnifiedHunks(diff: string): { ok: true; hunks: ParsedHunk[] } | { ok: false; reason: string } {
  const rawLines = diff.split("\n");
  if (rawLines.at(-1) === "") rawLines.pop();
  const lines = rawLines.map((line) => line.replace(/\r$/, ""));
  const operation = (kind: HunkOp["kind"], text: string, index: number): HunkOp =>
    ({ kind, text, noEol: false, crlf: rawLines[index].endsWith("\r") });
  if (lines.length === 0) return { ok: false, reason: "empty diff" };

  const hunks: ParsedHunk[] = [];
  let index = 0;
  while (index < lines.length && PREAMBLE_LINE.test(lines[index])) {
    index += 1;
  }
  if (index >= lines.length) {
    return { ok: false, reason: "diff holds headers without hunks" };
  }

  while (index < lines.length) {
    const header = lines[index];
    const numbered = NUMBERED_HUNK_HEADER.exec(header);
    if (numbered) {
      const oldStart = Number.parseInt(numbered[1], 10);
      const oldCount = numbered[2] === undefined ? 1 : Number.parseInt(numbered[2], 10);
      const newStart = Number.parseInt(numbered[3], 10);
      const newCount = numbered[4] === undefined ? 1 : Number.parseInt(numbered[4], 10);
      if (![oldStart, oldCount, newStart, newCount].every(Number.isSafeInteger) ||
          (oldStart === 0 && oldCount !== 0) || (newStart === 0 && newCount !== 0)) {
        return { ok: false, reason: "invalid hunk range" };
      }
      const ops: HunkOp[] = [];
      let oldRem = oldCount;
      let newRem = newCount;
      let lastKind: HunkOp["kind"] | null = null;
      index += 1;

      while (index < lines.length && (oldRem > 0 || newRem > 0 || lines[index].startsWith("\\"))) {
        const line = lines[index];
        if (line.startsWith("\\")) {
          if (ops.length === 0 || lastKind === null) {
            return { ok: false, reason: "unexpected no-newline marker" };
          }
          if (lastKind === "context") {
            ops[ops.length - 1].noEol = true;
          } else {
            for (let back = ops.length - 1; back >= 0; back -= 1) {
              if (ops[back].kind === lastKind) {
                ops[back].noEol = true;
                break;
              }
              if (ops[back].kind === "context") break;
            }
          }
          index += 1;
          continue;
        }
        if (line.startsWith(" ") && oldRem > 0 && newRem > 0) {
          ops.push(operation("context", line.slice(1), index));
          oldRem -= 1;
          newRem -= 1;
          lastKind = "context";
          index += 1;
          continue;
        }
        if (line.startsWith("-") && oldRem > 0) {
          ops.push(operation("remove", line.slice(1), index));
          oldRem -= 1;
          lastKind = "remove";
          index += 1;
          continue;
        }
        if (line.startsWith("+") && newRem > 0) {
          ops.push(operation("add", line.slice(1), index));
          newRem -= 1;
          lastKind = "add";
          index += 1;
          continue;
        }
        if (line === "" && oldRem > 0 && newRem > 0) {
          ops.push(operation("context", "", index));
          oldRem -= 1;
          newRem -= 1;
          lastKind = "context";
          index += 1;
          continue;
        }
        return { ok: false, reason: `malformed hunk line: ${line}` };
      }
      if (oldRem !== 0 || newRem !== 0) {
        return { ok: false, reason: "truncated unified diff hunk" };
      }
      hunks.push({ kind: "numbered", oldStart, oldCount, newStart, newCount, ops });
      while (index < lines.length && PREAMBLE_LINE.test(lines[index])) {
        index += 1;
      }
      continue;
    }

    const contextHeader = CONTEXT_HUNK_HEADER.exec(header);
    if (contextHeader) {
      const changeContext = contextHeader[1] !== undefined && contextHeader[1].length > 0 ? contextHeader[1] : null;
      const ops: HunkOp[] = [];
      let isEndOfFile = false;
      let lastKind: HunkOp["kind"] | null = null;
      index += 1;
      while (index < lines.length) {
        const line = lines[index];
        if (NUMBERED_HUNK_HEADER.test(line) || CONTEXT_HUNK_HEADER.test(line) || PREAMBLE_LINE.test(line)) {
          break;
        }
        if (line === "*** End of File") {
          isEndOfFile = true;
          index += 1;
          break;
        }
        if (line.startsWith("\\")) {
          if (ops.length > 0 && lastKind !== null) {
            ops[ops.length - 1].noEol = true;
          }
          index += 1;
          continue;
        }
        if (line.startsWith(" ")) {
          ops.push(operation("context", line.slice(1), index));
          lastKind = "context";
          index += 1;
          continue;
        }
        if (line.startsWith("-")) {
          ops.push(operation("remove", line.slice(1), index));
          lastKind = "remove";
          index += 1;
          continue;
        }
        if (line.startsWith("+")) {
          ops.push(operation("add", line.slice(1), index));
          lastKind = "add";
          index += 1;
          continue;
        }
        return { ok: false, reason: `malformed chunk line: ${line}` };
      }
      hunks.push({ kind: "context", changeContext, isEndOfFile, ops });
      while (index < lines.length && PREAMBLE_LINE.test(lines[index])) {
        index += 1;
      }
      continue;
    }

    return { ok: false, reason: `unexpected diff line: ${header}` };
  }

  return hunks.length > 0 ? { ok: true, hunks } : { ok: false, reason: "no hunks in diff" };
}

function invertHunk(hunk: ParsedHunk): ParsedHunk {
  const invertedOps: HunkOp[] = hunk.ops.map((op) => {
    if (op.kind === "remove") return { ...op, kind: "add" };
    if (op.kind === "add") return { ...op, kind: "remove" };
    return op;
  });
  if (hunk.kind === "numbered") {
    return {
      kind: "numbered",
      oldStart: hunk.newStart,
      oldCount: hunk.newCount,
      newStart: hunk.oldStart,
      newCount: hunk.oldCount,
      ops: invertedOps,
    };
  }
  return {
    kind: "context",
    changeContext: hunk.changeContext,
    isEndOfFile: hunk.isEndOfFile,
    ops: invertedOps,
  };
}

function findSubsequence(
  haystack: readonly string[],
  needle: readonly string[],
  fromIndex: number,
  atEndOnly: boolean,
): number {
  if (needle.length === 0) {
    return atEndOnly ? haystack.length : fromIndex;
  }
  if (atEndOnly) {
    const start = haystack.length - needle.length;
    if (start < fromIndex) return -1;
    for (let offset = 0; offset < needle.length; offset += 1) {
      if (haystack[start + offset] !== needle[offset]) return -1;
    }
    return start;
  }
  for (let start = fromIndex; start + needle.length <= haystack.length; start += 1) {
    let matches = true;
    for (let offset = 0; offset < needle.length; offset += 1) {
      if (haystack[start + offset] !== needle[offset]) {
        matches = false;
        break;
      }
    }
    if (matches) return start;
  }
  return -1;
}

function applyParsedHunks(
  baseText: string,
  hunks: readonly ParsedHunk[],
  options: { requireUniqueContextMatch?: boolean } = {},
): PatchOutcome {
  const base = splitText(baseText);
  // All reconstructed lines use the base EOL. Decline any hunk that would require
  // a conversion or mixed endings, including on the side being reconstructed.
  if (/\r(?!\n)/.test(baseText) || (base.eol === "\n" && baseText.includes("\r\n")) ||
      hunks.some((hunk) => hunk.ops.some((op) =>
        op.text.includes("\r") || (op.noEol ? op.crlf : op.crlf !== (base.eol === "\r\n"))))) {
    return { ok: false, reason: PATCH_LINE_ENDINGS };
  }
  const out: string[] = [];
  let cursor = 0;
  let trailingNewline = base.lines.length === 0 ? true : base.trailingNewline;

  for (const hunk of hunks) {
    let targetIndex: number;
    if (hunk.kind === "numbered") {
      targetIndex = hunk.oldCount === 0 ? hunk.oldStart : hunk.oldStart - 1;
      if (targetIndex < cursor || targetIndex + hunk.oldCount > base.lines.length) {
        return { ok: false, reason: "hunk range does not fit file" };
      }
    } else {
      const oldLines = hunk.ops.filter((op) => op.kind !== "add").map((op) => op.text);
      let searchStart = cursor;
      if (hunk.changeContext !== null) {
        const ctxIdx = base.lines.indexOf(hunk.changeContext, cursor);
        if (ctxIdx < 0) {
          return { ok: false, reason: `context anchor not found: ${hunk.changeContext}` };
        }
        if (
          options.requireUniqueContextMatch &&
          oldLines.length === 0 &&
          !hunk.isEndOfFile &&
          base.lines.indexOf(hunk.changeContext, ctxIdx + 1) >= 0
        ) {
          return { ok: false, reason: "ambiguous context hunk in reverse mode" };
        }
        searchStart = hunk.ops.length > 0 && hunk.ops[0].text === hunk.changeContext ? ctxIdx : ctxIdx + 1;
      }
      if (oldLines.length === 0 && hunk.changeContext === null && !hunk.isEndOfFile && base.lines.length > 0) {
        return { ok: false, reason: "ambiguous unanchored insertion chunk" };
      }
      targetIndex = findSubsequence(
        base.lines,
        oldLines,
        searchStart,
        hunk.isEndOfFile && oldLines.length > 0,
      );
      if (targetIndex < 0) {
        return { ok: false, reason: "chunk lines do not match file" };
      }
      if (
        options.requireUniqueContextMatch &&
        !hunk.isEndOfFile &&
        oldLines.length > 0 &&
        findSubsequence(base.lines, oldLines, targetIndex + 1, false) >= 0
      ) {
        return { ok: false, reason: "ambiguous context hunk in reverse mode" };
      }
    }

    for (let idx = cursor; idx < targetIndex; idx += 1) {
      out.push(base.lines[idx]);
    }

    let pos = targetIndex;
    let lastOldOp: HunkOp | null = null;
    let lastNewOp: HunkOp | null = null;

    for (const op of hunk.ops) {
      if (op.kind === "context") {
        if (pos >= base.lines.length || base.lines[pos] !== op.text) {
          return { ok: false, reason: "context line mismatch" };
        }
        out.push(op.text);
        pos += 1;
        lastOldOp = op;
        lastNewOp = op;
      } else if (op.kind === "remove") {
        if (pos >= base.lines.length || base.lines[pos] !== op.text) {
          return { ok: false, reason: "removed line mismatch" };
        }
        pos += 1;
        lastOldOp = op;
      } else {
        out.push(op.text);
        lastNewOp = op;
      }
    }

    if (pos === base.lines.length) {
      if (lastOldOp && (lastOldOp.noEol ? base.trailingNewline :
          hunk.kind === "numbered" && !base.trailingNewline)) {
        return { ok: false, reason: "end-of-file newline mismatch" };
      }
      if (lastNewOp === null) {
        if (lastOldOp !== null) trailingNewline = true;
      } else {
        if (lastNewOp.noEol) {
          trailingNewline = false;
        } else if (lastNewOp.kind === "add" || hunk.kind === "numbered") {
          trailingNewline = true;
        } else {
          trailingNewline = base.trailingNewline;
        }
      }
    }

    cursor = pos;
  }

  for (let idx = cursor; idx < base.lines.length; idx += 1) {
    out.push(base.lines[idx]);
  }
  if (out.length === 0) {
    return { ok: true, content: "" };
  }
  return { ok: true, content: joinText(out, base.eol, trailingNewline) };
}

/** Applies a unified diff forward onto `baseText`. */
export function applyUnifiedDiff(baseText: string, diffText: string): PatchOutcome {
  const parsed = parseUnifiedHunks(diffText);
  if (!parsed.ok) return parsed;
  return applyParsedHunks(baseText, parsed.hunks);
}

/** Applies a unified diff in reverse onto `afterText`. */
export function applyUnifiedDiffReverse(afterText: string, diffText: string): PatchOutcome {
  const parsed = parseUnifiedHunks(diffText);
  if (!parsed.ok) return parsed;
  return applyParsedHunks(
    afterText,
    parsed.hunks.map((hunk) => invertHunk(hunk)),
    { requireUniqueContextMatch: true },
  );
}

/** Computes the proposed text for `ragon-proposed:` from disk text (`null` when absent) and `change`. */
export function applyForwardChange(diskText: string | null, change: FileUpdateChange): PatchOutcome {
  switch (change.kind.type) {
    // The app-server sends complete file contents for add and delete.
    case "add":
      return { ok: true, content: change.diff };
    case "delete":
      return diskText === change.diff
        ? { ok: true, content: "" }
        : { ok: false, reason: "file content differs from deleted text" };
    case "update": {
      if (diskText === null) {
        return { ok: false, reason: "file to update does not exist on disk" };
      }
      const stripped = stripMoveFooter(change.diff, moveTargetOf(change.kind));
      if (stripped.trim() === "") {
        return { ok: true, content: diskText };
      }
      return applyUnifiedDiff(diskText, stripped);
    }
  }
}

/** Computes the before-apply text for `ragon-before:` (and N4 undo) from current disk text and `change`. */
export function applyReverseChange(diskText: string | null, change: FileUpdateChange): PatchOutcome {
  switch (change.kind.type) {
    case "add":
      return diskText === change.diff
        ? { ok: true, content: "" }
        : { ok: false, reason: "file was modified since it was added" };
    case "delete":
      return diskText === null
        ? { ok: true, content: change.diff }
        : { ok: false, reason: "file was recreated since deletion" };
    case "update": {
      if (diskText === null) {
        return { ok: false, reason: "updated file is missing on disk" };
      }
      const stripped = stripMoveFooter(change.diff, moveTargetOf(change.kind));
      if (stripped.trim() === "") {
        return { ok: true, content: diskText };
      }
      return applyUnifiedDiffReverse(diskText, stripped);
    }
  }
}

/** Full editor range covering `text`, for `TextEditorEdit.replace`. */
export function fullTextRange(text: string): vscode.Range {
  if (text.length === 0) {
    return new vscode.Range(0, 0, 0, 0);
  }
  const lines = text.split(/\r?\n/);
  const endLine = lines.length - 1;
  const endChar = lines[endLine].length;
  return new vscode.Range(0, 0, endLine, endChar);
}
