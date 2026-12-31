/**
 * Whether the index, or a commit made since the turn began, holds changes of a turn (tracker #5881).
 * Reverting the turn undoes them in the work tree only, so they would stay staged or committed.
 *
 * Each changed run of the turn is found in the work tree's file, and compared with what the index and
 * HEAD have in its place (`git diff -U0`). What the turn found unstaged and left unstaged is no reason
 * to refuse, nor is a staged change beside it. A file that cannot be compared is named, never passed over.
 */

export interface Sources {
  /** Runs git in the repository and resolves with its output; bytes that are no UTF-8 are kept as in the patch. */
  git(args: string[], input?: string): Promise<string>;
  /** The text of a file of the work tree in the same way, or null when it cannot be read whole. */
  read(file: string): Promise<string | null>;
}

/** Lines `from` to `to` (exclusive) of the work tree's file, and the lines another version has there. */
interface Span { from: number; to: number; other: string[] }

const HUNK = /^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@/;
const DIFF = ["diff", "-U0", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames"];

const bare = (line: string) => line.replace(/\r$/, "");
const linesOf = (text: string) => {
  const lines = text.split("\n").map(bare);
  if (lines[lines.length - 1] === "") lines.pop();
  return lines;
};

/** The spans of a `git diff -U0` whose new side is the work tree. */
function spans(diff: string): Span[] {
  const found: Span[] = [];
  let span: Span | null = null;
  for (const line of diff.split("\n")) {
    const hunk = HUNK.exec(line);
    if (hunk) {
      const count = hunk[2] === undefined ? 1 : Number(hunk[2]);
      const from = count ? Number(hunk[1]) - 1 : Number(hunk[1]);
      found.push(span = { from, to: from + count, other: [] });
    } else if (span && line.startsWith("-")) span.other.push(bare(line.slice(1)));
  }
  return found;
}

/** The changed runs of the turn's hunks, where they are in the file now (null: one is not found); `other` is what the turn removed. */
function turnRuns(section: string, file: string[]): Span[] | null {
  const runs: Span[] = [];
  for (const text of section.split(/^(?=@@ )/m).slice(1)) {
    const [head, ...rest] = text.split("\n");
    const lines = rest.filter((line) => /^[ +-]/.test(line)).map(bare);
    const after = lines.filter((line) => line[0] !== "-").map((line) => line.slice(1));
    const wanted = Number(HUNK.exec(head)?.[1] ?? 1) - 1;
    // Where git would put it: the nearest place that has all of its lines.
    let start = -1;
    for (let at = 0; at + after.length <= file.length; at++) {
      if ((start < 0 || Math.abs(at - wanted) < Math.abs(start - wanted)) && after.every((line, index) => file[at + index] === line)) start = at;
    }
    if (start < 0) return null;
    let at = start;
    let run: Span | null = null;
    for (const line of lines) {
      if (line[0] === " ") {
        run = null;
        at++;
        continue;
      }
      if (!run) runs.push(run = { from: at, to: at, other: [] });
      if (line[0] === "-") run.other.push(line.slice(1));
      else run.to = ++at;
    }
  }
  return runs;
}

/** The run with every place it could have as well: git may show one of several equal lines as the changed one. */
function widened(run: Span, file: string[]): { from: number; to: number } {
  const added = file.slice(run.from, run.to);
  const moved = added.length ? (run.other.length ? [] : added) : run.other;
  const count = moved.length;
  let { from, to } = run;
  if (count) {
    for (let n = 0; to < file.length && file[to] === moved[n % count]; n++) to++;
    for (let n = 0; from > 0 && file[from - 1] === moved[count - 1 - (n % count)]; n++) from--;
  }
  return { from, to };
}

const touches = (a: { from: number; to: number }, b: { from: number; to: number }) =>
  a.from === a.to || b.from === b.to ? a.from <= b.to && b.from <= a.to : a.from < b.to && b.from < a.to;

/** Whether the index has some of a run: all of it when it does not differ there, else a line of it that HEAD lacks. */
function holds(run: Span, file: string[], index: Span[], head: Span[], committed: boolean): boolean {
  const place = widened(run, file);
  const inIndex = index.filter((span) => touches(place, span));
  const inHead = head.filter((span) => touches(place, span));
  if (!inIndex.length) return inHead.length > 0 || committed;
  if (!inHead.length) return false;
  const staged = inIndex.flatMap((span) => span.other);
  const before = inHead.flatMap((span) => span.other);
  return file.slice(run.from, run.to).some((line) => line.trim() && staged.includes(line) && !before.includes(line))
    || run.other.some((line) => line.trim() && before.includes(line) && !staged.includes(line));
}

/** Whether the index has what a section changes as a whole, without hunks: a file's mode, or a binary file. */
async function holdsWhole(section: string, file: string, born: boolean, committed: boolean, git: Sources["git"]): Promise<boolean> {
  const header = section.split(/^@@ /m)[0];
  const mode = /^new mode (\d+)\r?$/m.exec(header)?.[1];
  const blob = /^(?:GIT binary patch|Binary files )/m.test(header) ? /^index [0-9a-f]+\.\.([0-9a-f]+)/m.exec(header)?.[1] : undefined;
  if (!mode && !blob) return false;
  // `<mode> <blob> <stage>` of the index, `<mode> blob <blob>` of HEAD.
  const entry = async (args: string[]) => /^(\d+) (?:blob )?([0-9a-f]+)/.exec(await git(args));
  const index = await entry(["ls-files", "-s", "-z", "--", file]);
  const head = born ? await entry(["ls-tree", "-z", "HEAD", "--", file]) : null;
  const holds = (at: 1 | 2, wanted: string | undefined) =>
    wanted !== undefined && !!index?.[at].startsWith(wanted) && (committed || !head?.[at].startsWith(wanted));
  return holds(1, mode) || holds(2, blob);
}

/** The names of a `-z` list: `--name-status` gives a letter before each. */
const names = (text: string) => text.split("\0").map((name) => name.replace(/^\n/, "")).filter(Boolean);

/** The name a section has before or after the turn, as Git reads it: it prints some names in quotes. */
async function gitName(section: string, before: boolean, git: Sources["git"]): Promise<string> {
  const record = await git(["apply", "--recount", "--numstat", "-z", ...(before ? ["--reverse"] : []), "-"], section);
  return record.split("\0")[0].split("\t").slice(2).join("\t");
}

/**
 * Whether the index or a commit has some of the turn, or the name of a file for which that cannot be told.
 * `since`: when the turn began (Unix seconds); without it any commit may hold the turn's changes.
 */
export async function indexHoldsTurn(patch: string, since: number | null, { git, read }: Sources): Promise<boolean | { unknown: string }> {
  const listed = names(await git(["diff", "--cached", "--name-status", "--no-renames", "-z"]));
  const staged = new Map<string, string>();
  for (let n = 0; n + 1 < listed.length; n += 2) staged.set(listed[n + 1], listed[n]);
  const born = await git(["rev-parse", "--verify", "--quiet", "HEAD"]).then(() => true, () => false);
  const commits = born && since !== null
    ? new Set(names(await git(["log", "--format=", "--name-only", "--no-renames", "-z", `--since=@${Math.floor(since)}`, "HEAD"]))) : null;
  for (const section of patch.split(/^(?=diff --git )/m)) {
    const header = section.split(/^@@ /m)[0];
    const name = (pattern: RegExp) => { const found = pattern.exec(header)?.[1].replace(/\t$/, ""); return found === "/dev/null" ? undefined : found; };
    const quoted = header.includes('"');
    const from = quoted ? await gitName(section, true, git) : name(/^--- (?:a\/)?(.+?)\r?$/m) ?? name(/^rename from (.+?)\r?$/m) ?? name(/^diff --git a\/(.+) b\/\1\r?$/m);
    const to = quoted ? await gitName(section, false, git) : name(/^\+\+\+ (?:b\/)?(.+?)\r?$/m) ?? name(/^rename to (.+?)\r?$/m) ?? from;
    const added = /^new file mode |^--- \/dev\/null/m.test(header);
    const deleted = /^deleted file mode |^\+\+\+ \/dev\/null/m.test(header);
    const renamed = from !== undefined && to !== undefined && from !== to && !added && !deleted;
    const committed = (file: string) => born && (commits ? commits.has(file) : true);
    if ((added || renamed) && to && staged.get(to) === "A") return true;
    if ((deleted || renamed) && from) {
      if (staged.get(from) === "D") return true;
      if (commits?.has(from) && !(await git(["ls-files", "-z", "--", from]))) return true;
    }
    const file = deleted ? undefined : to;
    if (!file || !(staged.has(file) || committed(file))) continue;
    if (/[\udc80-\udcff]/u.test(file)) return { unknown: file }; // A name that is no UTF-8 cannot be handed to git.
    if (!(await git(["ls-files", "-z", "--", file]))) continue; // Untracked: nothing of it is staged or committed.
    if (await holdsWhole(section, file, born, committed(file), git)) return true;
    if (!/^@@ /m.test(section)) {
      if (added && committed(file)) return true;
      continue;
    }
    const text = await read(file);
    if (text === null) return { unknown: file };
    const lines = linesOf(text);
    const runs = turnRuns(section, lines);
    if (!runs) return { unknown: file };
    const index = spans(await git([...DIFF, "--", file]));
    const head = born ? spans(await git([...DIFF, "HEAD", "--", file])) : [{ from: 0, to: lines.length, other: [] }];
    if (runs.some((run) => holds(run, lines, index, head, committed(file)))) return true;
  }
  return false;
}
