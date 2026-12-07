/**
 * Native diffs, virtual document providers (`ragon-proposed:` and `ragon-before:`), multi-file
 * turn diffs, and N4 `WorkspaceEdit` turn undo (specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §5).
 *
 * By D5, this module never writes workspace files directly: proposed and before-apply documents
 * exist only in memory under read-only virtual schemes, and N4 undo applies one `vscode.WorkspaceEdit`
 * so the user sees it in the editor and can undo it with the editor's own undo stack.
 */

import { randomBytes } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import * as vscode from "vscode";
import { STRINGS } from "./strings";

export const PROPOSED_SCHEME = "ragon-proposed";
export const BEFORE_SCHEME = "ragon-before";

export const ACCEPT_DIFF_COMMAND = "ragon.diff.accept";
export const DECLINE_DIFF_COMMAND = "ragon.diff.decline";
export const REVIEW_CHANGES_COMMAND = "ragon.reviewChanges";
export const UNDO_TURN_COMMAND = "ragon.undoTurnChanges";

export type PatchChangeKind =
  | { type: "add" }
  | { type: "delete" }
  | { type: "update"; movePath?: string | null; move_path?: string | null };

export type PatchApplyStatus = "inProgress" | "completed" | "failed" | "declined";

export interface FileUpdateChange {
  path: string;
  kind: PatchChangeKind;
  diff: string;
}

export interface FileChangeRecord {
  id: string;
  threadId: string;
  turnId: string;
  cwd?: string | null;
  status: PatchApplyStatus;
  changes: FileUpdateChange[];
}

export interface FileSystemReader {
  readText(filePath: string): string | null;
  realpath(filePath: string): string | null;
  isSymlink(filePath: string): boolean;
}

export type PatchOutcome = { ok: true; content: string } | { ok: false; reason: string };

export interface ResolvedWorkspaceFile {
  fsPath: string;
  displayPath: string;
  rootPath: string;
}

export type OpenFileDiffResult =
  | { opened: true; mode: "proposed" | "completed"; leftUri: vscode.Uri; rightUri: vscode.Uri }
  | { opened: false; fallback: "diffText"; diff: string; reason: string };

export interface FallbackDiffEntry {
  path: string;
  diff: string;
  reason: string;
}

export type OpenTurnDiffResult =
  | {
      opened: true;
      resources: [vscode.Uri, vscode.Uri, vscode.Uri][];
      fallbackFiles: FallbackDiffEntry[];
    }
  | {
      opened: false;
      fallback: "diffText";
      fallbackFiles: FallbackDiffEntry[];
    };

export interface UndoSkippedFile {
  path: string;
  reason: string;
}

export interface UndoTurnResult {
  applied: string[];
  skipped: UndoSkippedFile[];
  note: string | null;
  editApplied: boolean;
}

export interface DiffManagerOptions {
  fs?: FileSystemReader;
  workspaceRoots?: () => readonly string[];
  onFallbackToDiffText?: (info: {
    threadId: string;
    turnId: string;
    itemId: string;
    path: string;
    diff: string;
    reason: string;
  }) => void;
}

interface SplitText {
  lines: string[];
  eol: "\n" | "\r\n";
  trailingNewline: boolean;
}

interface HunkOp {
  kind: "context" | "remove" | "add";
  text: string;
  noEol: boolean;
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

interface VirtualEntry {
  token: string;
  scheme: typeof PROPOSED_SCHEME | typeof BEFORE_SCHEME;
  uriPath: string;
  uri: vscode.Uri;
  content: string;
  proposal?: {
    threadId: string;
    turnId: string;
    itemId: string;
    fsPath: string;
  };
}

export const nodeFileSystemReader: FileSystemReader = {
  readText(filePath: string): string | null {
    try {
      const stat = fs.statSync(filePath);
      if (!stat.isFile()) return null;
      return fs.readFileSync(filePath, "utf8");
    } catch {
      return null;
    }
  },
  realpath(filePath: string): string | null {
    try {
      return fs.realpathSync(filePath);
    } catch {
      return null;
    }
  },
  isSymlink(filePath: string): boolean {
    try {
      return fs.lstatSync(filePath).isSymbolicLink();
    } catch {
      return false;
    }
  },
};

const MAX_VIRTUAL_ENTRIES = 512;
const GIT_INTERNALS = /(^|[\\/])\.git([\\/]|$)/i;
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

function rawDiffLines(diff: string): string[] {
  const normalized = diff.replace(/\r\n/g, "\n");
  if (normalized.length === 0) return [];
  return normalized.endsWith("\n") ? normalized.slice(0, -1).split("\n") : normalized.split("\n");
}

function isUnifiedForSingleSide(diff: string, allowedPrefix: "+" | "-"): boolean {
  const lines = rawDiffLines(diff);
  if (lines.length === 0) return false;
  let index = 0;
  while (index < lines.length && PREAMBLE_LINE.test(lines[index])) {
    index += 1;
  }
  if (index >= lines.length || !NUMBERED_HUNK_HEADER.test(lines[index])) {
    return false;
  }
  let sawHunk = false;
  while (index < lines.length) {
    const line = lines[index];
    if (NUMBERED_HUNK_HEADER.test(line)) {
      sawHunk = true;
      index += 1;
      continue;
    }
    if (line.startsWith(allowedPrefix) || line.startsWith("\\")) {
      index += 1;
      continue;
    }
    return false;
  }
  return sawHunk;
}

/** Parses unified diff hunks (both standard numbered hunks and Codex streaming `@@` progress chunks). */
export function parseUnifiedHunks(diff: string): { ok: true; hunks: ParsedHunk[] } | { ok: false; reason: string } {
  const lines = rawDiffLines(diff);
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
          ops.push({ kind: "context", text: line.slice(1), noEol: false });
          oldRem -= 1;
          newRem -= 1;
          lastKind = "context";
          index += 1;
          continue;
        }
        if (line.startsWith("-") && oldRem > 0) {
          ops.push({ kind: "remove", text: line.slice(1), noEol: false });
          oldRem -= 1;
          lastKind = "remove";
          index += 1;
          continue;
        }
        if (line.startsWith("+") && newRem > 0) {
          ops.push({ kind: "add", text: line.slice(1), noEol: false });
          newRem -= 1;
          lastKind = "add";
          index += 1;
          continue;
        }
        if (line === "" && oldRem > 0 && newRem > 0) {
          ops.push({ kind: "context", text: "", noEol: false });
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
          ops.push({ kind: "context", text: line.slice(1), noEol: false });
          lastKind = "context";
          index += 1;
          continue;
        }
        if (line.startsWith("-")) {
          ops.push({ kind: "remove", text: line.slice(1), noEol: false });
          lastKind = "remove";
          index += 1;
          continue;
        }
        if (line.startsWith("+")) {
          ops.push({ kind: "add", text: line.slice(1), noEol: false });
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
    if (op.kind === "remove") return { kind: "add", text: op.text, noEol: op.noEol };
    if (op.kind === "add") return { kind: "remove", text: op.text, noEol: op.noEol };
    return { kind: "context", text: op.text, noEol: op.noEol };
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
      if (lastOldOp?.noEol && base.trailingNewline) {
        return { ok: false, reason: "end-of-file newline mismatch" };
      }
      if (lastNewOp !== null) {
        if (lastNewOp.noEol) {
          trailingNewline = false;
        } else if (lastNewOp.kind === "add") {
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
    case "add": {
      if (isUnifiedForSingleSide(change.diff, "+")) {
        return applyUnifiedDiff("", change.diff);
      }
      return { ok: true, content: change.diff };
    }
    case "delete": {
      if (diskText === null) {
        return { ok: false, reason: "file to delete does not exist on disk" };
      }
      if (change.diff === "") {
        return { ok: true, content: "" };
      }
      if (isUnifiedForSingleSide(change.diff, "-")) {
        return applyUnifiedDiff(diskText, change.diff);
      }
      return diskText === change.diff
        ? { ok: true, content: "" }
        : { ok: false, reason: "file content differs from deleted text" };
    }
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
    case "add": {
      const expected = applyForwardChange(null, change);
      if (!expected.ok) return expected;
      if (diskText === null || diskText !== expected.content) {
        return { ok: false, reason: "file was modified since it was added" };
      }
      return { ok: true, content: "" };
    }
    case "delete": {
      if (diskText !== null) {
        return { ok: false, reason: "file was recreated since deletion" };
      }
      if (isUnifiedForSingleSide(change.diff, "-")) {
        return applyUnifiedDiffReverse("", change.diff);
      }
      return { ok: true, content: change.diff };
    }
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

/** Full editor range covering `text`, for `WorkspaceEdit.replace`. */
export function fullTextRange(text: string): vscode.Range {
  if (text.length === 0) {
    return new vscode.Range(0, 0, 0, 0);
  }
  const lines = text.split(/\r?\n/);
  const endLine = lines.length - 1;
  const endChar = lines[endLine].length;
  return new vscode.Range(0, 0, endLine, endChar);
}

function hasWorkspaceSymlinkSegment(
  rootPath: string,
  targetPath: string,
  fsReader: FileSystemReader,
): boolean {
  const rel = path.relative(rootPath, targetPath);
  if (!rel || rel.startsWith("..") || path.isAbsolute(rel)) {
    return false;
  }
  let walk = rootPath;
  for (const segment of rel.split(path.sep)) {
    if (!segment) continue;
    walk = path.join(walk, segment);
    if (fsReader.isSymlink(walk)) {
      return true;
    }
  }
  return false;
}

/**
 * Resolves `rawPath` safely inside `roots`: refuses null bytes, `.git` internals (case-insensitively,
 * including through symlinks), relative escapes, and symlinks (including dangling symlinks) pointing
 * outside the workspace root.
 */
export function resolveWorkspaceFile(
  rawPath: string,
  roots: readonly string[],
  cwd?: string | null,
  fsReader: FileSystemReader = nodeFileSystemReader,
): ResolvedWorkspaceFile | null {
  if (!rawPath || rawPath.includes("\0") || GIT_INTERNALS.test(rawPath)) {
    return null;
  }
  const normalizedRoots = roots.filter((r) => Boolean(r) && path.isAbsolute(r)).map((r) => path.resolve(r));
  if (normalizedRoots.length === 0) {
    return null;
  }

  let baseDir = normalizedRoots[0];
  if (cwd && !cwd.includes("\0") && path.isAbsolute(cwd)) {
    const resolvedCwd = path.resolve(cwd);
    const matchingCwdRoot = normalizedRoots.find((root) => {
      const rel = path.relative(root, resolvedCwd);
      return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
    });
    if (matchingCwdRoot) baseDir = resolvedCwd;
  }

  const candidate = path.isAbsolute(rawPath) ? path.resolve(rawPath) : path.resolve(baseDir, rawPath);
  const matchingRoot = normalizedRoots.find((root) => {
    const rel = path.relative(root, candidate);
    return rel !== "" && !rel.startsWith("..") && !path.isAbsolute(rel);
  });
  if (!matchingRoot) {
    return null;
  }

  const lexicalRel = path.relative(matchingRoot, candidate);
  if (GIT_INTERNALS.test(candidate) || GIT_INTERNALS.test(lexicalRel)) {
    return null;
  }

  const realRoot = fsReader.realpath(matchingRoot) ?? matchingRoot;
  const relativeSegments = lexicalRel.split(path.sep);
  let walkPath = matchingRoot;
  for (const segment of relativeSegments) {
    if (GIT_INTERNALS.test(segment)) {
      return null;
    }
    walkPath = path.join(walkPath, segment);
    if (fsReader.isSymlink(walkPath)) {
      const targetReal = fsReader.realpath(walkPath);
      if (targetReal === null) {
        return null;
      }
      const realRel = path.relative(realRoot, targetReal);
      if (
        realRel === "" ||
        realRel.startsWith("..") ||
        path.isAbsolute(realRel) ||
        GIT_INTERNALS.test(realRel)
      ) {
        return null;
      }
    }
  }

  let ancestor = candidate;
  while (ancestor.length >= matchingRoot.length) {
    const realAncestor = fsReader.realpath(ancestor);
    if (realAncestor !== null) {
      const realRel = path.relative(realRoot, realAncestor);
      if (
        (ancestor === candidate && realRel === "") ||
        realRel.startsWith("..") ||
        path.isAbsolute(realRel) ||
        GIT_INTERNALS.test(realRel)
      ) {
        return null;
      }
      const tailRel = path.relative(ancestor, candidate);
      if (tailRel && GIT_INTERNALS.test(tailRel)) {
        return null;
      }
      break;
    }
    const parent = path.dirname(ancestor);
    if (parent === ancestor) break;
    ancestor = parent;
  }

  const displayPath = lexicalRel.split(path.sep).join("/");
  return { fsPath: candidate, displayPath, rootPath: matchingRoot };
}

class ScopedContentProvider implements vscode.TextDocumentContentProvider {
  private readonly didChange = new vscode.EventEmitter<vscode.Uri>();
  readonly onDidChange = this.didChange.event;

  constructor(
    private readonly scheme: typeof PROPOSED_SCHEME | typeof BEFORE_SCHEME,
    private readonly lookup: (token: string) => VirtualEntry | undefined,
  ) {}

  provideTextDocumentContent(uri: vscode.Uri): string {
    if (uri.scheme !== this.scheme) {
      throw new Error(`unexpected URI scheme: ${uri.scheme}`);
    }
    const params = new URLSearchParams(uri.query);
    const token = params.get("token");
    if (!token) {
      throw new Error("unregistered Ragon virtual document");
    }
    const entry = this.lookup(token);
    if (!entry || entry.scheme !== this.scheme || entry.uriPath !== uri.path) {
      throw new Error("unregistered Ragon virtual document");
    }
    return entry.content;
  }

  notifyChanged(uri: vscode.Uri): void {
    this.didChange.fire(uri);
  }

  dispose(): void {
    this.didChange.dispose();
  }
}

function itemStorageKey(threadId: string, itemId: string): string {
  return `${JSON.stringify(threadId)}:${JSON.stringify(itemId)}`;
}

function turnStorageKey(threadId: string, turnId: string): string {
  return `${JSON.stringify(threadId)}:${JSON.stringify(turnId)}`;
}

/**
 * Manages `ragon-proposed:` and `ragon-before:` virtual documents, native single-file and multi-file
 * diffs, dirty-vs-disk comparison diffs, and N4 `WorkspaceEdit` undo.
 */
export class DiffManager {
  private readonly fsReader: FileSystemReader;
  private readonly rootsSource: () => readonly string[];
  private readonly onFallback?: DiffManagerOptions["onFallbackToDiffText"];
  private readonly secret = randomBytes(12).toString("hex");
  private seq = 0;

  private readonly entries = new Map<string, VirtualEntry>();
  private readonly proposedBySlot = new Map<string, VirtualEntry>();
  private readonly items = new Map<string, FileChangeRecord>();
  private readonly turnItemIds = new Map<string, string[]>();
  private readonly threadCwds = new Map<string, string>();

  readonly proposedProvider: ScopedContentProvider;
  readonly beforeProvider: ScopedContentProvider;

  constructor(options: DiffManagerOptions = {}) {
    this.fsReader = options.fs ?? nodeFileSystemReader;
    this.rootsSource =
      options.workspaceRoots ??
      (() => (vscode.workspace.workspaceFolders ?? []).map((folder) => folder.uri.fsPath));
    this.onFallback = options.onFallbackToDiffText;
    this.proposedProvider = new ScopedContentProvider(PROPOSED_SCHEME, (token) => this.entries.get(token));
    this.beforeProvider = new ScopedContentProvider(BEFORE_SCHEME, (token) => this.entries.get(token));
  }

  /** Remembers the folder of a thread so relative change paths resolve inside it. */
  setThreadCwd(threadId: string, cwd: string): void {
    if (cwd && !cwd.includes("\0") && path.isAbsolute(cwd)) {
      this.threadCwds.set(threadId, cwd);
    }
  }

  threadCwd(threadId: string): string | null {
    return this.threadCwds.get(threadId) ?? null;
  }

  workspaceRoots(): readonly string[] {
    return this.rootsSource();
  }

  resolveFile(rawPath: string, threadId?: string, explicitCwd?: string | null): ResolvedWorkspaceFile | null {
    const cwd = explicitCwd ?? (threadId ? this.threadCwds.get(threadId) ?? null : null);
    return resolveWorkspaceFile(rawPath, this.workspaceRoots(), cwd, this.fsReader);
  }

  getItem(threadId: string, itemId: string): FileChangeRecord | undefined {
    return this.items.get(itemStorageKey(threadId, itemId));
  }

  turnItems(threadId: string, turnId: string): FileChangeRecord[] {
    const ids = this.turnItemIds.get(turnStorageKey(threadId, turnId)) ?? [];
    return ids
      .map((itemId) => this.items.get(itemStorageKey(threadId, itemId)))
      .filter((item): item is FileChangeRecord => item !== undefined);
  }

  lastCompletedTurnWithChanges(threadId: string): string | null {
    let lastTurn: string | null = null;
    for (const item of this.items.values()) {
      if (item.threadId === threadId && item.status === "completed" && item.changes.length > 0) {
        lastTurn = item.turnId;
      }
    }
    return lastTurn;
  }

  /** Records or updates a `fileChange` item (`item/started`, `patchUpdated`, `item/completed`). */
  upsertItem(record: FileChangeRecord): void {
    const key = itemStorageKey(record.threadId, record.id);
    const cwd = record.cwd ?? this.threadCwds.get(record.threadId) ?? null;
    const stored: FileChangeRecord = {
      ...record,
      cwd,
      changes: record.changes.map((c) => ({ ...c })),
    };
    this.items.set(key, stored);

    const tKey = turnStorageKey(record.threadId, record.turnId);
    const list = this.turnItemIds.get(tKey) ?? [];
    if (!list.includes(record.id)) {
      list.push(record.id);
      this.turnItemIds.set(tKey, list);
    }

    if (stored.status === "inProgress") {
      this.refreshItemProposedEntries(stored);
    }
  }

  /** Updates an in-progress item's proposed virtual documents on `item/fileChange/patchUpdated`. */
  applyPatchUpdated(params: {
    threadId: string;
    turnId: string;
    itemId: string;
    changes: FileUpdateChange[];
  }): void {
    const existing = this.getItem(params.threadId, params.itemId);
    const record: FileChangeRecord = {
      id: params.itemId,
      threadId: params.threadId,
      turnId: params.turnId,
      cwd: existing?.cwd ?? this.threadCwds.get(params.threadId) ?? null,
      status: existing?.status === "completed" ? "completed" : "inProgress",
      changes: params.changes.map((c) => ({ ...c })),
    };
    this.upsertItem(record);
  }

  /** Recomputes in-progress `ragon-proposed:` documents touching `savedFsPath` after the user saves a file. */
  refreshProposedForSavedFile(savedFsPath: string): void {
    const resolvedSaved = path.resolve(savedFsPath);
    for (const item of this.items.values()) {
      if (item.status !== "inProgress") continue;
      for (const change of item.changes) {
        const resolved = this.resolveFile(change.path, item.threadId, item.cwd);
        if (resolved && resolved.fsPath === resolvedSaved) {
          this.upsertProposedForChange(item, change, resolved);
        }
      }
    }
  }

  /** Returns the `ragon-proposed:` URI for a specific change on an item, if within the workspace and patchable. */
  proposedUriFor(threadId: string, itemId: string, rawPath: string): vscode.Uri | null {
    const item = this.getItem(threadId, itemId);
    if (!item) return null;
    const resolved = this.resolveFile(rawPath, threadId, item.cwd);
    if (!resolved) return null;
    const slot = `${itemStorageKey(threadId, itemId)}:${resolved.fsPath}`;
    const existing = this.proposedBySlot.get(slot);
    if (existing) return existing.uri;
    const change = item.changes.find((c) => this.resolveFile(c.path, threadId, item.cwd)?.fsPath === resolved.fsPath);
    if (!change) return null;
    return this.upsertProposedForChange(item, change, resolved)?.uri ?? null;
  }

  /** Resolves which pending proposal a `ragon-proposed:` URI belongs to, or null if not one. */
  resolveProposalFromUri(
    uri: vscode.Uri,
  ): { threadId: string; turnId: string; itemId: string; fsPath: string } | null {
    if (uri.scheme !== PROPOSED_SCHEME) return null;
    const token = new URLSearchParams(uri.query).get("token");
    if (!token) return null;
    const entry = this.entries.get(token);
    if (!entry || entry.uriPath !== uri.path || !entry.proposal) return null;
    return { ...entry.proposal };
  }

  /** Opens a native single-file diff (`vscode.diff`) for a proposed or completed `fileChange` item. */
  async openFileDiff(threadId: string, itemId: string, rawPath?: string): Promise<OpenFileDiffResult> {
    const item = this.getItem(threadId, itemId);
    if (!item || item.changes.length === 0) {
      return { opened: false, fallback: "diffText", diff: "", reason: "unknown fileChange item" };
    }
    const change = rawPath
      ? item.changes.find(
          (candidate) =>
            candidate.path === rawPath ||
            moveTargetOf(candidate.kind) === rawPath ||
            this.resolveFile(candidate.path, threadId, item.cwd)?.displayPath === rawPath ||
            this.resolveFile(candidate.path, threadId, item.cwd)?.fsPath === rawPath,
        )
      : item.changes[0];
    if (!change) {
      return { opened: false, fallback: "diffText", diff: "", reason: "change path not found in item" };
    }

    if (item.status !== "completed") {
      const resolvedSource = this.resolveFile(change.path, threadId, item.cwd);
      if (!resolvedSource) {
        this.emitFallback(item, change.path, change.diff, "path is outside the workspace");
        return {
          opened: false,
          fallback: "diffText",
          diff: change.diff,
          reason: "path is outside the workspace",
        };
      }
      const proposedEntry = this.upsertProposedForChange(item, change, resolvedSource);
      if (!proposedEntry) {
        this.emitFallback(item, resolvedSource.displayPath, change.diff, "patch does not apply cleanly");
        return {
          opened: false,
          fallback: "diffText",
          diff: change.diff,
          reason: "patch does not apply cleanly",
        };
      }
      const diskExists = this.fsReader.readText(resolvedSource.fsPath) !== null;
      const leftUri =
        change.kind.type === "add" && !diskExists
          ? this.allocateEntry(BEFORE_SCHEME, resolvedSource.fsPath, "").uri
          : vscode.Uri.file(resolvedSource.fsPath);
      await vscode.commands.executeCommand(
        "vscode.diff",
        leftUri,
        proposedEntry.uri,
        STRINGS.proposedDiffTitle(resolvedSource.displayPath),
      );
      return { opened: true, mode: "proposed", leftUri, rightUri: proposedEntry.uri };
    }

    const moveDest = moveTargetOf(change.kind);
    const resolvedCurrent = this.resolveFile(moveDest ?? change.path, threadId, item.cwd);
    const resolvedOrig = this.resolveFile(change.path, threadId, item.cwd);
    if (!resolvedCurrent || !resolvedOrig) {
      this.emitFallback(item, change.path, change.diff, "path is outside the workspace");
      return {
        opened: false,
        fallback: "diffText",
        diff: change.diff,
        reason: "path is outside the workspace",
      };
    }

    const diskText = this.fsReader.readText(resolvedCurrent.fsPath);
    const reversed = applyReverseChange(diskText, change);
    if (!reversed.ok) {
      this.emitFallback(item, resolvedCurrent.displayPath, change.diff, reversed.reason);
      return {
        opened: false,
        fallback: "diffText",
        diff: change.diff,
        reason: reversed.reason,
      };
    }

    const beforeEntry = this.allocateEntry(BEFORE_SCHEME, resolvedOrig.fsPath, reversed.content);
    const rightUri =
      change.kind.type === "delete"
        ? this.allocateEntry(PROPOSED_SCHEME, resolvedCurrent.fsPath, "").uri
        : vscode.Uri.file(resolvedCurrent.fsPath);
    await vscode.commands.executeCommand(
      "vscode.diff",
      beforeEntry.uri,
      rightUri,
      STRINGS.completedDiffTitle(resolvedCurrent.displayPath),
    );
    return { opened: true, mode: "completed", leftUri: beforeEntry.uri, rightUri };
  }

  /** Opens all changed files of a turn as one native multi-file diff (`vscode.changes`). */
  async openTurnDiff(threadId: string, turnId: string): Promise<OpenTurnDiffResult> {
    const items = this.turnItems(threadId, turnId);
    const resources: [vscode.Uri, vscode.Uri, vscode.Uri][] = [];
    const fallbackFiles: FallbackDiffEntry[] = [];

    const inProgress = items.filter((item) => item.status === "inProgress");
    if (inProgress.length > 0) {
      for (const item of inProgress) {
        for (const change of item.changes) {
          const resolved = this.resolveFile(change.path, threadId, item.cwd);
          if (!resolved) {
            fallbackFiles.push({ path: change.path, diff: change.diff, reason: "path is outside the workspace" });
            continue;
          }
          const proposedEntry = this.upsertProposedForChange(item, change, resolved);
          if (!proposedEntry) {
            fallbackFiles.push({
              path: resolved.displayPath,
              diff: change.diff,
              reason: "patch does not apply cleanly",
            });
            continue;
          }
          const diskExists = this.fsReader.readText(resolved.fsPath) !== null;
          const leftUri =
            change.kind.type === "add" && !diskExists
              ? this.allocateEntry(BEFORE_SCHEME, resolved.fsPath, "").uri
              : vscode.Uri.file(resolved.fsPath);
          resources.push([vscode.Uri.file(resolved.fsPath), leftUri, proposedEntry.uri]);
        }
      }
    } else {
      const plan = this.computeTurnReversePlan(threadId, turnId, false);
      for (const skip of plan.skipped) {
        const lastDiff = plan.rawDiffByPath.get(skip.path) ?? "";
        fallbackFiles.push({ path: skip.path, diff: lastDiff, reason: skip.reason });
      }
      for (const step of plan.reversible) {
        const beforeUri = this.allocateEntry(BEFORE_SCHEME, step.beforeFsPath, step.beforeContent ?? "").uri;
        const afterUri =
          step.currentContent === null
            ? this.allocateEntry(PROPOSED_SCHEME, step.currentFsPath, "").uri
            : vscode.Uri.file(step.currentFsPath);
        resources.push([vscode.Uri.file(step.currentFsPath), beforeUri, afterUri]);
      }
    }

    if (resources.length === 0) {
      return { opened: false, fallback: "diffText", fallbackFiles };
    }
    await vscode.commands.executeCommand(
      "vscode.changes",
      STRINGS.turnDiffTitle(resources.length),
      resources,
    );
    return { opened: true, resources, fallbackFiles };
  }

  /**
   * Opens a diff comparing open dirty editor buffer(s) against the on-disk file(s) after an
   * unapproved workspace-write `fileChange` landed on disk (§5 dirty-buffer `"Compare"`).
   */
  async openDirtyVsDiskDiff(
    targets: readonly { docUri: vscode.Uri; fsPath: string; displayPath: string }[],
  ): Promise<void> {
    if (targets.length === 0) return;
    if (targets.length === 1) {
      const target = targets[0];
      const diskText = this.fsReader.readText(target.fsPath) ?? "";
      const diskUri = this.allocateEntry(PROPOSED_SCHEME, target.fsPath, diskText).uri;
      await vscode.commands.executeCommand(
        "vscode.diff",
        target.docUri,
        diskUri,
        STRINGS.compareDirtyTitle(target.displayPath),
      );
      return;
    }
    const tuples: [vscode.Uri, vscode.Uri, vscode.Uri][] = targets.map((target) => {
      const diskText = this.fsReader.readText(target.fsPath) ?? "";
      const diskUri = this.allocateEntry(PROPOSED_SCHEME, target.fsPath, diskText).uri;
      return [target.docUri, target.docUri, diskUri];
    });
    await vscode.commands.executeCommand("vscode.changes", STRINGS.turnDiffTitle(tuples.length), tuples);
  }

  /** Closes any open diff editor tabs showing `ragon-proposed:` documents for `(threadId, itemId[, turnId])`. */
  async closeApprovalDiffTabs(threadId: string, itemId: string, turnId?: string): Promise<number> {
    const matchesProposal = (uri: unknown): boolean => {
      if (!(uri instanceof vscode.Uri) || uri.scheme !== PROPOSED_SCHEME) return false;
      const resolved = this.resolveProposalFromUri(uri);
      return (
        resolved !== null &&
        resolved.threadId === threadId &&
        resolved.itemId === itemId &&
        (turnId === undefined || resolved.turnId === turnId)
      );
    };

    const tabsToClose = this.collectTabsMatching(matchesProposal);
    const slotPrefix = `${itemStorageKey(threadId, itemId)}:`;
    for (const [slot, entry] of this.proposedBySlot.entries()) {
      if (
        slot.startsWith(slotPrefix) &&
        (turnId === undefined || entry.proposal?.turnId === turnId)
      ) {
        entry.proposal = undefined;
        this.proposedBySlot.delete(slot);
      }
    }
    if (tabsToClose.length > 0) {
      await vscode.window.tabGroups.close(tabsToClose);
    }
    return tabsToClose.length;
  }

  /** Forgets every recorded item, turn and thread folder (child exit, restart, binary switch). */
  clearState(): void {
    this.items.clear();
    this.turnItemIds.clear();
    this.threadCwds.clear();
    this.proposedBySlot.clear();
  }

  /** Closes all tracked `ragon-proposed:` approval diff tabs and invalidates active proposal bindings on `reset()`. */
  async closeAllApprovalDiffTabs(): Promise<number> {
    const matchesAnyProposal = (uri: unknown): boolean => {
      if (!(uri instanceof vscode.Uri) || uri.scheme !== PROPOSED_SCHEME) return false;
      return this.resolveProposalFromUri(uri) !== null;
    };

    const tabsToClose = this.collectTabsMatching(matchesAnyProposal);
    this.proposedBySlot.clear();
    for (const entry of this.entries.values()) {
      entry.proposal = undefined;
    }
    if (tabsToClose.length > 0) {
      await vscode.window.tabGroups.close(tabsToClose);
    }
    return tabsToClose.length;
  }

  /**
   * N4 `"Undo turn's changes"`: reverse-applies a turn's completed `fileChange` diffs as one
   * `vscode.WorkspaceEdit`, skipping files modified since, holding unsaved editor edits, or
   * traversing symbolic links with a clear note. Never calls `thread/revert`.
   */
  async undoTurnChanges(threadId: string, turnId: string): Promise<UndoTurnResult> {
    const plan = this.computeTurnReversePlan(threadId, turnId, true);
    const edit = new vscode.WorkspaceEdit();
    const applied: string[] = [];
    const skipped: UndoSkippedFile[] = [...plan.skipped];

    for (const step of plan.reversible) {
      if (
        hasWorkspaceSymlinkSegment(step.rootPath, step.currentFsPath, this.fsReader) ||
        hasWorkspaceSymlinkSegment(step.rootPath, step.beforeFsPath, this.fsReader)
      ) {
        skipped.push({ path: step.displayPath, reason: "path is a symbolic link" });
        continue;
      }

      const currentUri = vscode.Uri.file(step.currentFsPath);
      const beforeUri = vscode.Uri.file(step.beforeFsPath);

      if (step.beforeContent === null) {
        edit.deleteFile(currentUri, { ignoreIfNotExists: false });
        applied.push(step.displayPath);
        continue;
      }

      if (step.currentContent === null) {
        edit.createFile(beforeUri, { overwrite: false });
        if (step.beforeContent.length > 0) {
          edit.insert(beforeUri, new vscode.Position(0, 0), step.beforeContent);
        }
        applied.push(step.displayPath);
        continue;
      }

      if (step.currentFsPath !== step.beforeFsPath) {
        if (step.beforeContent !== step.currentContent) {
          edit.replace(currentUri, fullTextRange(step.currentContent), step.beforeContent);
        }
        edit.renameFile(currentUri, beforeUri, { overwrite: false });
        applied.push(step.displayPath);
        continue;
      }

      if (step.beforeContent !== step.currentContent) {
        edit.replace(currentUri, fullTextRange(step.currentContent), step.beforeContent);
        applied.push(step.displayPath);
      }
    }

    let editApplied = false;
    if (applied.length > 0) {
      editApplied = await vscode.workspace.applyEdit(edit);
    }

    const note = skipped.length > 0 ? STRINGS.undoSkippedNote(skipped) : null;
    if (note !== null) {
      await vscode.window.showWarningMessage(note);
    }

    return { applied, skipped, note, editApplied };
  }

  dispose(): void {
    this.entries.clear();
    this.proposedBySlot.clear();
    this.items.clear();
    this.turnItemIds.clear();
    this.threadCwds.clear();
    this.proposedProvider.dispose();
    this.beforeProvider.dispose();
  }

  realPathOf(filePath: string): string | null {
    return this.fsReader.realpath(filePath);
  }

  hasOpenApprovalDiffTabs(
    predicate?: (proposal: { threadId: string; turnId: string; itemId: string; fsPath: string }) => boolean,
  ): boolean {
    const matchesUri = (u: unknown): boolean => {
      if (!(u instanceof vscode.Uri) || u.scheme !== PROPOSED_SCHEME) return false;
      const resolved = this.resolveProposalFromUri(u);
      if (resolved === null) return false;
      return predicate ? predicate(resolved) : true;
    };
    return this.collectTabsMatching(matchesUri).length > 0;
  }

  private collectTabsMatching(matchesUri: (uri: unknown) => boolean): vscode.Tab[] {
    const matched: vscode.Tab[] = [];
    for (const group of vscode.window.tabGroups.all) {
      for (const tab of group.tabs) {
        const input = tab.input as
          | { uri?: unknown; original?: unknown; modified?: unknown; textDiffs?: { original?: unknown; modified?: unknown }[] }
          | undefined;
        if (!input) continue;
        if (matchesUri(input.uri) || matchesUri(input.original) || matchesUri(input.modified)) {
          matched.push(tab);
          continue;
        }
        if (
          Array.isArray(input.textDiffs) &&
          input.textDiffs.some((entry) => matchesUri(entry.original) || matchesUri(entry.modified))
        ) {
          matched.push(tab);
        }
      }
    }
    return matched;
  }

  private allocateEntry(
    scheme: typeof PROPOSED_SCHEME | typeof BEFORE_SCHEME,
    fsPath: string,
    content: string,
    proposal?: VirtualEntry["proposal"],
  ): VirtualEntry {
    this.seq += 1;
    const token = `${this.secret}-${this.seq}`;
    const uri = vscode.Uri.from({
      scheme,
      path: fsPath,
      query: `token=${encodeURIComponent(token)}`,
    });
    const entry: VirtualEntry = { token, scheme, uriPath: uri.path, uri, content, proposal };
    this.entries.set(token, entry);
    if (this.entries.size > MAX_VIRTUAL_ENTRIES) {
      for (const [oldToken, oldEntry] of this.entries) {
        if (!oldEntry.proposal) {
          this.entries.delete(oldToken);
          if (this.entries.size <= MAX_VIRTUAL_ENTRIES) break;
        }
      }
      while (this.entries.size > MAX_VIRTUAL_ENTRIES) {
        const oldest = this.entries.keys().next().value;
        if (oldest === undefined) break;
        this.entries.delete(oldest);
      }
    }
    return entry;
  }

  private refreshItemProposedEntries(item: FileChangeRecord): void {
    for (const change of item.changes) {
      const resolved = this.resolveFile(change.path, item.threadId, item.cwd);
      if (!resolved) continue;
      this.upsertProposedForChange(item, change, resolved);
    }
  }

  private upsertProposedForChange(
    item: FileChangeRecord,
    change: FileUpdateChange,
    resolved: ResolvedWorkspaceFile,
  ): VirtualEntry | null {
    const diskText = this.fsReader.readText(resolved.fsPath);
    const outcome = applyForwardChange(diskText, change);
    if (!outcome.ok) return null;

    const slot = `${itemStorageKey(item.threadId, item.id)}:${resolved.fsPath}`;
    const existing = this.proposedBySlot.get(slot);
    if (existing) {
      const changed = existing.content !== outcome.content;
      existing.content = outcome.content;
      existing.proposal = {
        threadId: item.threadId,
        turnId: item.turnId,
        itemId: item.id,
        fsPath: resolved.fsPath,
      };
      if (changed) {
        this.proposedProvider.notifyChanged(existing.uri);
      }
      return existing;
    }

    const created = this.allocateEntry(PROPOSED_SCHEME, resolved.fsPath, outcome.content, {
      threadId: item.threadId,
      turnId: item.turnId,
      itemId: item.id,
      fsPath: resolved.fsPath,
    });
    this.proposedBySlot.set(slot, created);
    return created;
  }

  private emitFallback(item: FileChangeRecord, filePath: string, diff: string, reason: string): void {
    this.onFallback?.({
      threadId: item.threadId,
      turnId: item.turnId,
      itemId: item.id,
      path: filePath,
      diff,
      reason,
    });
  }

  private diagnoseRefusedPathReason(rawPath: string, threadId: string, explicitCwd?: string | null): string {
    if (!rawPath || rawPath.includes("\0")) {
      return "path is outside the workspace";
    }
    if (GIT_INTERNALS.test(rawPath)) {
      return "path targets .git internals";
    }
    const roots = this.workspaceRoots()
      .filter((r) => Boolean(r) && path.isAbsolute(r))
      .map((r) => path.resolve(r));
    if (roots.length === 0) {
      return "path is outside the workspace";
    }
    const cwd = explicitCwd ?? this.threadCwds.get(threadId) ?? null;
    let baseDir = roots[0];
    if (cwd && !cwd.includes("\0") && path.isAbsolute(cwd)) {
      const resolvedCwd = path.resolve(cwd);
      const underRoot = roots.some((root) => {
        const rel = path.relative(root, resolvedCwd);
        return rel === "" || (!rel.startsWith("..") && !path.isAbsolute(rel));
      });
      if (underRoot) baseDir = resolvedCwd;
    }
    const candidate = path.isAbsolute(rawPath) ? path.resolve(rawPath) : path.resolve(baseDir, rawPath);
    if (GIT_INTERNALS.test(candidate)) {
      return "path targets .git internals";
    }
    const matchingRoot = roots.find((root) => {
      const rel = path.relative(root, candidate);
      return rel !== "" && !rel.startsWith("..") && !path.isAbsolute(rel);
    });
    if (!matchingRoot) {
      return "path is outside the workspace";
    }
    if (hasWorkspaceSymlinkSegment(matchingRoot, candidate, this.fsReader)) {
      return "path is a symbolic link";
    }
    const realRoot = this.fsReader.realpath(matchingRoot) ?? matchingRoot;
    let ancestor = candidate;
    while (ancestor.length >= matchingRoot.length) {
      const realAncestor = this.fsReader.realpath(ancestor);
      if (realAncestor !== null) {
        const realRel = path.relative(realRoot, realAncestor);
        if (GIT_INTERNALS.test(realRel)) {
          return "path targets .git internals";
        }
        break;
      }
      const parent = path.dirname(ancestor);
      if (parent === ancestor) break;
      ancestor = parent;
    }
    return "path is outside the workspace";
  }

  private computeTurnReversePlan(
    threadId: string,
    turnId: string,
    forUndo: boolean,
  ): {
    reversible: {
      displayPath: string;
      rootPath: string;
      currentFsPath: string;
      beforeFsPath: string;
      currentContent: string | null;
      beforeContent: string | null;
    }[];
    skipped: UndoSkippedFile[];
    rawDiffByPath: Map<string, string>;
  } {
    const completed = this.turnItems(threadId, turnId).filter((item) => item.status === "completed");
    const dirtyFsPaths = new Set<string>();
    if (forUndo) {
      for (const doc of vscode.workspace.textDocuments) {
        if (doc.isDirty && doc.uri.scheme === "file") {
          const resolvedDoc = path.resolve(doc.uri.fsPath);
          dirtyFsPaths.add(resolvedDoc);
          const realDoc = this.fsReader.realpath(resolvedDoc);
          if (realDoc) dirtyFsPaths.add(realDoc);
        }
      }
    }

    interface SimFileState {
      rootPath: string;
      initialFsPath: string;
      initialContent: string | null;
      simContent: string | null;
      displayPath: string;
      failedReason: string | null;
    }

    const byCurrentPath = new Map<string, SimFileState>();
    const rawDiffByPath = new Map<string, string>();
    const skipped: UndoSkippedFile[] = [];
    const failedPaths = new Set<string>();

    const getOrInitState = (resolved: ResolvedWorkspaceFile): SimFileState => {
      const existing = byCurrentPath.get(resolved.fsPath);
      if (existing) return existing;
      const isSymlink =
        forUndo && hasWorkspaceSymlinkSegment(resolved.rootPath, resolved.fsPath, this.fsReader);
      const diskContent = isSymlink ? null : this.fsReader.readText(resolved.fsPath);
      const realResolved = isSymlink ? null : this.fsReader.realpath(resolved.fsPath);
      const isDirty =
        dirtyFsPaths.has(resolved.fsPath) || (realResolved !== null && dirtyFsPaths.has(realResolved));
      const state: SimFileState = {
        rootPath: resolved.rootPath,
        initialFsPath: resolved.fsPath,
        initialContent: diskContent,
        simContent: diskContent,
        displayPath: resolved.displayPath,
        failedReason: isSymlink
          ? "path is a symbolic link"
          : isDirty
            ? "file has unsaved editor edits"
            : null,
      };
      byCurrentPath.set(resolved.fsPath, state);
      return state;
    };

    for (let itemIdx = completed.length - 1; itemIdx >= 0; itemIdx -= 1) {
      const item = completed[itemIdx];
      for (let chIdx = item.changes.length - 1; chIdx >= 0; chIdx -= 1) {
        const change = item.changes[chIdx];
        const moveDest = moveTargetOf(change.kind);
        const resolvedSource = this.resolveFile(change.path, threadId, item.cwd);
        const resolvedAfter = moveDest ? this.resolveFile(moveDest, threadId, item.cwd) : resolvedSource;

        if (!resolvedSource || !resolvedAfter) {
          const badRaw = !resolvedSource ? change.path : (moveDest ?? change.path);
          const badLabel = badRaw || "<invalid>";
          if (!failedPaths.has(badLabel)) {
            failedPaths.add(badLabel);
            rawDiffByPath.set(badLabel, change.diff);
            skipped.push({
              path: badLabel,
              reason: this.diagnoseRefusedPathReason(badRaw, threadId, item.cwd),
            });
          }
          continue;
        }

        rawDiffByPath.set(resolvedAfter.displayPath, change.diff);
        rawDiffByPath.set(resolvedSource.displayPath, change.diff);

        const afterState = getOrInitState(resolvedAfter);
        if (afterState.failedReason !== null) {
          if (!failedPaths.has(afterState.displayPath)) {
            failedPaths.add(afterState.displayPath);
            skipped.push({ path: afterState.displayPath, reason: afterState.failedReason });
          }
          continue;
        }

        if (moveDest && resolvedSource.fsPath !== resolvedAfter.fsPath) {
          const sourceState = getOrInitState(resolvedSource);
          if (sourceState.failedReason !== null || sourceState.simContent !== null) {
            const reason = sourceState.failedReason ?? "original path now exists on disk";
            afterState.failedReason = reason;
            if (!failedPaths.has(afterState.displayPath)) {
              failedPaths.add(afterState.displayPath);
              skipped.push({ path: afterState.displayPath, reason });
            }
            continue;
          }
        }

        const reversed = applyReverseChange(afterState.simContent, change);
        if (!reversed.ok) {
          afterState.failedReason = reversed.reason;
          if (!failedPaths.has(afterState.displayPath)) {
            failedPaths.add(afterState.displayPath);
            skipped.push({ path: afterState.displayPath, reason: reversed.reason });
          }
          continue;
        }

        const nextContent: string | null = change.kind.type === "add" ? null : reversed.content;
        if (moveDest && resolvedSource.fsPath !== resolvedAfter.fsPath) {
          byCurrentPath.delete(resolvedAfter.fsPath);
          byCurrentPath.set(resolvedSource.fsPath, {
            rootPath: resolvedSource.rootPath,
            initialFsPath: afterState.initialFsPath,
            initialContent: afterState.initialContent,
            simContent: nextContent,
            displayPath: resolvedSource.displayPath,
            failedReason: null,
          });
        } else {
          afterState.simContent = nextContent;
        }
      }
    }

    const reversible: {
      displayPath: string;
      rootPath: string;
      currentFsPath: string;
      beforeFsPath: string;
      currentContent: string | null;
      beforeContent: string | null;
    }[] = [];

    for (const [beforeFsPath, state] of byCurrentPath.entries()) {
      if (state.failedReason !== null) continue;
      if (state.initialFsPath === beforeFsPath && state.initialContent === state.simContent) {
        continue;
      }
      reversible.push({
        displayPath: state.displayPath,
        rootPath: state.rootPath,
        currentFsPath: state.initialFsPath,
        beforeFsPath,
        currentContent: state.initialContent,
        beforeContent: state.simContent,
      });
    }

    return { reversible, skipped, rawDiffByPath };
  }
}
