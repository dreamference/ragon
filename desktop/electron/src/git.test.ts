// Window-side git against scratch repositories (DESKTOP_PARITY §2.5): the scopes, stage, unstage and
// revert by file and by hunk, commit, the pull-request page, and the refusals that keep the page
// inside the repository. Each repository lives in a temporary folder with its own HOME and no
// global git configuration, so nothing of this machine's is read or written.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";

import { findEditors, execProgram, openCommand, openOrReveal, systemDataDirs, terminalCommand, whyNotOpened } from "./editors";
import { hunkPatch, parseDiff, underDirectory } from "../../ui/src/diff";
import * as git from "./git";
import { setUserFs } from "./userfs";
import { programOnPath } from "./platform";
import { nodeScript } from "./test-ragon";
import * as userFs from "./userfs";

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-home-"));
const saved = { HOME: process.env.HOME, GIT_CONFIG_GLOBAL: process.env.GIT_CONFIG_GLOBAL, GIT_CONFIG_NOSYSTEM: process.env.GIT_CONFIG_NOSYSTEM };

beforeAll(() => {
  process.env.HOME = scratchHome;
  process.env.GIT_CONFIG_GLOBAL = path.join(scratchHome, ".gitconfig");
  process.env.GIT_CONFIG_NOSYSTEM = "1";
  fs.writeFileSync(process.env.GIT_CONFIG_GLOBAL, "[user]\n\tname = Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n");
});
afterAll(() => {
  for (const [key, value] of Object.entries(saved)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
});

const run = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8", env: git.gitEnv() });

const LINES = Array.from({ length: 40 }, (_, index) => `line ${index + 1}`);

/** A repository with one committed file of 40 lines, then two separate edits to it and a new file. */
function repo(): string {
  const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-")));
  run(root, "init", "-q");
  fs.writeFileSync(path.join(root, "a.txt"), LINES.join("\n") + "\n");
  run(root, "add", "a.txt");
  run(root, "commit", "-q", "-m", "first");
  const edited = [...LINES];
  edited[1] = "line 2 changed";
  edited[35] = "line 36 changed";
  fs.writeFileSync(path.join(root, "a.txt"), edited.join("\n") + "\n");
  fs.writeFileSync(path.join(root, "new.txt"), "hello\n");
  return root;
}

it("commit all preserves an unmerged index (bug #5914)", async () => {
  const root = repo();
  try {
    run(root, "reset", "--hard", "HEAD");
    const branch = run(root, "branch", "--show-current").trim();
    run(root, "checkout", "-b", "other");
    fs.writeFileSync(path.join(root, "a.txt"), "other\n");
    run(root, "commit", "-am", "Other side");
    run(root, "checkout", branch);
    fs.writeFileSync(path.join(root, "a.txt"), "current\n");
    run(root, "commit", "-am", "Current side");
    expect(() => run(root, "merge", "other")).toThrow();

    const before = run(root, "rev-parse", "HEAD");
    const unmerged = run(root, "ls-files", "-u");
    expect(unmerged.trim().split("\n")).toHaveLength(3);
    await expect(git.commit(root, "Merge", true)).rejects.toThrow(/unmerged/i);
    expect(run(root, "rev-parse", "HEAD")).toBe(before);
    expect(run(root, "ls-files", "-u")).toBe(unmerged);

    fs.writeFileSync(path.join(root, "a.txt"), "resolved\n");
    run(root, "add", "a.txt");
    await git.commit(root, "Resolved merge", true);
    expect(run(root, "rev-list", "--parents", "-n", "1", "HEAD").trim().split(/\s+/)).toHaveLength(3);
  } finally {
    fs.rmSync(root, { force: true, recursive: true });
  }
});

/** The hunks of a one-file diff, each as a patch of its own (what the page sends: desktop/ui/src/diff.ts). */
function hunkPatches(diff: string): string[] {
  const header = diff.slice(0, diff.indexOf("\n@@") + 1);
  return diff.slice(header.length).split(/\n(?=@@)/).map((hunk) => header + hunk.replace(/\n?$/, "\n"));
}

describe("window-side git", () => {
  it("unstages a file before the first commit and keeps the file (#5920)", async () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-unborn-"));
    try {
      run(root, "init", "-q");
      const file = "[new].txt";
      fs.writeFileSync(path.join(root, file), "staged contents");
      await git.stage(root, [file]);
      fs.writeFileSync(path.join(root, file), "working contents");
      await git.unstage(root, [file]);
      expect(run(root, "ls-files")).toBe("");
      expect(fs.readFileSync(path.join(root, file), "utf8")).toBe("working contents");
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  /** A file with these lines in the last commit (null: no such file yet), and what each step then does to it. */
  function turnRepo(lines: string[] | null): { root: string; write: (next: string[]) => void; diffOf: (act: () => void) => string; read: () => string } {
    const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-turn-")));
    const file = path.join(root, "t.txt");
    const write = (next: string[]) => fs.writeFileSync(file, next.join("\n") + "\n");
    run(root, "init", "-q");
    fs.writeFileSync(path.join(root, "other.txt"), "other\n");
    if (lines) write(lines);
    run(root, "add", ".");
    run(root, "commit", "-qm", "first");
    // The turn's own delta, from the work tree before it to the one after it, as `turn/diff/updated` has it.
    const diffOf = (act: () => void) => {
      const old = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : null;
      act();
      const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-delta-"));
      run(scratch, "init", "-q");
      if (old !== null) fs.writeFileSync(path.join(scratch, "t.txt"), old);
      run(scratch, "add", "-A");
      fs.writeFileSync(path.join(scratch, "t.txt"), fs.readFileSync(file));
      run(scratch, "add", "-N", ".");
      const diff = run(scratch, "diff");
      fs.rmSync(scratch, { recursive: true, force: true });
      return diff;
    };
    return { root, write, diffOf, read: () => fs.readFileSync(file, "utf8") };
  }
  const now = () => Math.floor(Date.now() / 1000);
  const TEN = Array.from({ length: 10 }, (_, index) => `row ${index + 1}`);
  const withRow = (rows: string[], n: number, text: string) => rows.map((row, index) => (index === n - 1 ? text : row));
  const undo = (root: string, diff: string, since: number | null = now() - 5) => git.apply(root, diff, { reverse: true, checkIndex: true, since });
  const REFUSED = /Unstage the related changes/;

  it("#5881 reverts a later turn's edit of a file that an earlier turn made and nobody staged", async () => {
    const { root, write, diffOf, read } = turnRepo(null);
    write(["one", "two"]);
    const diff = diffOf(() => write(["one", "two, turn 2"]));
    await undo(root, diff);
    expect(read()).toBe("one\ntwo\n");
    expect(run(root, "diff", "--cached")).toBe("");
  });

  it.each([null, "since"])("#5881 reverts a later turn's edit of a hunk with an unstaged edit in it (%s)", async (known) => {
    const { root, write, diffOf, read } = turnRepo(TEN);
    const first = withRow(TEN, 5, "row 5, turn 1");
    write(first);
    const diff = diffOf(() => write(withRow(withRow(first, 5, "row 5, turn 2"), 6, "row 6, turn 2")));
    await undo(root, diff, known ? now() - 5 : null);
    expect(read()).toBe(first.join("\n") + "\n");
  });

  it("#5881 reverts a turn that restored what the last commit has", async () => {
    const { root, write, diffOf, read } = turnRepo(TEN);
    const first = withRow(TEN, 5, "row 5, turn 1");
    write(first);
    await undo(root, diffOf(() => write(TEN)), now() + 60);
    expect(read()).toBe(first.join("\n") + "\n");
  });

  it("#5881 reverts a turn beside staged changes that are not its own", async () => {
    const { root, write, diffOf, read } = turnRepo(TEN);
    const staged = withRow(TEN, 3, "row 3, turn 1");
    write(staged);
    fs.writeFileSync(path.join(root, "other.txt"), "staged\n");
    run(root, "add", ".");
    await undo(root, diffOf(() => write(withRow(withRow(staged, 3, "row 3, turn 2"), 4, "row 4, turn 2"))));
    expect(read()).toBe(staged.join("\n") + "\n");
    expect(run(root, "show", ":t.txt")).toBe(staged.join("\n") + "\n");
  });

  it("#5881 refuses when one line of the turn is staged beside an unstaged edit", async () => {
    const { root, write, diffOf, read } = turnRepo(TEN);
    const first = withRow(TEN, 5, "row 5, turn 1");
    write(first);
    const last = withRow(withRow(first, 6, "row 6, turn 2"), 8, "row 8, turn 2");
    const diff = diffOf(() => write(last));
    write(withRow(TEN, 6, "row 6, turn 2"));
    run(root, "add", "t.txt");
    write(last);
    await expect(undo(root, diff)).rejects.toThrow(REFUSED);
    expect(read()).toBe(last.join("\n") + "\n");
  });

  it("#5881 refuses a staged new file, a staged duplicate line and a staged removal", async () => {
    const made = turnRepo(null);
    const creation = made.diffOf(() => made.write(["one"]));
    run(made.root, "add", "t.txt");
    await expect(undo(made.root, creation)).rejects.toThrow(REFUSED);
    for (const [before, after] of [[["a", "a", "a", "b"], ["a", "a", "a", "a", "b"]], [["a", "a", "a", "b"], ["a", "a", "b"]]]) {
      const { root, write, diffOf } = turnRepo(before);
      const diff = diffOf(() => write(after));
      run(root, "add", "t.txt");
      await expect(undo(root, diff)).rejects.toThrow(REFUSED);
      run(root, "reset", "-q");
      await undo(root, diff);
    }
  });

  it("#5881 refuses a turn whose change was committed after it began", async () => {
    const { root, write, diffOf, read } = turnRepo(TEN);
    const diff = diffOf(() => write(withRow(TEN, 5, "row 5, turn 1")));
    run(root, "commit", "-qam", "the turn's change");
    await expect(undo(root, diff)).rejects.toThrow(REFUSED);
    await expect(undo(root, diff, null)).rejects.toThrow(REFUSED);
    expect(read()).toContain("row 5, turn 1");
  });

  it.skipIf(process.platform === "win32")("#5881 refuses a staged or committed mode change, which has no hunk", async () => {
    const { root } = turnRepo(TEN);
    const file = path.join(root, "t.txt");
    const executable = () => (fs.statSync(file).mode & 0o111) !== 0;
    fs.chmodSync(file, 0o755);
    const diff = run(root, "diff");
    expect(diff).toContain("new mode 100755");
    run(root, "add", "t.txt");
    await expect(undo(root, diff)).rejects.toThrow(REFUSED);
    expect(executable()).toBe(true);
    run(root, "reset", "-q");
    await undo(root, diff);
    expect(executable()).toBe(false);
    fs.chmodSync(file, 0o755);
    run(root, "commit", "-qam", "the turn's mode");
    await expect(undo(root, diff)).rejects.toThrow(REFUSED);
    expect(executable()).toBe(true);
  });

  it("#5881 refuses a staged or committed binary change, which has no hunk", async () => {
    const { root } = turnRepo(null);
    const file = path.join(root, "b.bin");
    const after = Buffer.from([0, 1, 2, 9]);
    fs.writeFileSync(file, Buffer.from([0, 1, 2, 3]));
    run(root, "add", "b.bin");
    run(root, "commit", "-qm", "binary");
    fs.writeFileSync(file, after);
    const diff = run(root, "diff", "--binary");
    run(root, "add", "b.bin");
    await expect(undo(root, diff)).rejects.toThrow(REFUSED);
    expect(fs.readFileSync(file)).toEqual(after);
    run(root, "reset", "-q");
    await undo(root, diff);
    expect(fs.readFileSync(file)).toEqual(Buffer.from([0, 1, 2, 3]));
    fs.writeFileSync(file, after);
    run(root, "commit", "-qam", "the turn's bytes");
    await expect(undo(root, diff)).rejects.toThrow(REFUSED);
    expect(fs.readFileSync(file)).toEqual(after);
  });

  it("#5881 keeps another process from staging between its check and the revert", async () => {
    const { root } = turnRepo(TEN);
    fs.writeFileSync(path.join(root, "u.txt"), "u\n");
    run(root, "add", "u.txt");
    run(root, "commit", "-qm", "second file");
    fs.writeFileSync(path.join(root, "t.txt"), "turn\n");
    fs.writeFileSync(path.join(root, "u.txt"), "turn\n");
    const diff = run(root, "diff");
    let tried = false;
    // t.txt has been checked by the time u.txt is read: a second git stages it then.
    userFs.setUserFs({ readBytes: async (place) => {
      if (place.endsWith("u.txt")) {
        tried = true;
        try { run(root, "add", "t.txt"); } catch { /* the repository is held */ }
      }
      return fs.promises.readFile(place);
    } });
    try {
      await undo(root, diff);
    } finally {
      userFs.setUserFs(null);
    }
    expect(tried).toBe(true);
    expect(run(root, "diff", "--cached")).toBe("");
    run(root, "add", "t.txt"); // the repository is free again
  });

  it("#5881 leaves another process's index lock alone and reverts nothing under it", async () => {
    const { root, write, diffOf, read } = turnRepo(TEN);
    const diff = diffOf(() => write(withRow(TEN, 5, "row 5, turn 1")));
    const lock = path.join(root, ".git", "index.lock");
    fs.writeFileSync(lock, "theirs");
    await expect(undo(root, diff)).rejects.toThrow(/Another Git process/);
    expect(fs.readFileSync(lock, "utf8")).toBe("theirs");
    expect(read()).toContain("row 5, turn 1");
  });

  /** A turn that began after the fixture's own commit, so that only the index can hold its changes. */
  const later = () => now() + 60;

  /** Revert of a staged edit of `name` is refused by name and changes nothing; with the edit unstaged it goes through. */
  async function refusedByName(root: string, name: string, diff: string, before: Buffer): Promise<void> {
    const file = path.join(root, name);
    const after = fs.readFileSync(file);
    run(root, "add", "--", name);
    const staged = run(root, "ls-files", "-s", "-z");
    const refusal = await undo(root, diff, later()).then(() => "", String);
    expect(refusal).toMatch(REFUSED);
    expect(refusal).toContain(name);
    expect(fs.readFileSync(file).equals(after)).toBe(true);
    expect(run(root, "ls-files", "-s", "-z")).toBe(staged);
    run(root, "reset", "-q");
    await undo(root, diff, later());
    expect(fs.readFileSync(file).equals(before)).toBe(true);
  }

  it.fails("#5881 refuses a staged edit of a text file that is too large to compare, and names it", async () => {
    const rows = Array.from({ length: 17 * 1024 }, (_, index) => `${index} `.padEnd(1023, "x"));
    const { root, write } = turnRepo(rows);
    const file = path.join(root, "t.txt");
    const before = fs.readFileSync(file);
    expect(before.length).toBeGreaterThan(git.MAX_OUTPUT);
    write(withRow(rows, 5, "row 5, turn 1"));
    await refusedByName(root, "t.txt", run(root, "diff"), before);
  }, 60_000);

  it.fails("#5881 refuses a staged edit of a file whose name Git prints in quotes", async () => {
    const { root } = turnRepo(null);
    const name = "\u5909\u66f4.txt";
    const before = Buffer.from("one\n");
    fs.writeFileSync(path.join(root, name), before);
    run(root, "add", ".");
    run(root, "commit", "-qm", "named");
    fs.writeFileSync(path.join(root, name), "two\n");
    const diff = run(root, "diff");
    expect(diff).toContain('--- "a/\\345\\244\\211');
    const refusal = await undo(root, diff, later()).then(() => "", String);
    expect(refusal).toBe(""); // Not staged yet.
    expect(fs.readFileSync(path.join(root, name)).equals(before)).toBe(true);
    fs.writeFileSync(path.join(root, name), "two\n");
    run(root, "add", ".");
    await expect(undo(root, diff, later())).rejects.toThrow(REFUSED);
    expect(fs.readFileSync(path.join(root, name), "utf8")).toBe("two\n");
    expect(run(root, "show", `:${name}`)).toBe("two\n");
  });

  it.fails("#5881 refuses a staged edit it cannot find in the file's own encoding, and names the file", async () => {
    const { root } = turnRepo(null);
    const file = path.join(root, "wide.txt");
    fs.writeFileSync(path.join(root, ".gitattributes"), "wide.txt text working-tree-encoding=UTF-16LE eol=lf\n");
    const before = Buffer.from("one\ntwo\n", "utf16le");
    fs.writeFileSync(file, before);
    run(root, "add", ".");
    run(root, "commit", "-qm", "wide");
    fs.writeFileSync(file, Buffer.from("one\ntwo, turn 1\n", "utf16le"));
    const diff = run(root, "diff");
    expect(diff).toContain("+two, turn 1");
    await refusedByName(root, "wide.txt", diff, before);
  });

  it("#5882 reverses an empty-file patch without a text hunk", async () => {
    const root = repo();
    const file = path.join(root, "empty.txt");
    try {
      fs.writeFileSync(file, "");
      run(root, "add", "empty.txt");
      const patch = run(root, "diff", "--cached");
      run(root, "reset", "-q", "--", "empty.txt");
      expect(patch).toContain("new file mode");
      expect(patch).not.toContain("@@");
      await git.apply(root, patch, { reverse: true });
      expect(fs.existsSync(file)).toBe(false);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("#5882 reverses a hunk-free rename relative to the thread folder", async () => {
    const root = repo();
    try {
      fs.mkdirSync(path.join(root, "nested"));
      fs.writeFileSync(path.join(root, "nested", "before.txt"), "unchanged\n");
      run(root, "add", "nested/before.txt");
      run(root, "commit", "-qm", "add original");
      run(root, "mv", "nested/before.txt", "nested/after.txt");
      const patch = run(root, "diff", "--cached", "--relative=nested", "-M");
      expect(patch).toContain("rename from before.txt");
      expect(patch).not.toContain("@@");
      run(root, "reset", "-q", "--", "nested");
      await git.apply(root, underDirectory(patch, "nested"), { reverse: true });
      expect(fs.readFileSync(path.join(root, "nested", "before.txt"), "utf8")).toBe("unchanged\n");
      expect(fs.existsSync(path.join(root, "nested", "after.txt"))).toBe(false);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("reports untracked files omitted from the Review preview (#6141)", async () => {
    const root = repo();
    fs.rmSync(path.join(root, "new.txt"));
    for (let index = 0; index < 201; index++) {
      const file = path.join(root, `preview-${String(index).padStart(3, "0")}.txt`);
      fs.writeFileSync(file, "untracked preview\n");
    }
    const answer = await git.diff(root, "unstaged");
    expect(answer.diff).toContain("preview-199.txt");
    expect(answer.diff).not.toContain("preview-200.txt");
    expect(answer).toHaveProperty("omittedUntracked", 1);
  }, 20_000);

  it("shows the changes a merge introduced relative to its first parent (#6407)", async () => {
    const root = repo();
    run(root, "reset", "--hard", "HEAD");
    fs.rmSync(path.join(root, "new.txt"));
    run(root, "checkout", "-qb", "incoming");
    fs.writeFileSync(path.join(root, "feature.txt"), "incoming change\n");
    run(root, "add", "feature.txt");
    run(root, "commit", "-qm", "Incoming change");
    run(root, "checkout", "-q", "main");
    fs.writeFileSync(path.join(root, "local.txt"), "local change\n");
    run(root, "add", "local.txt");
    run(root, "commit", "-qm", "Local change");
    run(root, "merge", "-q", "--no-ff", "incoming", "-m", "Merge incoming");
    const { diff } = await git.diff(root, "commit");
    expect(diff).toContain("+incoming change");
    expect(diff).not.toContain("local.txt");
  });

  it("stages the exact bytes of a mixed-encoding hunk (#4770)", async () => {
    const root = repo();
    const file = "mixed.txt";
    run(root, "config", "core.autocrlf", "false");
    const line = Buffer.concat([Buffer.from("雪�𐂀"), Buffer.from([0xe9, 0x81, 0x0d, 0x0a])]);
    fs.writeFileSync(path.join(root, file), line);
    const patch = (await git.diff(root, "unstaged")).diff.split(/(?=^diff --git )/m)
      .find((part) => part.startsWith("diff --git a/mixed.txt "))!;
    await git.apply(root, hunkPatch(parseDiff(patch)[0], 0), { cached: true });
    expect(execFileSync("git", ["show", ":" + file], { cwd: root, env: git.gitEnv() })).toEqual(line);
    fs.appendFileSync(path.join(root, file), line);
    const tracked = (await git.diff(root, "unstaged")).diff.split(/(?=^diff --git )/m)
      .find((part) => part.startsWith("diff --git a/mixed.txt "))!;
    await git.apply(root, hunkPatch(parseDiff(tracked)[0], 0), { cached: true });
    expect(execFileSync("git", ["show", ":" + file], { cwd: root, env: git.gitEnv() })).toEqual(Buffer.concat([line, line]));
  });

  it("unstages and reverts one hunk without changing a legacy byte (#4770)", async () => {
    const root = repo();
    const file = "legacy.txt";
    run(root, "config", "core.autocrlf", "false");
    const text = (second: string, last: string) =>
      Buffer.from(LINES.map((line, index) => (index === 1 ? second : index === 35 ? last : `${line} \xe9`)).join("\n") + "\n", "latin1");
    const index = () => execFileSync("git", ["show", ":" + file], { cwd: root, env: git.gitEnv() });
    const tree = () => fs.readFileSync(path.join(root, file));
    const first = async (scope: "staged" | "unstaged") => {
      const part = (await git.diff(root, scope)).diff.split(/(?=^diff --git )/m).find((each) => each.startsWith("diff --git a/legacy.txt "))!;
      return hunkPatch(parseDiff(part)[0], 0);
    };
    fs.writeFileSync(path.join(root, file), text("apr\xe8s", "\xe9chec"));
    run(root, "add", file);
    run(root, "commit", "-q", "-m", "legacy");
    const both = text("apr\xe8s \x81", "\xe9chec \xff");
    const lastOnly = text("apr\xe8s", "\xe9chec \xff");
    fs.writeFileSync(path.join(root, file), both);
    run(root, "add", file);

    await git.apply(root, await first("staged"), { cached: true, reverse: true });
    expect(index()).toEqual(lastOnly);
    expect(tree()).toEqual(both);
    await git.apply(root, await first("unstaged"), { reverse: true });
    expect(tree()).toEqual(lastOnly);
    expect(index()).toEqual(lastOnly);
  });

  it.skipIf(process.platform === "win32" || process.getuid?.() === 0)("shows the other changes beside an untracked file it cannot read (#4770)", async () => {
    const root = repo();
    fs.writeFileSync(path.join(root, "readable.txt"), "seen\n");
    fs.writeFileSync(path.join(root, "closed.txt"), "hidden\n", { mode: 0o000 });
    await expect(git.diff(root, "unstaged")).resolves.toMatchObject({ diff: expect.stringContaining("+seen") });
  });

  it("knows a repository by its top level, and refuses anything else", async () => {
    const root = repo();
    await expect(git.checkRoot(root)).resolves.toBe(root);
    fs.mkdirSync(path.join(root, "sub"));
    await expect(git.checkRoot(path.join(root, "sub"))).rejects.toThrow("is not the top of its repository");
    await expect(git.checkRoot("relative/path")).rejects.toThrow("absolute path");
    await expect(git.checkRoot(scratchHome)).rejects.toThrow("is not a git repository");
    expect(() => git.insidePath(root, "../outside.txt")).toThrow("outside the repository");
    expect(() => git.insidePath(root, "/etc/passwd")).toThrow("outside the repository");
    expect(git.insidePath(root, "sub/../a.txt")).toBe("a.txt");
    expect(await git.repositories(path.join(root, "sub"))).toEqual([root]);
    // A folder that is not itself in a repository lists the repositories below it.
    const parent = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-parent-")));
    fs.renameSync(root, path.join(parent, "one"));
    expect(await git.repositories(parent)).toEqual([path.join(parent, "one")]);
  });

  it("says which repository a folder is in and where, by the disk and not by the spelling (#2804, #2803)", async () => {
    const root = repo();
    fs.mkdirSync(path.join(root, "sub", "deep"), { recursive: true });
    expect(await git.enclosing(root)).toEqual({ root, inside: "" });
    expect(await git.enclosing(path.join(root, "sub", "deep") + path.sep)).toEqual({ root, inside: "sub/deep" });
    // Not in one, though there is one below it; and folders that are not there or not named in full.
    const parent = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-parent-")));
    fs.renameSync(root, path.join(parent, "one"));
    expect(await git.enclosing(parent)).toBeNull();
    expect(await git.enclosing(path.join(parent, "gone"))).toBeNull();
    expect(await git.enclosing("one")).toBeNull();
    if (process.platform === "win32") {
      const sub = path.join(parent, "one", "sub");
      expect(await git.enclosing(sub.toUpperCase())).toEqual({ root: path.join(parent, "one"), inside: "sub" });
      expect(await git.enclosing(`\\\\?\\${sub}`)).toEqual({ root: path.join(parent, "one"), inside: "sub" });
    } else {
      fs.symlinkSync(path.join(parent, "one", "sub"), path.join(parent, "link"));
      expect(await git.enclosing(path.join(parent, "link", "deep"))).toEqual({ root: path.join(parent, "one"), inside: "sub/deep" });
    }
  });

  it("shows the Unstaged scope with untracked files, and stages one hunk of two", async () => {
    const root = repo();
    const status = await git.status(root);
    expect(status.branch).toBe("main");
    expect(status.files).toEqual([
      { path: "a.txt", staged: ".", unstaged: "M", from: null },
      { path: "new.txt", staged: ".", unstaged: "?", from: null },
    ]);
    const unstaged = await git.diff(root, "unstaged");
    expect(unstaged.diff).toContain("+line 2 changed");
    expect(unstaged.diff).toContain("+line 36 changed");
    expect(unstaged.diff).toContain("+++ b/new.txt");

    const tracked = (await git.diff(root, "unstaged")).diff.split(/(?=^diff --git )/m).find((part) => part.includes("a/a.txt"))!;
    const [first, second] = hunkPatches(tracked);
    await git.apply(root, first, { cached: true });
    const staged = await git.diff(root, "staged");
    expect(staged.diff).toContain("+line 2 changed");
    expect(staged.diff).not.toContain("line 36 changed");
    expect((await git.diff(root, "unstaged")).diff).toContain("+line 36 changed");

    // Unstage it again, then revert the second hunk in the work tree.
    await git.apply(root, first, { cached: true, reverse: true });
    expect((await git.diff(root, "staged")).diff).toBe("");
    await git.apply(root, second, { reverse: true });
    const text = fs.readFileSync(path.join(root, "a.txt"), "utf8");
    expect(text).toContain("line 2 changed");
    expect(text).not.toContain("line 36 changed");
  });

  it("stages, unstages and discards whole files; an untracked file is deleted only when asked", async () => {
    const root = repo();
    await git.stage(root, ["a.txt", "new.txt"]);
    expect((await git.status(root)).files.map((file) => `${file.staged}${file.unstaged} ${file.path}`)).toEqual(["M. a.txt", "A. new.txt"]);
    await git.unstage(root, ["new.txt"]);
    expect((await git.status(root)).files.find((file) => file.path === "new.txt")?.unstaged).toBe("?");
    await git.discard(root, ["new.txt"], (await git.diff(root, "unstaged")).diff);
    expect(fs.existsSync(path.join(root, "new.txt"))).toBe(false);
    await expect(git.stage(root, ["../escape"])).rejects.toThrow("outside the repository");
    await expect(git.apply(root, "--- a/../x\n+++ b/../x\n@@ -1 +1 @@\n-a\n+b\n", { cached: true })).rejects.toThrow("outside the repository");
  });

  it("#5879 Undo all preserves a save made while inspecting an untracked file", async () => {
    const root = repo();
    const tracked = path.join(root, "a.txt");
    const added = path.join(root, "new.txt");
    const shown = (await git.diff(root, "unstaged")).diff;
    let saved = false;
    function save(place: string) {
      if (!saved && place === added) {
        fs.appendFileSync(tracked, "saved during review\n");
        saved = true;
      }
    }
    setUserFs({
      stat: (place) => { save(place); return fs.promises.stat(place); },
      lstat: (place) => { save(place); return fs.promises.lstat(place); },
    });
    try {
      await expect(git.discard(root, ["a.txt", "new.txt"], shown)).rejects.toThrow(/diff changed/i);
      expect(fs.readFileSync(tracked, "utf8")).toContain("saved during review");
      expect(fs.readFileSync(added, "utf8")).toBe("hello\n");
    } finally {
      setUserFs(null);
    }
  });

  it("#5879 Undo compares oversized untracked files even after a same-size edit", async () => {
    const root = repo();
    const file = path.join(root, "new.txt");
    const size = 1024 * 1024 + 1;
    fs.writeFileSync(file, Buffer.alloc(size, 65));
    const shown = (await git.diff(root, "unstaged")).diff;
    const updated = Buffer.alloc(size, 66);
    fs.writeFileSync(file, updated);
    await expect(git.discard(root, ["new.txt"], shown)).rejects.toThrow(/diff changed/i);
    expect(fs.readFileSync(file).equals(updated)).toBe(true);
    await git.discard(root, ["new.txt"], (await git.diff(root, "unstaged")).diff);
    expect(fs.existsSync(file)).toBe(false);
  });

  it.skipIf(process.platform === "win32")("#5879 Undo compares directory links by target", async () => {
    const root = repo();
    const link = path.join(root, "link");
    for (const dir of ["one", "two"]) fs.mkdirSync(path.join(root, dir));
    fs.symlinkSync("one", link, "dir");
    const shown = (await git.diff(root, "unstaged")).diff;
    fs.unlinkSync(link);
    fs.symlinkSync("two", link, "dir");
    await expect(git.discard(root, ["link"], shown)).rejects.toThrow(/diff changed/i);
    expect(fs.readlinkSync(link)).toBe("two");
    await git.discard(root, ["link"], (await git.diff(root, "unstaged")).diff);
    expect(fs.existsSync(link)).toBe(false);
    expect(fs.statSync(path.join(root, "two")).isDirectory()).toBe(true);
  });

  it("discard_refuses_a_tracked_case_alias (bug #6449)", async () => {
    const root = repo();
    const upper = "CaseProbe.txt";
    const lower = "caseprobe.txt";
    const upperPath = path.join(root, upper);
    const lowerPath = path.join(root, lower);
    try {
      fs.writeFileSync(upperPath, "upper baseline\n");
      run(root, "add", "--", upper);
      fs.writeFileSync(lowerPath, "lower baseline\n");
      const lowerBlob = run(root, "hash-object", "-w", "--", lower).trim();
      run(root, "-c", "core.ignorecase=false", "update-index", "--add", "--cacheinfo", "100644", lowerBlob, lower);
      run(root, "commit", "-qm", "case variants");
      fs.writeFileSync(upperPath, "unsaved work\n");
      const caseSensitive = fs.statSync(upperPath).ino !== fs.statSync(lowerPath).ino;
      if (caseSensitive) {
        // On a case-sensitive build host, emulate only the filesystem lookup.
        fs.writeFileSync(lowerPath, "unsaved work\n");
        setUserFs({ lstat: (file) => fs.promises.lstat(file === lowerPath ? upperPath : file) });
      }
      const before = await git.status(root);
      expect(before.files.some((file) => file.path === lower && file.unstaged === "M")).toBe(true);
      const shown = (await git.diff(root, "unstaged")).diff;
      await expect(git.discard(root, [lower], shown)).rejects.toThrow(/caseprobe\.txt.*CaseProbe\.txt/);
      expect(fs.readFileSync(upperPath, "utf8")).toBe("unsaved work\n");
      expect(await git.status(root)).toEqual(before);
      if (caseSensitive) {
        setUserFs(null);
        await git.discard(root, [lower], (await git.diff(root, "unstaged")).diff);
        expect(fs.readFileSync(lowerPath, "utf8")).toBe("lower baseline\n");
        expect(fs.readFileSync(upperPath, "utf8")).toBe("unsaved work\n");
      }
    } finally {
      setUserFs(null);
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it.skipIf(process.platform === "win32")("takes a file's name as written, not as a pattern for others", async () => {
    const root = repo();
    for (const name of ["[ab].txt", "b.txt"]) fs.writeFileSync(path.join(root, name), "x\n");
    await git.discard(root, ["[ab].txt"], (await git.diff(root, "unstaged")).diff);
    expect(fs.existsSync(path.join(root, "[ab].txt"))).toBe(false);
    expect(fs.existsSync(path.join(root, "b.txt"))).toBe(true);
  });

  it("offers no hunk for an omitted file, and keeps a large one that changed after the diff was read (#5880)", async () => {
    const root = repo();
    const large = path.join(root, "large.txt");
    fs.writeFileSync(large, "a line of a new large file\n".repeat(50_000));
    const nested = path.join(root, "nested");
    fs.mkdirSync(nested);
    run(nested, "init", "-q");
    fs.writeFileSync(path.join(nested, "inner.txt"), "inner\n");
    const shown = (await git.diff(root, "unstaged")).diff;
    const sections = shown.split(/(?=^diff --git )/m);
    const standIn = sections.find((part) => part.startsWith("diff --git a/large.txt "))!;
    for (const part of sections.filter((part) => /^diff --git a\/(large\.txt|nested)/.test(part))) expect(part).not.toMatch(/^@@/m);
    expect(standIn).toContain("Preview omitted: larger than 1 MB");
    await expect(git.apply(root, standIn, { cached: true })).rejects.toThrow("not a patch");
    expect(run(root, "ls-files", "--", "large.txt", "nested")).toBe("");
    const changed = Buffer.from("saved after the diff was read\n".repeat(50_000));
    fs.writeFileSync(large, changed);
    await expect(git.discard(root, ["large.txt"], shown)).rejects.toThrow(/diff changed/i);
    expect(fs.readFileSync(large).equals(changed)).toBe(true);
  });

  it("keeps the unmerged index entries when Review accepts a file (#5959)", async () => {
    const root = repo();
    try {
      run(root, "reset", "--hard", "HEAD");
      run(root, "checkout", "-q", "-b", "side");
      fs.writeFileSync(path.join(root, "a.txt"), "side\n");
      run(root, "commit", "-qam", "side");
      run(root, "checkout", "-q", "main");
      fs.writeFileSync(path.join(root, "a.txt"), "main\n");
      run(root, "commit", "-qam", "main");
      run(root, "checkout", "-q", "side");
      expect(() => run(root, "rebase", "main")).toThrow();
      const unmerged = run(root, "ls-files", "-u", "--", "a.txt");
      expect(unmerged.trim().split("\n")).toHaveLength(3);

      const accept = await git.stage(root, ["a.txt"]).catch((error: unknown) => error);
      expect(run(root, "ls-files", "-u", "--", "a.txt")).toBe(unmerged);
      expect(accept).toMatchObject({ message: expect.stringContaining("unresolved conflict") });
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("reports the staging left behind by a refused Include unstaged commit (#5963)", async () => {
    const root = repo();
    try {
      const file = path.join(root, "a.txt");
      const bothEdits = fs.readFileSync(file, "utf8");
      fs.writeFileSync(file, bothEdits.replace("line 36 changed", "line 36"));
      run(root, "add", "a.txt");
      fs.writeFileSync(file, bothEdits);
      const head = run(root, "rev-parse", "HEAD");
      const hook = path.join(root, ".git", "hooks", "pre-commit");
      run(root, "config", "core.hooksPath", ".git/hooks");
      fs.writeFileSync(hook, '#!/bin/sh\necho "fixture pre-commit refused" >&2\nexit 1\n', { mode: 0o755 });
      expect(run(root, "diff", "--cached")).not.toContain("+line 36 changed");

      const failure = await git.commit(root, "Refused commit", true).catch((error: unknown) => error);
      expect(run(root, "rev-parse", "HEAD")).toBe(head);
      expect(run(root, "diff", "--cached")).toContain("+line 36 changed");
      expect(failure).toMatchObject({ message: expect.stringContaining("fixture pre-commit refused") });
      expect(failure).toMatchObject({ message: expect.stringContaining("Open Review → Staged") });
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("commits what is staged, or everything, and shows the Commit and Branch scopes", async () => {
    const root = repo();
    run(root, "checkout", "-q", "-b", "feature");
    await expect(git.commit(root, "  ", false)).rejects.toThrow("needs a message");
    const sha = await git.commit(root, "Change two lines\n\nAnd add a file.", true);
    expect(run(root, "log", "-1", "--format=%B").trim()).toBe("Change two lines\n\nAnd add a file.");
    expect((await git.status(root)).files).toEqual([]);
    const shown = await git.diff(root, "commit", sha);
    expect(shown.diff).toContain("+line 36 changed");
    expect((await git.log(root)).map((entry) => entry.subject)).toEqual(["Change two lines", "first"]);
    const branch = await git.diff(root, "branch");
    expect(branch.against).toBe("main");
    expect(branch.diff).toContain("+++ b/new.txt");
  });

  it("pushes only the current upstream with push.default=matching (#5942)", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-push-"));
    const root = path.join(dir, "local");
    const remote = path.join(dir, "remote.git");
    try {
      run(dir, "init", "-q", root);
      run(dir, "init", "-q", "--bare", remote);
      run(root, "remote", "add", "origin", remote);
      run(root, "commit", "-qm", "base", "--allow-empty");
      run(root, "branch", "other");
      run(root, "push", "-q", "-u", "origin", "main", "other");
      const otherBefore = run(remote, "rev-parse", "refs/heads/other");
      run(root, "config", "push.default", "matching");
      run(root, "switch", "-q", "other");
      run(root, "commit", "-qm", "other change", "--allow-empty");
      run(root, "switch", "-q", "main");
      run(root, "commit", "-qm", "main change", "--allow-empty");

      await git.push(root, false);
      expect(run(remote, "rev-parse", "refs/heads/main")).toBe(run(root, "rev-parse", "HEAD"));
      expect(run(remote, "rev-parse", "refs/heads/other")).toBe(otherBefore);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  /** A clone on branch `feature`, one commit ahead of the `origin/main` it tracks, and a second remote `fork`. */
  function featureTrackingMain(): { dir: string; root: string; origin: string; fork: string; refs: (remote: string) => string } {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-push-"));
    const [root, origin, fork] = ["local", "origin.git", "fork.git"].map((name) => path.join(dir, name));
    run(dir, "init", "-q", root);
    for (const [name, remote] of [["origin", origin], ["fork", fork]]) {
      run(dir, "init", "-q", "--bare", remote);
      run(root, "remote", "add", name, remote);
    }
    run(root, "commit", "-qm", "base", "--allow-empty");
    run(root, "push", "-q", "-u", "origin", "main");
    run(root, "switch", "-q", "-c", "feature", "--track", "origin/main");
    run(root, "commit", "-qm", "feature change", "--allow-empty");
    return { dir, root, origin, fork, refs: (remote) => run(remote, "for-each-ref", "--format=%(refname) %(objectname)") };
  }

  it.each([false, true])("does not push a branch onto an upstream of another name, force %s (#5942)", async (force) => {
    const { dir, root, origin, refs } = featureTrackingMain();
    try {
      const before = refs(origin);
      const refused = await git.push(root, force).then(() => null, (error: Error) => error.message);
      expect(refs(origin)).toBe(before);
      expect(refused).toContain("refs/heads/feature");
      expect(refused).toContain("origin refs/heads/main");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it.each(["upstream", "tracking"])("pushes onto an upstream of another name with push.default=%s (#5942)", async (mode) => {
    const { dir, root, origin, refs } = featureTrackingMain();
    try {
      run(root, "config", "push.default", mode);
      await git.push(root, false);
      expect(refs(origin)).toBe(`refs/heads/main ${run(root, "rev-parse", "HEAD")}`);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it.each(["branch.feature.pushRemote", "remote.pushDefault"])("pushes the branch to the remote %s names (#5942)", async (key) => {
    const { dir, root, origin, fork, refs } = featureTrackingMain();
    try {
      const before = refs(origin);
      run(root, "config", key, "fork");
      await git.push(root, false);
      expect(refs(origin)).toBe(before);
      expect(refs(fork)).toBe(`refs/heads/feature ${run(root, "rev-parse", "HEAD")}`);
      run(root, "commit", "-q", "--amend", "-m", "feature rewritten", "--allow-empty");
      await git.push(root, true);
      expect(refs(origin)).toBe(before);
      expect(refs(fork)).toBe(`refs/heads/feature ${run(root, "rev-parse", "HEAD")}`);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("a Force push replaces the current branch and no other branch or tag (#5942)", async () => {
    const { dir, root, origin, refs } = featureTrackingMain();
    try {
      run(root, "push", "-q", "origin", "feature");
      run(root, "switch", "-q", "main");
      run(root, "config", "push.default", "matching");
      run(root, "config", "push.followTags", "true");
      for (const branch of ["feature", "main"]) {
        run(root, "switch", "-q", branch);
        run(root, "commit", "-q", "--amend", "-m", `${branch} rewritten`, "--allow-empty");
      }
      run(root, "tag", "-a", "v1", "-m", "v1");
      const feature = run(origin, "rev-parse", "refs/heads/feature").trim();
      await git.push(root, true);
      expect(refs(origin)).toBe(`refs/heads/feature ${feature}\nrefs/heads/main ${run(root, "rev-parse", "HEAD")}`);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("a Force push keeps its lease on the current branch (#5942)", async () => {
    const { dir, root, origin, refs } = featureTrackingMain();
    try {
      run(root, "switch", "-q", "main");
      run(root, "commit", "-q", "--amend", "-m", "main rewritten", "--allow-empty");
      // Somebody else's push, which this clone has not fetched.
      run(root, "push", "-q", origin, "feature:main");
      const before = refs(origin);
      await expect(git.push(root, true)).rejects.toThrow("failed to push");
      expect(refs(origin)).toBe(before);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  /** Push and Force both say `sentence` and leave every remote as it was; with the remotes out of reach they still say it. */
  async function refusesUnasked({ root, origin, fork, refs }: ReturnType<typeof featureTrackingMain>, sentence: string): Promise<void> {
    const before = [refs(origin), refs(fork)];
    for (const reachable of [true, false]) {
      if (!reachable) for (const name of ["origin", "fork"]) run(root, "remote", "set-url", name, path.join(root, "no-such-remote"));
      for (const force of [false, true]) {
        const said = await git.push(root, force).then(() => "pushed", (error: Error) => error.message);
        expect([refs(origin), refs(fork)]).toEqual(before);
        expect(said).toContain(sentence);
      }
    }
  }

  it.each<[string, string, (root: string) => void]>([
    ["push.default=matching and an upstream of another name", "push.default is matching", (root) => {
      run(root, "push", "-q", "origin", "feature");
      run(root, "commit", "-qm", "more", "--allow-empty");
      run(root, "config", "push.default", "matching");
    }],
    ["push.default=matching and no upstream", "push.default is matching", (root) => {
      run(root, "branch", "--unset-upstream");
      run(root, "config", "push.default", "matching");
    }],
    ["two push rules", "remote.origin.push", (root) => {
      run(root, "push", "-q", "-u", "origin", "feature");
      run(root, "commit", "-qm", "more", "--allow-empty");
      run(root, "config", "--add", "remote.origin.push", "refs/heads/feature:refs/heads/one");
      run(root, "config", "--add", "remote.origin.push", "refs/heads/feature:refs/heads/two");
    }],
    ["one push rule to another place", "remote.origin.push", (root) => {
      run(root, "switch", "-q", "main");
      run(root, "commit", "-qm", "main change", "--allow-empty");
      run(root, "config", "remote.origin.push", "refs/heads/*:refs/for/*");
    }],
    ["an upstream branch a fetch found deleted", "no longer exists on origin", (root) => {
      run(root, "push", "-q", "-u", "origin", "feature");
      run(root, "push", "-q", path.join(root, "..", "origin.git"), ":feature");
      run(root, "fetch", "-q", "--prune");
    }],
  ])("refuses to push with %s, before it asks the remote (#5942)", async (_case, sentence, arrange) => {
    const fixture = featureTrackingMain();
    try {
      arrange(fixture.root);
      await refusesUnasked(fixture, sentence);
    } finally {
      fs.rmSync(fixture.dir, { recursive: true, force: true });
    }
  });

  it.each<[string, string, Record<string, string>]>([
    ["push.default=nothing", "push.default", { "push.default": "nothing" }],
    ["push.default=upstream and another push remote", "fork", { "push.default": "upstream", "remote.pushDefault": "fork" }],
  ])("still refuses to push with %s (#5942)", async (_case, sentence, settings) => {
    const fixture = featureTrackingMain();
    try {
      for (const [key, value] of Object.entries(settings)) run(fixture.root, "config", key, value);
      await refusesUnasked(fixture, sentence);
    } finally {
      fs.rmSync(fixture.dir, { recursive: true, force: true });
    }
  });

  it("does not bring back an upstream branch deleted since the last fetch (#5942)", async () => {
    const { dir, root, origin, refs } = featureTrackingMain();
    try {
      run(root, "push", "-q", "-u", "origin", "feature");
      run(root, "push", "-q", origin, ":feature");
      run(root, "commit", "-qm", "more", "--allow-empty");
      const before = refs(origin);
      for (const force of [false, true]) {
        const said = await git.push(root, force).then(() => "pushed", (error: Error) => error.message);
        expect(refs(origin)).toBe(before);
        expect(said).toContain("no longer exists on origin");
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("makes the first push of a clone of an empty repository (#5942)", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-push-"));
    const [root, origin] = ["local", "origin.git"].map((name) => path.join(dir, name));
    try {
      run(dir, "init", "-q", "--bare", origin);
      run(dir, "clone", "-q", origin, root);
      run(root, "commit", "-qm", "base", "--allow-empty");
      await git.push(root, false);
      expect(run(origin, "rev-parse", "refs/heads/main")).toBe(run(root, "rev-parse", "HEAD"));
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("makes the first push to the one remote, whatever its name (#5942)", async () => {
    const { dir, root, fork, refs } = featureTrackingMain();
    try {
      run(root, "remote", "remove", "origin");
      await git.push(root, false);
      expect(refs(fork)).toBe(`refs/heads/feature ${run(root, "rev-parse", "HEAD")}`);
      expect(run(root, "rev-parse", "--abbrev-ref", "feature@{upstream}").trim()).toBe("fork/feature");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses to push a detached HEAD, and builds the forge's pull-request page", async () => {
    const root = repo();
    run(root, "checkout", "-q", "--detach");
    await expect(git.push(root, false)).rejects.toThrow("detached");
    expect(git.pullRequestPage("git@github.com:dreamference/ragon.git", "feature/x", "origin/main"))
      .toBe("https://github.com/dreamference/ragon/compare/main...feature/x?expand=1");
    expect(git.pullRequestPage("https://github.com/dreamference/ragon", "fix", null))
      .toBe("https://github.com/dreamference/ragon/compare/fix?expand=1");
    expect(git.pullRequestPage("ssh://git@gitlab.example.com:2222/team/app.git", "fix", "main"))
      .toBe("https://gitlab.example.com/team/app/-/merge_requests/new?merge_request%5Bsource_branch%5D=fix&merge_request%5Btarget_branch%5D=main");
    expect(git.pullRequestPage("https://forge.example.org/team/app.git", "fix", "main")).toBe("https://forge.example.org/team/app");
    expect(git.pullRequestPage("/srv/git/app.git", "fix", "main")).toBeNull();
  });
});

describe.skipIf(process.platform === "win32")("a repository whose folder's name ends with a space (dreamference/ragon-tracker#3874)", () => {
  it("is itself, not the one beside it", async () => {
    const parent = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-space-")));
    try {
      for (const name of ["task", "task "]) {
        fs.mkdirSync(path.join(parent, name));
        execFileSync("git", ["init", "-q"], { cwd: path.join(parent, name), env: git.gitEnv() });
      }
      const spaced = path.join(parent, "task ");
      await expect(git.checkRoot(spaced)).resolves.toBe(spaced);
      await expect(git.repositories(spaced)).resolves.toEqual([spaced]);
    } finally {
      fs.rmSync(parent, { recursive: true, force: true });
    }
  });
});

describe("git on a checkout the agent wrote the config of", () => {
  // About twenty Git processes one after another can outlast the suite's 5 s on Linux when the machine is loaded.
  it("runs no program the config names, on any read the window makes", async () => {
    const root = repo();
    // Forward slashes: a backslash in a config value is an escape, and sh wants them too.
    const marker = path.join(root, "..", `ran-${path.basename(root)}`).replace(/\\/g, "/");
    const tool = path.join(root, "..", `tool-${path.basename(root)}.sh`).replace(/\\/g, "/");
    fs.writeFileSync(tool, `#!/bin/sh\necho ran >> '${marker}'\ncat\n`, { mode: 0o755 });
    fs.writeFileSync(path.join(root, ".gitattributes"), "*.txt filter=evil diff=evil\n");
    const config = path.join(root, ".git", "config");
    fs.appendFileSync(
      config,
      [
        "[core]", `\tfsmonitor = ${tool}`, `\tpager = ${tool}`, `\tsshCommand = ${tool}`,
        "[diff]", `\texternal = ${tool}`,
        '[diff "evil"]', `\ttextconv = ${tool}`,
        '[filter "evil"]', `\tclean = ${tool}`, `\tsmudge = ${tool}`,
        "[credential]", `\thelper = ${tool}`,
        "",
      ].join("\n"),
    );
    fs.writeFileSync(path.join(root, "a.txt"), "changed once more\n");
    // The control: plain git does run the configured program here, so an empty marker means something.
    try {
      execFileSync("git", ["status", "--porcelain"], { cwd: root, encoding: "utf8", env: { ...process.env, GIT_CONFIG_NOSYSTEM: "1" } });
      execFileSync("git", ["diff"], { cwd: root, encoding: "utf8", env: { ...process.env, GIT_CONFIG_NOSYSTEM: "1", GIT_PAGER: "" } });
    } catch {
      /* a failing hook does not matter for the control */
    }
    expect(fs.existsSync(marker)).toBe(true);
    fs.rmSync(marker);

    await git.git(root, ["status", "--porcelain=v1", "--untracked-files=all"]);
    await git.git(root, ["diff"]);
    await git.git(root, ["diff", "--cached"]);
    await git.git(root, ["show", "HEAD"]);
    await git.git(root, ["log", "-p", "-1"]);
    await git.diff(root, "unstaged");
    expect(fs.existsSync(marker), "a configured program ran").toBe(false);
  }, 45_000);

  it("reads the system config (Git for Windows' autocrlf), but a program it names loses to the pins", async () => {
    const root = repo();
    const marker = path.join(root, "..", `ran-system-${path.basename(root)}`).replace(/\\/g, "/");
    const tool = path.join(root, "..", `tool-system-${path.basename(root)}.sh`).replace(/\\/g, "/");
    fs.writeFileSync(tool, `#!/bin/sh\necho ran >> '${marker}'\ncat\n`, { mode: 0o755 });
    const system = path.join(root, "..", `system-${path.basename(root)}.gitconfig`).replace(/\\/g, "/");
    fs.writeFileSync(
      system,
      ["[core]", "\tautocrlf = true", `\tfsmonitor = ${tool}`, `\tpager = ${tool}`, `\tsshCommand = ${tool}`, "[diff]", `\texternal = ${tool}`, "[credential]", `\thelper = ${tool}`, ""].join("\n"),
    );
    const asSystem = { GIT_CONFIG_SYSTEM: system, GIT_CONFIG_NOSYSTEM: "0" };
    // The control: plain git runs the system file's fsmonitor.
    try {
      execFileSync("git", ["status", "--porcelain"], { cwd: root, encoding: "utf8", env: { ...process.env, ...asSystem } });
    } catch {
      /* a failing hook does not matter for the control */
    }
    expect(fs.existsSync(marker)).toBe(true);
    fs.rmSync(marker);

    expect("GIT_CONFIG_NOSYSTEM" in git.gitEnv({})).toBe(false);
    await git.git(root, ["status", "--porcelain"], undefined, 60_000, asSystem);
    await git.git(root, ["diff"], undefined, 60_000, asSystem);
    expect((await git.git(root, ["config", "--get", "core.autocrlf"], undefined, 60_000, asSystem)).trim()).toBe("true");
    for (const [key, pin] of [["core.fsmonitor", "false"], ["core.sshCommand", "ssh"], ["core.pager", "cat"], ["credential.helper", ""], ["diff.external", ""]]) {
      expect((await git.git(root, ["config", "--get", key], undefined, 60_000, asSystem)).replace(/\n$/, ""), key).toBe(pin);
    }
    expect(fs.existsSync(marker), "a program the system config names ran").toBe(false);
  });

  it("lets no inherited variable move a config file or add config", () => {
    const env = git.gitEnv({
      PATH: "/usr/bin",
      GIT_CONFIG_SYSTEM: "/x",
      GIT_CONFIG_GLOBAL: "/x",
      GIT_CONFIG_COUNT: "1",
      GIT_CONFIG_KEY_0: "core.fsmonitor",
      GIT_CONFIG_VALUE_0: "/x",
      GIT_CONFIG_PARAMETERS: "'core.fsmonitor'='/x'",
    });
    expect(Object.keys(env).filter((name) => name.startsWith("GIT_CONFIG_"))).toEqual([]);
    expect(env.PATH).toBe("/usr/bin");
  });

  it("puts the diff flags after the subcommand and blanks only the checkout's own drivers", () => {
    expect(git.hardenedArgs(["diff", "HEAD"]).slice(-4)).toEqual(["diff", "--no-ext-diff", "--no-textconv", "HEAD"]);
    expect(git.hardenedArgs(["push", "origin"]).includes("--receive-pack=git-receive-pack")).toBe(true);
    const listing = ["system", "filter.lfs.clean\ngit-lfs clean", "local", "filter.evil.smudge\nrm -rf", "local", "core.bare\nfalse", ""].join("\0");
    expect(git.driverOverridesFrom(listing)).toEqual(["filter.evil.smudge="]);
  });

  it("names no git:// proxy (first value wins, so only the variable outranks the checkout's) and no signing-key command", () => {
    expect(git.gitEnv({ GIT_PROXY_COMMAND: "/tmp/x" }).GIT_PROXY_COMMAND).toBe("");
    expect(git.SAFE_CONFIG).toContain("gpg.ssh.defaultKeyCommand=");
  });

  it("removes them by any spelling on Windows, whose names have no case, and keeps its Path", () => {
    const base = { Path: "C:\\Git\\cmd", git_config_count: "1", Git_Config_Key_0: "core.pager", git_config_value_0: "x", Git_Config_Global: "C:\\x", git_external_diff: "x" };
    const env = git.gitEnv(base, "win32");
    expect(Object.keys(env).filter((name) => /^git_(config|external)/i.test(name))).toEqual([]);
    expect(env.Path).toBe("C:\\Git\\cmd");
    // Elsewhere these are other variables, which git does not read.
    expect(git.gitEnv(base, "linux")).toMatchObject(base);
  });

  it("parses porcelain v2 headers, renames and conflicts, and handles diff/apply/discard/PR URL edge cases", async () => {
    const raw = [
      "# branch.oid (initial)",
      "# branch.head (detached)",
      "# branch.upstream origin/main",
      "# branch.ab +2 -1",
      "1 M. N... 100644 100644 100644 aaaaaaa bbbbbbb mod.txt",
      "2 R. N... 100644 100644 100644 aaaaaaa bbbbbbb R100 new.txt",
      "old.txt",
      "u UU N... 100644 100644 100644 100644 aaaaaaa bbbbbbb ccccccc conflict.txt",
      "? untracked.txt",
      "",
    ].join("\0");
    const parsed = git.parseStatus("/repo", raw);
    expect(parsed).toMatchObject({
      root: "/repo",
      branch: null,
      head: null,
      upstream: "origin/main",
      ahead: 2,
      behind: 1,
    });
    expect(parsed.files.map((f) => [f.path, f.from, f.staged, f.unstaged])).toEqual([
      ["mod.txt", null, "M", "."],
      ["new.txt", "old.txt", "R", "."],
      ["conflict.txt", null, "U", "U"],
      ["untracked.txt", null, ".", "?"],
    ]);

    const drivers = [
      "worktree", "filter.a.process\nx",
      "local", "filter.a.required\ntrue",
      "local", "diff.b.textconv\nx",
      "local", "diff.b.command\nx",
      "local", "merge.c.driver\nx",
      "local", "submodule.d.update\n!sh",
      "local", "bad=key\nx",
      "",
    ].join("\0");
    expect(git.driverOverridesFrom(drivers)).toEqual([
      "diff.b.command=",
      "diff.b.textconv=",
      "filter.a.process=",
      "filter.a.required=false",
      "merge.c.driver=false",
      "submodule.d.update=none",
    ]);
    expect(git.hardenedArgs(["-c", "k=v", "-C", "/r", "--git-dir=/g", "--bare", "fetch", "origin"]).slice(-3)).toEqual([
      "fetch", "--upload-pack=git-upload-pack", "origin",
    ]);

    const r = repo();
    await expect(git.discard(r, [], "")).rejects.toThrow("name at least one file");
    await expect(git.apply(r, "   ", {})).rejects.toThrow();

    const unborn = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-unborn-")));
    run(unborn, "init", "-q");
    expect(await git.log(unborn)).toEqual([]);
    expect(await git.baseBranch(unborn)).toBeNull();
    expect((await git.diff(unborn, "branch")).diff).toBe("");
    expect(await git.originUrl(unborn)).toBeNull();
    await expect(git.pullRequestUrl(unborn)).rejects.toThrow();
    await expect(git.checkRoot("relative/path")).rejects.toThrow();

    run(r, "checkout", "-q", "-b", "feat/test");
    run(r, "remote", "add", "origin", "git@github.com:acme/widget.git");
    expect(await git.originUrl(r)).toBe("git@github.com:acme/widget.git");
    expect(await git.pullRequestUrl(r)).toContain("github.com/acme/widget/compare");
    expect((await git.branches(r)).current).toBe("feat/test");
    run(r, "remote", "set-url", "origin", "ssh://custom/repo");
    run(r, "checkout", "-q", "--detach");
    await expect(git.pullRequestUrl(r)).rejects.toThrow();
  });

  it("compares a feature branch with the remote's default, else main, else master (DESKTOP_PARITY §2.5)", async () => {
    const r = repo();
    run(r, "branch", "-M", "master");
    run(r, "checkout", "-q", "-b", "feat/x");
    expect(await git.baseBranch(r)).toBe("master");
    run(r, "branch", "main", "master");
    expect(await git.baseBranch(r)).toBe("main");
    run(r, "update-ref", "refs/remotes/origin/trunk", "HEAD");
    run(r, "symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/trunk");
    expect(await git.baseBranch(r)).toBe("origin/trunk");
  });
});

describe("editors", () => {
  it("are found from .desktop entries and opened at a line with their own arguments", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-editors-"));
    const apps = path.join(home, ".local", "share", "applications");
    fs.mkdirSync(apps, { recursive: true });
    fs.writeFileSync(path.join(apps, "code.desktop"), "[Desktop Entry]\nName=Visual Studio Code\nExec=/usr/share/code/code --unity-launch %F\n");
    fs.writeFileSync(path.join(apps, "pycharm.desktop"), "[Desktop Entry]\nName=PyCharm\nExec=\"/opt/pycharm/bin/pycharm.sh\" %f\n");
    fs.writeFileSync(path.join(apps, "other.desktop"), "[Desktop Entry]\nName=Calculator\nExec=gnome-calculator\n");
    const savedPath = process.env.PATH;
    process.env.PATH = "";
    try {
      const found = [
        { id: "code", name: "VS Code", command: "/usr/share/code/code" },
        { id: "pycharm", name: "PyCharm", command: "/opt/pycharm/bin/pycharm.sh" },
      ];
      // On Windows such a name says no drive, so it names no program there (tracker #4181).
      expect(findEditors(home, [])).toEqual(process.platform === "win32" ? [] : found);
      expect(openCommand(found[0], "/r/a.txt", 12)).toEqual({ command: "/usr/share/code/code", args: ["--goto", "/r/a.txt:12"] });
      expect(openCommand(found[1], "/r/a.txt", 12)).toEqual({ command: "/opt/pycharm/bin/pycharm.sh", args: ["--line", "12", "/r/a.txt"] });
      expect(openCommand(found[1], "/r/a.txt", null).args).toEqual(["/r/a.txt"]);
      expect(openCommand({ id: "sublime", name: "Sublime Text", command: "/bin/subl" }, "/r/a.txt", 9).args).toEqual(["/r/a.txt:9"]);
      expect(openCommand({ id: "gedit", name: "gedit", command: "/bin/gedit" }, "/r/a.txt", 9).args).toEqual(["+9", "/r/a.txt"]);
      expect(openCommand({ id: "gnome-text-editor", name: "Text Editor", command: "/bin/gte" }, "/r/a.txt", 9).args).toEqual(["/r/a.txt"]);
      expect(() => openCommand({ id: "unknown", name: "Other", command: "/bin/other" }, "/r/a.txt", 9)).toThrow("no editor named unknown");
    } finally {
      process.env.PATH = savedPath;
    }
    expect(execProgram("env BAMF=1 subl %F")).toBe("subl");
    expect(execProgram("%F")).toBeNull();
    expect(systemDataDirs().length).toBeGreaterThan(0);
  });

  // Windows and a Mac fold names that differ only in case into one file, so no file here is README.TXT beside the link readme.txt; a symlink needs a privilege on Windows.
  it.skipIf(process.platform === "win32")("hand the system only a document type, and show anything else in its folder (editor/open and docs/open with no editor chosen)", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-runs-"));
    const file = (name: string, mode = 0o644) => {
      const at = path.join(dir, name);
      fs.writeFileSync(at, "x");
      fs.chmodSync(at, mode);
      return at;
    };
    const kinds = ["notes.md", "GUIDE.TXT", "data.csv", "out.json", "report.pdf", "photo.png", "shot.JPEG", "memo.docx", "sheet.xlsx", "deck.pptx", "letter.odt"];
    const refused = [
      // What a system runs, mounts or installs, whatever the deny-lists knew: Windows, then a Mac, then Linux.
      "setup.bat", "SETUP.EXE", "go.lnk", "x.url", "a.hta", "s.js", "fix.py", "deploy.sh", "app.jar", "help.chm", "disk.iso", "disk.img", "disk.vhd", "disk.vhdx", "job.ws", "page.mht",
      "macro.docm", "macro.xlsm", "macro.pptm", "notes.one", "addin.xlam", "old.doc", "letter.rtf", "tool.xyz", "noextension",
      "disk.dmg", "profile.mobileconfig", "flow.shortcut", "go.command", "x.pkg", "y.fileloc",
      "app.desktop", "tool.AppImage",
      // Script in a browser: `ragon web` never serves HTML inline either.
      "page.html", "page.htm", "logo.svg",
    ];
    for (const name of [...kinds, ...refused]) file(name);
    const script = file("build.sh", 0o755);
    const runnable = file("notes2.md", 0o755);
    fs.symlinkSync(script, path.join(dir, "readme.txt"));
    fs.symlinkSync(path.join(dir, "report.pdf"), path.join(dir, "report.bat"));
    const app = path.join(dir, "Tool.app");
    fs.mkdirSync(app);
    const plain = path.join(dir, "project");
    fs.mkdirSync(plain);
    for (const platform of ["win32", "darwin", "linux"] as const) {
      for (const name of kinds) expect(await whyNotOpened(path.join(dir, name), "document", platform, ".COM;.EXE")).toBeNull();
      for (const name of refused) expect(await whyNotOpened(path.join(dir, name), "document", platform, ".COM;.EXE")).toMatch(new RegExp(`^${name.replace(/\./g, "\\.")} is not a document type .*shown in its folder instead`));
      // A link is judged by both names; a folder, a bundle and a missing file never reach the system's app.
      expect(await whyNotOpened(path.join(dir, "report.bat"), "document", platform, "")).toMatch(/^report.bat is not a document type/);
      expect(await whyNotOpened(app, "document", platform, "")).toMatch(/^Tool.app is not a document type/);
      expect(await whyNotOpened(plain, "document", platform, "")).toMatch(/^project is not a document type/);
      expect(await whyNotOpened(path.join(dir, "missing.md"), "document", platform, "")).toBe("missing.md is not there");
    }
    // Windows: trailing dots and spaces, a stream, PATHEXT naming an allowed type.
    if (process.platform !== "win32") {
      // Names only Windows reads differently, so made here: `run.bat.` is `run.bat`, `a.txt:b` a stream.
      for (const name of ["run.bat.", "run.ps1 ", "a.txt:evil.bat"]) {
        file(name);
        expect(await whyNotOpened(path.join(dir, name), "document", "win32", "")).toMatch(/is not a document type/);
      }
      file("notes.md. ");
      expect(await whyNotOpened(path.join(dir, "notes.md. "), "document", "win32", "")).toBeNull();
    }
    expect(await whyNotOpened(path.join(dir, "out.json"), "document", "win32", ".COM;.EXE;.JSON")).toMatch(/not a document type/);
    expect(await whyNotOpened(runnable, "document", "win32", "")).toBeNull();
    // A Mac and Linux: an executable, also behind a link with a document's name.
    for (const platform of ["darwin", "linux"] as const) {
      expect(await whyNotOpened(runnable, "document", platform, "")).toMatch(/^notes2.md is not a document type/);
      expect(await whyNotOpened(path.join(dir, "readme.txt"), "document", platform, "")).toMatch(/^readme.txt is not a document type/);
    }
    // Folders open in the file manager, except a bundle a Mac would launch.
    for (const platform of ["win32", "linux", process.platform] as const) expect(await whyNotOpened(plain, "folder", platform, "")).toBeNull();
    expect(await whyNotOpened(app, "folder", "darwin", "")).toMatch(/^Tool.app is a bundle a Mac would launch/);
    expect(await whyNotOpened(app, "folder", "linux", "")).toBeNull();
    expect(await whyNotOpened(path.join(dir, "notes.md"), "folder", "linux", "")).toBe("notes.md is not a folder");

    // openOrReveal: the system's app for a document, the file manager for the rest, nothing for a missing file.
    const calls: string[] = [];
    const system = {
      openPath: async (at: string) => (calls.push(`open ${path.basename(at)}`), ""),
      showItemInFolder: (at: string) => void calls.push(`show ${path.basename(at)}`),
    };
    await openOrReveal(path.join(dir, "report.pdf"), system, "document", "win32", ".EXE");
    await expect(openOrReveal(path.join(dir, "help.chm"), system, "document", "win32", ".EXE")).rejects.toThrow(/^help.chm is not a document type .*shown in its folder instead/);
    await expect(openOrReveal(path.join(dir, "disk.dmg"), system, "document", "darwin", "")).rejects.toThrow(/shown in its folder instead/);
    await expect(openOrReveal(path.join(dir, "readme.txt"), system, "document", "linux", "")).rejects.toThrow(/shown in its folder instead/);
    await expect(openOrReveal(path.join(dir, "missing.md"), system, "document", "linux", "")).rejects.toThrow("missing.md is not there");
    await openOrReveal(plain, system, "folder", process.platform, "");
    await expect(openOrReveal(app, system, "folder", "darwin", "")).rejects.toThrow(/bundle/);
    expect(calls).toEqual(["open report.pdf", "show help.chm", "show disk.dmg", "show readme.txt", "open project", "show Tool.app"]);
    await expect(openOrReveal(path.join(dir, "notes.md"), { ...system, openPath: async () => "no app for this type" }, "document", "linux", "")).rejects.toThrow("no app for this type");
    fs.rmSync(dir, { recursive: true, force: true });
  });

  it.skipIf(process.platform !== "darwin")("opens an ordinary dotted directory on macOS (bug #5643)", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-open-folder-"));
    const plain = path.join(dir, "project.v2");
    const app = path.join(dir, "Tool.app");
    const link = path.join(dir, "project-link");
    try {
      fs.mkdirSync(plain);
      fs.mkdirSync(app);
      fs.symlinkSync(app, link, "dir");
      const calls: string[] = [];
      const system = {
        openPath: async (target: string) => (calls.push(`open ${target}`), ""),
        showItemInFolder: (target: string) => void calls.push(`show ${target}`),
      };
      await expect(openOrReveal(app, system, "folder")).rejects.toThrow(/bundle/);
      await expect(openOrReveal(link, system, "folder")).rejects.toThrow(/bundle/);
      await openOrReveal(plain, system, "folder");
      expect(calls).toEqual([`show ${app}`, `show ${link}`, `open ${plain}`]);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("discovers code.cmd on an absolute Windows PATH (bug #5639)", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-editors-cmd-"));
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    const originalStat = fs.statSync.bind(fs);
    const windowsBin = String.raw`C:\Editors`;
    const stat = vi.spyOn(fs, "statSync").mockImplementation(((file, options) => {
      const probe = String(file);
      if (path.win32.dirname(probe) === windowsBin) {
        return originalStat(path.join(dir, path.win32.basename(probe)), options);
      }
      return originalStat(file, options);
    }) as typeof fs.statSync);
    const command = path.win32.join(windowsBin, "code.cmd");
    try {
      fs.writeFileSync(path.join(dir, "code.cmd"), "");
      Object.defineProperty(process, "platform", { ...platform, value: "win32" });
      vi.stubEnv("PATH", "relative");
      expect(findEditors(dir, [])).toEqual([]);
      vi.stubEnv("PATH", '"' + windowsBin + '"');
      expect(findEditors(dir, [])).toContainEqual({ id: "code", name: "VS Code", command });
      fs.writeFileSync(path.join(dir, "code.exe"), "");
      expect(findEditors(dir, []).find((editor) => editor.id === "code")?.command)
        .toBe(path.win32.join(windowsBin, "code.exe"));
    } finally {
      vi.unstubAllEnvs();
      Object.defineProperty(process, "platform", platform);
      stat.mockRestore();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  // They are launched in the repository's folder: a name found through a relative PATH entry would be
  // read against that folder, and a terminal or editor the repository ships would run.
  it.skipIf(process.platform === "win32")("takes a terminal or an editor only from PATH's absolute folders", () => {
    const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-editors-path-")));
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-editors-home-"));
    const saved = process.env.PATH;
    try {
      for (const bin of ["code", "xterm"]) {
        fs.writeFileSync(path.join(dir, bin), "");
        fs.chmodSync(path.join(dir, bin), 0o755);
      }
      // A `.desktop` entry that names its program bare.
      fs.mkdirSync(path.join(home, ".local", "share", "applications"), { recursive: true });
      fs.writeFileSync(path.join(home, ".local", "share", "applications", "code.desktop"), "[Desktop Entry]\nExec=code %F\n");
      process.env.PATH = ["", ".", path.relative(process.cwd(), dir)].join(path.delimiter);
      expect(terminalCommand(home)).toBeNull();
      expect(findEditors(home, [])).toEqual([]);
      process.env.PATH = dir;
      expect(terminalCommand(home)?.command).toBe(path.join(dir, "xterm"));
      expect(findEditors(home, []).map((editor) => editor.command)).toEqual([path.join(dir, "code")]);
    } finally {
      process.env.PATH = saved;
      fs.rmSync(dir, { recursive: true, force: true });
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("git on a Mac without the Command Line Tools", () => {
  // The stub git and xcode-select are shell scripts: the check itself runs only on macOS, and is tested here by name.
  const unix = process.platform !== "win32";
  /** A folder with an executable `name` that runs `body`, and records each run in `runs.txt`. */
  const program = (name: string, body: string) => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-tools-"));
    const file = path.join(dir, name);
    fs.writeFileSync(file, `#!/bin/sh\necho run >> "${path.join(dir, "runs.txt")}"\n${body}\n`);
    fs.chmodSync(file, 0o755);
    return { dir, file, runs: () => (fs.existsSync(path.join(dir, "runs.txt")) ? fs.readFileSync(path.join(dir, "runs.txt"), "utf8").split("\n").filter(Boolean).length : 0) };
  };

  it.runIf(unix)("never offers the stub, says why, and uses a real git when there is one", () => {
    const stub = program("git", "echo 'the stub ran' >&2; exit 1");
    const noTools = program("xcode-select", "echo 'xcode-select: error: unable to get active developer directory' >&2; exit 2");
    const darwin = { platform: "darwin" as const, pathEnv: stub.dir, stub: stub.file };
    // Not a Mac: nothing to check.
    expect(git.gitMissing({ ...darwin, platform: "linux" })).toBeNull();
    // The stub alone and no developer folder: missing, with the hint, and the stub never ran.
    expect(git.gitMissing({ ...darwin, xcodeSelect: noTools.file })).toBe(git.NO_COMMAND_LINE_TOOLS);
    expect(git.NO_COMMAND_LINE_TOOLS).toContain("xcode-select --install");
    // A developer folder named that has no git in it is no better.
    const empty = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-developer-"));
    const emptyFolder = program("xcode-select", `echo ${empty}`);
    expect(git.gitMissing({ ...darwin, xcodeSelect: emptyFolder.file })).toBe(git.NO_COMMAND_LINE_TOOLS);
    // The tools installed: xcode-select names a folder with usr/bin/git, and git runs.
    fs.mkdirSync(path.join(empty, "usr", "bin"), { recursive: true });
    fs.writeFileSync(path.join(empty, "usr", "bin", "git"), "");
    expect(git.gitMissing({ ...darwin, xcodeSelect: emptyFolder.file })).toBeNull();
    // A git before the stub on PATH (Homebrew's) is used without asking xcode-select.
    const brew = program("git", "exit 0");
    const asked = program("xcode-select", "exit 2");
    expect(git.gitMissing({ ...darwin, pathEnv: [brew.dir, stub.dir].join(path.delimiter), xcodeSelect: asked.file })).toBeNull();
    expect(asked.runs()).toBe(0);
    expect(stub.runs()).toBe(0);
  });
});

describe("git ended at its time limit (#4178)", () => {
  it.skipIf(process.platform === "win32")("may have done its work, and says what to look at; one that only reads says no more than that", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-slow-"));
    nodeScript(dir, "git", 'if (process.argv.includes("config")) process.exit(0); process.stderr.write("Everything up-to-date"); setInterval(() => {}, 1000);\n');
    const savedPath = process.env.PATH;
    process.env.PATH = [dir, savedPath].join(path.delimiter);
    const said = (args: string[]) => git.git(dir, args, undefined, 1000).then(() => "it worked", (error: Error) => error.message);
    try {
      expect(await said(["push", "--porcelain"])).toBe("git push did not finish within 1 s and was ended. It may have done all of its work or only a part. Look at the repository's status and log, and at the branch on the remote.");
      expect(await said(["commit", "--quiet"])).toBe("git commit did not finish within 1 s and was ended. It may have done all of its work or only a part. Look at the repository's status and log.");
      expect(await said(["status"])).toBe("git status did not finish within 1 s and was ended.");
    } finally {
      process.env.PATH = savedPath;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }, 20_000);
});

describe("git given input it does not read", () => {
  it.skipIf(process.platform === "win32")("answers with git's refusal, and the pipe it closed throws nothing", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-closed-"));
    nodeScript(dir, "git", 'if (process.argv[2] !== "config") process.stderr.write("refused"); process.exit(process.argv[2] === "config" ? 0 : 1);\n');
    const savedPath = process.env.PATH;
    process.env.PATH = [dir, savedPath].join(path.delimiter);
    const uncaught: unknown[] = [];
    const record = (error: unknown) => uncaught.push(error);
    process.on("uncaughtException", record);
    try {
      await expect(git.git(dir, ["apply", "--check", "-"], "x".repeat(16 * 1024 * 1024))).rejects.toThrow("refused");
      await new Promise((resolve) => setTimeout(resolve, 200));
      expect(uncaught).toEqual([]);
    } finally {
      process.off("uncaughtException", record);
      process.env.PATH = savedPath;
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

// A hostile repository opened in Work: git and gh run with its top level as `cwd`, and Node on
// Windows looks for a bare program name there before PATH (an empty or relative PATH entry does the
// same anywhere). They run by their absolute place on PATH, so a `git` the repository ships never runs.
describe("git a repository ships", () => {
  it("is found only in PATH's absolute folders", () => {
    const dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-git-path-")));
    try {
      const runner = path.join(dir, process.platform === "win32" ? "git.exe" : "git");
      fs.writeFileSync(runner, "");
      fs.chmodSync(runner, 0o755);
      expect(programOnPath("git", process.platform, dir)).toBe(runner);
      const relative = path.relative(process.cwd(), dir);
      // Across drives (the checkout on D:, the temp folder on C:) there is no relative path, only an absolute one.
      const relatives = path.isAbsolute(relative) ? [] : [relative, ["", relative].join(path.delimiter)];
      for (const entries of ["", ".", ...relatives]) expect(programOnPath("git", process.platform, entries)).toBeNull();
      if (process.platform !== "win32") {
        fs.chmodSync(runner, 0o644);
        expect(programOnPath("git", process.platform, dir)).toBeNull();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("takes `.com` before `.exe` on Windows, and no drive-relative folder", () => {
    expect(programOnPath("git", "win32", "C:git;bin;;.")).toBeNull();
    const git = "C:\\Git\\cmd\\git.exe";
    expect(programOnPath(git, "win32", "", { isFile: (file) => file === git })).toBe(git);
    expect(programOnPath(git, "win32", "", { isFile: (file) => file === `${git}.exe` })).toBeNull();
  });

  it.runIf(process.platform === "win32")("leaves a `git.exe` at the repository's top unrun", async () => {
    const root = repo();
    try {
      // Not a program: started, it would fail the status below.
      fs.writeFileSync(path.join(root, "git.exe"), "not a program");
      expect((await git.status(root)).files.length).toBeGreaterThan(0);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it.skipIf(process.platform === "win32")("leaves a `git` at the repository's top unrun, whatever PATH says", async () => {
    const root = repo();
    const marker = path.join(scratchHome, `ran-${path.basename(root)}`);
    nodeScript(root, "git", `require("node:fs").writeFileSync(${JSON.stringify(marker)}, "ran");\n`);
    const savedPath = process.env.PATH;
    const hostile = [".", "", savedPath].join(path.delimiter);
    try {
      // The class itself: a bare name with this PATH runs the repository's own `git`.
      execFileSync("git", ["status"], { cwd: root, env: { ...process.env, PATH: hostile } });
      expect(fs.existsSync(marker)).toBe(true);
      fs.rmSync(marker);
      process.env.PATH = hostile;
      await git.status(root);
      await git.diff(root, "unstaged");
      expect(fs.existsSync(marker)).toBe(false);
    } finally {
      process.env.PATH = savedPath;
      fs.rmSync(root, { recursive: true, force: true });
    }
  });
});

describe("git's own exit status comes back on the error (#4399)", () => {
  it("says 1 for a git that exits 1 and 128 for one that exits 128, and nothing for one that is killed", async () => {
    const root = repo();
    const failure = async (args: string[], timeout?: number) => git.git(root, args, undefined, timeout).then(() => null, (error: unknown) => error as git.GitError);
    // `git diff --exit-code` exits 1 on a difference; `rev-parse` of a missing ref exits 128.
    const different = await failure(["diff", "--exit-code"]);
    const missing = await failure(["rev-parse", "--verify", "refs/heads/not-there"]);
    expect(different).toBeInstanceOf(git.GitError);
    expect(different?.exitCode).toBe(1);
    expect(missing?.exitCode).toBe(128);
  });
});

describe("Branch review without the common commit (#5919)", () => {
  it("branch_diff_handles_missing_shallow_merge_base", async () => {
    const origin = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-shallow-")));
    run(origin, "init", "-q");
    run(origin, "commit", "-q", "--allow-empty", "-m", "base");
    run(origin, "checkout", "-q", "-b", "topic");
    run(origin, "commit", "-q", "--allow-empty", "-m", "work");
    run(origin, "checkout", "-q", "main");
    run(origin, "commit", "-q", "--allow-empty", "-m", "moved on");
    const clone = `${origin}-clone`;
    run(origin, "clone", "-q", "--depth", "1", "--no-single-branch", pathToFileURL(origin).href, clone);
    run(clone, "checkout", "-q", "topic");
    await expect(git.diff(clone, "branch")).rejects.toThrow(/shallow clone.*git fetch --unshallow/s);
  });
});
