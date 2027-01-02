// Managed worktrees, hand-off and local environments against scratch repositories (DESKTOP_PARITY
// §2.6): the codex-worktree contract (bucket, detached, core.worktree, owner record), the source's
// changes and `.worktreeinclude`, snapshot before removal and Restore, Create branch here, hand-off
// both ways, environments read from .codex/ and .ragon/ and written to .ragon/ only, and a
// task's output. Each repository lives in a temporary folder with no global git configuration.
import { type ChildProcess, execFileSync, spawn, spawnSync } from "node:child_process";
import crypto, { randomBytes } from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import fsp from "node:fs/promises";
import { Prefs } from "./prefs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { WRITE_FILE, environments, readEnvironment, writeEnvironment } from "./environments";
import * as gitModule from "./git";
import { gitEnv, gitProgram } from "./git";
import * as platform from "./platform";
import { samePath } from "./platform";
import { Tasks, type TaskEvent } from "./tasks";
import * as userFs from "./userfs";
import * as worktree from "./worktree";
import { WorktreeCleanup } from "./worktree-cleanup";
import * as worktreeUse from "./worktree-use";
import { skipWithoutLinks } from "./symlink-support";
import { nodeScript } from "./test-ragon";
import { fixtureGitArgs } from "./test-git";

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-home-"));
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

/** A `$CODEX_HOME` in which no session is open. */
const agentHome = path.join(scratchHome, "agent");

const run = (cwd: string, ...args: string[]) => execFileSync("git", fixtureGitArgs(args), { cwd, encoding: "utf8", env: gitEnv() }).trim();

/** A repository `app` with a committed file, an ignored .env, a .worktreeinclude naming it, and a subfolder. */
function repo(): { source: string; root: string } {
  const base = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-")));
  const source = path.join(base, "app");
  fs.mkdirSync(path.join(source, "src"), { recursive: true });
  run(source, "init", "-q");
  fs.writeFileSync(path.join(source, "src", "main.py"), "print('hello')\n");
  fs.writeFileSync(path.join(source, ".gitignore"), ".env\nbuild/\nAGENTS.override.md\n");
  fs.writeFileSync(path.join(source, ".worktreeinclude"), ".env\n");
  run(source, "add", "-A");
  run(source, "commit", "-q", "-m", "first");
  fs.writeFileSync(path.join(source, ".env"), "TOKEN=local\n");
  fs.mkdirSync(path.join(source, "build"));
  fs.writeFileSync(path.join(source, "build", "out.bin"), "x");
  fs.writeFileSync(path.join(source, "AGENTS.override.md"), "Local rules.\n");
  return { source, root: path.join(base, "home", ".ragon", "worktrees") };
}

// These fixtures deliberately include ignored files in both original checkouts. Tests of a
// successful existing-target handoff make room for the incoming copies, as a user would.
function makeRoomForIncludes(dir: string) {
  for (const file of [".env", "AGENTS.override.md"]) fs.rmSync(path.join(dir, file), { force: true });
}

describe("managed worktrees", () => {
  describe("copy-only Hand off", () => {
    const bytes = (cwd: string) => {
      const dir = run(cwd, "rev-parse", "--absolute-git-dir");
      const files = (folder: string): unknown[] => fs.readdirSync(folder, { withFileTypes: true })
        .filter(entry => entry.name !== ".git").map(entry => {
          const file = path.join(folder, entry.name);
          return [entry.name, fs.lstatSync(file).mode, entry.isDirectory() ? files(file) : fs.readFileSync(file)];
        });
      return [fs.readFileSync(path.join(dir, "index")), fs.readFileSync(path.join(dir, "HEAD")),
        run(cwd, "rev-parse", "HEAD"), files(cwd)];

    };

    it("copies edited, staged, deleted and renamed tracked files back to Local (#6466)", async () => {
      const { source, root } = repo();
      for (const name of ["staged", "deleted", "old"]) fs.writeFileSync(path.join(source, name), name);
      run(source, "add", "-A");
      run(source, "commit", "-qm", "four paths");
      const { root: from } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      fs.writeFileSync(path.join(from, "src/main.py"), "edited");
      fs.writeFileSync(path.join(from, "staged"), "index");
      run(from, "add", "staged");
      fs.writeFileSync(path.join(from, "staged"), "working");
      fs.unlinkSync(path.join(from, "deleted"));
      run(from, "mv", "old", "new");
      const original = bytes(from);
      const { link } = await worktree.handOff("toLocal", from, source, root, "t1");
      expect(bytes(from)).toEqual(original);
      expect(run(source, "show", ":staged")).toBe("index");
      for (const name of ["src/main.py", "new", "staged"])
        expect(fs.readFileSync(path.join(source, name))).toEqual(fs.readFileSync(path.join(from, name)));
      for (const name of ["old", "deleted"]) {
        expect(fs.existsSync(path.join(source, name))).toBe(false);
        expect(fs.readFileSync(path.join(link.keptFolder!, name), "utf8")).toBe(name);
      }
    });

    it.each(["toLocal", "toWorktree"] as const)("copies edits, deletions and renames %s with core.autocrlf (#6466)", async (direction) => {
      const { source, root } = repo();
      const tracked = "a-handoff.txt";
      for (const name of [tracked, "deleted", "old"]) fs.writeFileSync(path.join(source, name), "first\nsecond\n");
      run(source, "add", "-A");
      run(source, "commit", "-qm", "text files");
      run(source, "config", "core.autocrlf", "true");
      for (const name of run(source, "ls-files", "-z").split("\0").filter(Boolean)) fs.unlinkSync(path.join(source, name));
      run(source, "checkout-index", "--all", "--index");
      const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      const [from, to] = direction === "toLocal" ? [checkout, source] : [source, checkout];
      makeRoomForIncludes(to);
      const clean = "first\r\nsecond\r\n";
      for (const name of [tracked, "deleted", "old"]) expect(fs.readFileSync(path.join(to, name), "utf8")).toBe(clean);
      const edited = "edited\r\nsecond\r\n";
      fs.writeFileSync(path.join(from, tracked), edited);
      fs.unlinkSync(path.join(from, "deleted"));
      run(from, "mv", "old", "new");
      const original = bytes(from);

      const mixed = "first\r\nsecond\n";
      fs.writeFileSync(path.join(to, tracked), mixed);
      await expect(worktree.handOff(direction, checkout, source, root, "t1")).rejects.toThrow(tracked);
      expect(fs.readFileSync(path.join(to, tracked), "utf8")).toBe(mixed);
      expect(bytes(from)).toEqual(original);
      fs.unlinkSync(path.join(to, tracked));
      run(to, "checkout-index", "--index", "--", tracked);
      expect(run(to, "status", "--porcelain", "--untracked-files=no")).toBe("");

      const { link } = await worktree.handOff(direction, checkout, source, root, "t1");
      expect(bytes(from)).toEqual(original);
      expect(fs.readFileSync(path.join(to, tracked), "utf8")).toBe(edited);
      expect(fs.readFileSync(path.join(to, "new"), "utf8")).toBe(clean);
      for (const name of ["deleted", "old"]) {
        expect(fs.existsSync(path.join(to, name))).toBe(false);
        expect(fs.readFileSync(path.join(link.keptFolder!, name), "utf8")).toBe(clean);
      }
      const copied = bytes(to);
      await worktree.handOff(direction === "toLocal" ? "toWorktree" : "toLocal", checkout, source, root, "t1");
      expect(bytes(to)).toEqual(copied);
      expect(bytes(from)).toEqual(original);
    });

    it("refuses a filter attribute without starting its program (#6466)", async () => {
      const { source, root } = repo();
      const tracked = "src/main.py";
      fs.writeFileSync(path.join(source, ".gitattributes"), `${tracked} text eol=crlf filter=fixture\n`);
      run(source, "add", ".gitattributes");
      run(source, "commit", "-qm", "filtered text");
      for (const name of run(source, "ls-files", "-z").split("\0").filter(Boolean)) fs.unlinkSync(path.join(source, name));
      run(source, "checkout-index", "--all", "--index");
      const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      fs.writeFileSync(path.join(checkout, tracked), "edited\r\n");
      const started = path.join(path.dirname(source), "filter-started");
      const program = path.join(path.dirname(source), "filter.cjs");
      fs.writeFileSync(program, `require("fs").writeFileSync(${JSON.stringify(started)}, "started"); process.stdin.pipe(process.stdout);`);
      const config = process.env.GIT_CONFIG_GLOBAL!;
      const command = `"${process.execPath.replaceAll("\\", "/")}" "${program.replaceAll("\\", "/")}"`;
      const originalConfig = fs.readFileSync(config);
      const localBytes = fs.readFileSync(path.join(source, tracked));
      try {
        for (const kind of ["clean", "smudge"]) run(source, "config", "--global", `filter.fixture.${kind}`, command);
        const result = await worktree.handOff("toLocal", checkout, source, root, "t1").catch((error: unknown) => error);
        expect(fs.existsSync(started)).toBe(false);
        expect(result).toBeInstanceOf(Error);
        expect((result as Error).message).toMatch(/filter.*src\/main\.py/i);
        expect(fs.readFileSync(path.join(source, tracked))).toEqual(localBytes);
      } finally {
        fs.writeFileSync(config, originalConfig);
      }
    });

    it("returns unchanged staged and working files to Local (#6466)", async () => {
      const { source, root } = repo();
      const tracked = "src/main.py";
      fs.writeFileSync(path.join(source, tracked), "staged");
      run(source, "add", tracked);
      fs.writeFileSync(path.join(source, tracked), "working");
      fs.writeFileSync(path.join(source, "draft"), "untracked");
      const { link } = await worktree.handOff("toWorktree", null, source, root, "t1");
      await worktree.handOff("toLocal", link.checkout, source, root, "t1");
      expect(run(source, "show", ":" + tracked)).toBe("staged");
      expect(fs.readFileSync(path.join(source, tracked), "utf8")).toBe("working");
      expect(fs.readFileSync(path.join(source, "draft"), "utf8")).toBe("untracked");
    });

    it("names the divergent edit and keeps both sides intact (#6466)", async () => {
      const { source, root } = repo();
      const tracked = "src/main.py";
      const { link } = await worktree.handOff("toWorktree", null, source, root, "t1");
      // A matching dirty file sorts before the actual conflict.
      for (const checkout of [source, link.checkout])
        fs.appendFileSync(path.join(checkout, ".gitignore"), "private.tmp\n");
      fs.writeFileSync(path.join(source, tracked), "local edit");
      fs.writeFileSync(path.join(link.checkout, tracked), "worktree edit");
      const original = [bytes(source), bytes(link.checkout)];
      await expect(worktree.handOff("toWorktree", link.checkout, source, root, "t1")).rejects.toThrow(tracked);
      expect([bytes(source), bytes(link.checkout)]).toEqual(original);
    });

    it("refuses publication when source bytes change during the copy (#6466)", async () => {
      const { source, root } = repo();
      const draft = path.join(source, "draft");
      fs.writeFileSync(draft, "before");
      const time = fs.statSync(draft).mtime;
      const realOpen = fsp.open;
      const open = vi.spyOn(fsp, "open").mockImplementation(async (...args) => {
        const handle = await realOpen(...args);
        if (String(args[0]).endsWith(path.sep + "draft") && args[1] === "wx") {
          const sync = handle.sync.bind(handle);
          vi.spyOn(handle, "sync").mockImplementationOnce(async () => {
            await sync();
            fs.writeFileSync(draft, "after!");
            fs.utimesSync(draft, time, time);
          });
        }
        return handle;
      });
      const publish = vi.fn();
      try { await expect(worktree.handOff("toWorktree", null, source, root, "t1", publish)).rejects.toThrow("draft"); }
      finally { open.mockRestore(); }
      expect(publish).not.toHaveBeenCalled();
      expect(fs.readFileSync(draft, "utf8")).toBe("after!");
    });

    it("reclaims only the interrupted handoff's own index lock (#6466)", async () => {
      const { source, root } = repo();
      const { link } = await worktree.handOff("toWorktree", null, source, root, "t1");
      const pid = spawnSync(process.execPath, ["-e", ""]).pid;
      const marker = path.join(source, ".git", `ragon-index-${pid}-${crypto.randomUUID()}`);
      const lock = path.join(source, ".git", "index.lock");
      fs.writeFileSync(marker, "unfinished");
      fs.writeFileSync(lock, "git operation");
      await expect(worktree.handOff("toLocal", link.checkout, source, root, "t1")).rejects.toThrow("index.lock");
      expect(fs.readFileSync(lock, "utf8")).toBe("git operation");
      fs.unlinkSync(lock);
      fs.writeFileSync(marker, "unfinished");
      fs.linkSync(marker, lock);
      const partial = "." + path.basename(marker);
      fs.writeFileSync(path.join(source, partial), "partial bytes");
      fs.writeFileSync(marker + ".path", partial);
      await worktree.handOff("toLocal", link.checkout, source, root, "t1");
      expect(fs.existsSync(lock)).toBe(false);
      expect(fs.existsSync(marker)).toBe(false);
      expect(fs.readFileSync(marker + ".partial", "utf8")).toBe("partial bytes");
    });

    it("flushes the staged and mixed-line-ending working versions before publishing (#6463)", async () => {
      const { source, root } = repo();
      run(source, "config", "core.autocrlf", "true");
      const file = "src/main.py";
      fs.writeFileSync(path.join(source, file), "staged\n");
      run(source, "add", file);
      const mixed = Buffer.from("one\r\ntwo\nthree\r\n");
      fs.writeFileSync(path.join(source, file), mixed);
      const before = bytes(source);
      const hash = (data: Buffer) => crypto.createHash("sha256").update(data).digest("hex");
      let published = false;
      const result = await worktree.handOff("toWorktree", null, source, root, "t1", (link) => {
        expect(hash(fs.readFileSync(path.join(link.checkout, file)))).toBe(hash(mixed));
        expect(run(link.checkout, "show", ":" + file)).toBe("staged");
        expect(fs.readFileSync(path.join(link.checkout, ".env"), "utf8")).toBe("TOKEN=local\n");
        published = true;
      });
      expect(published).toBe(true);
      expect(await worktree.owner(result.link.checkout)).toBe("t1");
      expect(bytes(source)).toEqual(before);
    });

    it.each(["toLocal", "toWorktree"] as const)("refuses %s before writing any file at an occupied destination (#6497)", async (direction) => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      const [from, to] = direction === "toLocal" ? [created.root, source] : [source, created.root];
      fs.writeFileSync(path.join(from, "a-new"), "first");
      fs.writeFileSync(path.join(from, "z-new"), "second");
      fs.writeFileSync(path.join(to, "z-new"), "already here");
      const before = bytes(from);
      await expect(worktree.handOff(direction, created.root, source, root, "t1")).rejects.toThrow("z-new");
      expect(fs.existsSync(path.join(to, "a-new"))).toBe(false);
      expect(fs.readFileSync(path.join(to, "z-new"), "utf8")).toBe("already here");
      expect(bytes(from)).toEqual(before);
    });

    it("a refused first handoff leaves no registered worktree (#6440)", async () => {
      const { source, root } = repo();
      fs.writeFileSync(path.join(run(source, "rev-parse", "--absolute-git-dir"), "MERGE_HEAD"), run(source, "rev-parse", "HEAD"));
      const before = bytes(source);
      const registered = run(source, "worktree", "list", "--porcelain");
      await expect(worktree.handOff("toWorktree", null, source, root, "t1")).rejects.toThrow(/merge/);
      expect(run(source, "worktree", "list", "--porcelain")).toBe(registered);
      expect(bytes(source)).toEqual(before);
    });

    it.each(["registered", "index prepared", "first file", "files flushed", "index installed", "owner bound", "publish"])(
      "a stop at %s keeps the files, index, HEAD and saved chat on the original side (#6463, #6440)", async phase => {
        const { source, root } = repo();
        const data = path.join(path.dirname(source), "prefs");
        const prefs = new Prefs(data);
        prefs.write({ worktreeThreads: {} });
        const original = bytes(source);
        const registered = run(source, "worktree", "list", "--porcelain");
        const stop = (point: string) => {
          if (point !== phase) return;
          expect(bytes(source)).toEqual(original);
          expect(new Prefs(data).read().worktreeThreads).toEqual({});
          throw Error("stop: " + phase);
        };
        const realGit = gitModule.git;
        const gitSpy = vi.spyOn(gitModule, "git").mockImplementation(async (...args) => {
          const answer = await realGit(...args);
          const command = args[1];
          if (command[0] === "worktree" && command[1] === "add") stop("registered");
          if (command[0] === "update-index") stop("index prepared");
          return answer;
        });
        const realOpen = fsp.open;
        const open = vi.spyOn(fsp, "open").mockImplementation(async (...args) => {
          if (String(args[0]).endsWith(path.sep + "main.py") && args[1] === "wx") stop("first file");
          return realOpen(...args);
        });
        const realRename = fsp.rename;
        const rename = vi.spyOn(fsp, "rename").mockImplementation(async (old, next) => {
          if (String(old).endsWith("index.lock")) stop("files flushed");
          await realRename(old, next);
          if (String(old).endsWith("index.lock")) stop("index installed");
        });
        const realRemove = userFs.removeFile;
        const remove = vi.spyOn(userFs, "removeFile").mockImplementation(async file => {
          if (file.endsWith(".pending")) stop("owner bound");
          return realRemove(file);
        });
        try {
          await expect(worktree.handOff("toWorktree", null, source, root, "t1", link => {
            stop("publish");
            prefs.write({ worktreeThreads: { t1: link } });
          })).rejects.toThrow("stop: " + phase);
        } finally {
          gitSpy.mockRestore(); open.mockRestore(); rename.mockRestore(); remove.mockRestore();
        }
        expect(new Prefs(data).read().worktreeThreads).toEqual({});
        expect(run(source, "worktree", "list", "--porcelain")).toBe(registered);
        expect(bytes(source)).toEqual(original);
      });

    it.each(["toLocal", "toWorktree"] as const)("never cleans, resets, stashes or switches the old side in %s (#6466)", async direction => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      const from = direction === "toLocal" ? created.root : source;
      makeRoomForIncludes(direction === "toLocal" ? source : created.root);
      await worktree.createBranch(created.root, "agent/copy");
      fs.writeFileSync(path.join(from, "draft"), "copy this");
      const original = bytes(from);
      const realGit = gitModule.git;
      const commands: string[][] = [];
      const spy = vi.spyOn(gitModule, "git").mockImplementation(async (...args) => {
        if (args[0] === from) commands.push(args[1]);
        return realGit(...args);
      });
      try { await worktree.handOff(direction, created.root, source, root, "t1"); }
      finally { spy.mockRestore(); }
      expect(commands.length).toBeGreaterThan(0);
      expect(commands.flat().filter(word => ["clean", "reset", "stash", "checkout", "switch", "rm", "restore"].includes(word))).toEqual([]);
      expect(bytes(from)).toEqual(original);
    });

    it("refuses a differing ignored destination file before writing another path (#6497)", async () => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      fs.writeFileSync(path.join(created.root, "draft"), "new");
      fs.writeFileSync(path.join(source, ".env"), "private");
      const before = [bytes(source), bytes(created.root)];
      await expect(worktree.handOff("toLocal", created.root, source, root, "t1")).rejects.toThrow(".env");
      expect([bytes(source), bytes(created.root)]).toEqual(before);
    });

    it.each(["toLocal", "toWorktree"] as const)("copies a mixed-ending tracked file into a free path in %s (#6463)", async direction => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      run(source, "config", "core.autocrlf", "true");
      const [from, to] = direction === "toLocal" ? [created.root, source] : [source, created.root];
      makeRoomForIncludes(to);
      const file = "src/main.py";
      fs.unlinkSync(path.join(to, file));
      fs.writeFileSync(path.join(from, file), "index version\n");
      run(from, "add", file);
      fs.writeFileSync(path.join(from, file), "first\r\nsecond\nlast\r\n");
      const before = bytes(from);
      const hash = (dir: string) => crypto.createHash("sha256").update(fs.readFileSync(path.join(dir, file))).digest("hex");
      await worktree.handOff(direction, created.root, source, root, "t1");
      expect(hash(to)).toBe(hash(from));
      expect(run(to, "show", ":" + file)).toBe("index version");
      expect(bytes(from)).toEqual(before);
    });

    it.each([
      ["cache", "cache/keep.txt"],
      ["cache/data.txt", "cache"],
    ])("refuses a file/directory collision at %s before touching ignored contents (#6497)", async (incoming, existing) => {
      const { source, root } = repo();
      fs.appendFileSync(path.join(source, ".gitignore"), "cache\n");
      run(source, "commit", "-qam", "ignore cache");
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      makeRoomForIncludes(source);
      fs.mkdirSync(path.dirname(path.join(created.root, incoming)), { recursive: true });
      fs.writeFileSync(path.join(created.root, incoming), "copy");
      run(created.root, "add", "-f", incoming);
      fs.mkdirSync(path.dirname(path.join(source, existing)), { recursive: true });
      fs.writeFileSync(path.join(source, existing), "only here");
      const before = [bytes(source), bytes(created.root)];
      await expect(worktree.handOff("toLocal", created.root, source, root, "t1")).rejects.toThrow("already contains cache");
      expect([bytes(source), bytes(created.root)]).toEqual(before);
    });

    it("keeps edits Git was told to ignore when handoff is refused (#6466)", async () => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      makeRoomForIncludes(source);
      run(source, "update-index", "--assume-unchanged", "src/main.py");
      fs.writeFileSync(path.join(source, "src/main.py"), "local only");
      fs.writeFileSync(path.join(created.root, "draft"), "copy");
      const before = [bytes(source), bytes(created.root)];
      await expect(worktree.handOff("toLocal", created.root, source, root, "t1")).rejects.toThrow("src/main.py");
      expect([bytes(source), bytes(created.root)]).toEqual(before);
    });

    it("keeps a file that appears at the destination after preflight (#6497)", async () => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      fs.writeFileSync(path.join(created.root, "draft"), "copy");
      const original = bytes(created.root);
      const dest = path.join(source, "draft");
      makeRoomForIncludes(source);
      const realLink = fsp.link;
      const spy = vi.spyOn(fsp, "link").mockImplementation(async (...args) => {
        if (args[1] === dest) fs.writeFileSync(dest, "arrived after preflight", { flag: "wx" });
        return realLink(...args);
      });
      try { await expect(worktree.handOff("toLocal", created.root, source, root, "t1")).rejects.toThrow("draft"); }
      finally { spy.mockRestore(); }
      expect(fs.readFileSync(dest, "utf8")).toBe("arrived after preflight");
      expect(bytes(created.root)).toEqual(original);
    });

    it("keeps later source edits after publishing (#6497)", async () => {
      const { source, root } = repo();
      fs.writeFileSync(path.join(source, "draft"), "before");
      const { link } = await worktree.handOff("toWorktree", null, source, root, "t1", () => {
        fs.writeFileSync(path.join(source, "draft"), "edited after copying");
        fs.writeFileSync(path.join(source, "late.txt"), "new after copying");
      });
      expect(fs.readFileSync(path.join(link.checkout, "draft"), "utf8")).toBe("before");
      expect(fs.readFileSync(path.join(source, "draft"), "utf8")).toBe("edited after copying");
      expect(fs.readFileSync(path.join(source, "late.txt"), "utf8")).toBe("new after copying");
    });

    it("keeps both branches and hundreds of files when the target index is locked (#6466)", async () => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      await worktree.createBranch(created.root, "agent/copy");
      const folder = path.join(created.root, "many");
      fs.mkdirSync(folder);
      for (let n = 0; n < 400; n++) fs.writeFileSync(path.join(folder, n + "-" + "x".repeat(90)), "copy");
      const lock = path.join(source, ".git", "index.lock");
      makeRoomForIncludes(source);
      fs.writeFileSync(lock, "another operation");
      const before = bytes(created.root);
      await expect(worktree.handOff("toLocal", created.root, source, root, "t1")).rejects.toThrow("index.lock");
      expect(bytes(created.root)).toEqual(before);
      expect(fs.readFileSync(lock, "utf8")).toBe("another operation");
      expect(fs.existsSync(path.join(source, "many"))).toBe(false);
      fs.unlinkSync(lock);
      const realGit = gitModule.git;
      const commands: string[][] = [];
      const spy = vi.spyOn(gitModule, "git").mockImplementation((...args) => { commands.push(args[1]); return realGit(...args); });
      try { await worktree.handOff("toLocal", created.root, source, root, "t1"); } finally { spy.mockRestore(); }
      expect(Math.max(...commands.map(args => args.join(" ").length))).toBeLessThan(16000);
      expect(fs.readdirSync(path.join(source, "many"))).toHaveLength(400);
      expect(bytes(created.root)).toEqual(before);
    }, 45_000);

    it.each(["toLocal", "toWorktree"] as const)("a stop partway through %s leaves all source bytes and its link intact (#6466)", async direction => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      const [from, to] = direction === "toLocal" ? [created.root, source] : [source, created.root];
      makeRoomForIncludes(to);
      const data = path.join(path.dirname(source), "prefs");
      const prefs = new Prefs(data);
      prefs.write({ worktreeThreads: { thread: { checkout: created.root, location: direction === "toLocal" ? "worktree" : "local" } } });
      const beforeLink = prefs.read().worktreeThreads;
      for (const name of ["first.txt", "second.txt"]) fs.writeFileSync(path.join(from, name), "work");
      const original = bytes(from);
      const realLink = fsp.link;
      const spy = vi.spyOn(fsp, "link").mockImplementation(async (...args) => {
        if (args[1] === path.join(to, "second.txt")) throw Error("stop after first file");
        return realLink(...args);
      });
      try {
        await expect(worktree.handOff(direction, created.root, source, root, "thread", link =>
          prefs.write({ worktreeThreads: { thread: link } }))).rejects.toThrow("stop after first file");
      } finally { spy.mockRestore(); }
      expect(fs.readFileSync(path.join(to, "first.txt"), "utf8")).toBe("work");
      expect(bytes(from)).toEqual(original);
      expect(new Prefs(data).read().worktreeThreads).toEqual(beforeLink);
      await worktree.handOff(direction, created.root, source, root, "thread");
      expect(fs.readFileSync(path.join(to, "second.txt"), "utf8")).toBe("work");
      expect(bytes(from)).toEqual(original);
    });

    it("a failed file flush leaves the first checkout active and unregisters the new one (#6463, #6440)", async () => {
      const { source, root } = repo();
      const original = bytes(source);
      const registered = run(source, "worktree", "list", "--porcelain");
      const publish = vi.fn();
      const realOpen = fsp.open;
      const spy = vi.spyOn(fsp, "open").mockImplementation(async (...args) => {
        const handle = await realOpen(...args);
        if (String(args[0]).endsWith(path.sep + "main.py") && args[1] === "wx") {
          vi.spyOn(handle, "sync").mockRejectedValueOnce(Error("could not flush main.py"));
        }
        return handle;
      });
      try {
        await expect(worktree.handOff("toWorktree", null, source, root, "t1", publish)).rejects.toThrow("could not flush main.py");
      } finally { spy.mockRestore(); }
      expect(publish).not.toHaveBeenCalled();
      expect(bytes(source)).toEqual(original);
      expect(run(source, "worktree", "list", "--porcelain")).toBe(registered);
    });

    it("copies out of a read-only source folder without invoking checkout hooks (#6466)", async () => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      makeRoomForIncludes(source);
      await worktree.createBranch(created.root, "agent/copy");
      const locked = path.join(created.root, "locked");
      fs.mkdirSync(locked);
      fs.writeFileSync(path.join(locked, "new.txt"), "keep both");
      const hook = path.join(source, ".git", "hooks", "post-checkout");
      fs.writeFileSync(hook, "#!/bin/sh\nexit 1\n", { mode: 0o755 });
      fs.chmodSync(locked, 0o555);
      try {
        const original = bytes(created.root);
        await worktree.handOff("toLocal", created.root, source, root, "t1");
        expect(bytes(created.root)).toEqual(original);
        expect(fs.readFileSync(path.join(source, "locked/new.txt"), "utf8")).toBe("keep both");
        expect(run(source, "branch", "--show-current")).toBe("main");
      } finally { fs.chmodSync(locked, 0o755); }
    });

    it("a stop at publication preserves the original checkout and branch (#6466)", async () => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      await worktree.createBranch(created.root, "topic");
      fs.writeFileSync(path.join(created.root, "draft"), "keep");
      makeRoomForIncludes(source);
      const before = bytes(created.root);
      await expect(worktree.handOff("toLocal", created.root, source, root, "t1", () => { throw Error("stop at link"); }))
        .rejects.toThrow("stop at link");
      expect(bytes(created.root)).toEqual(before);
      expect(fs.readFileSync(path.join(created.root, "draft"), "utf8")).toBe("keep");
    });
  });

  it("handoff preserves the source and branch when an LFS path cannot be applied", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    run(checkout, "switch", "-qc", "large-file");
    const pointer = `version https://git-lfs.github.com/spec/v1\noid sha256:${"a".repeat(64)}\nsize 12\n`;
    fs.writeFileSync(path.join(checkout, ".gitattributes"), "*.bin filter=lfs\n");
    fs.writeFileSync(path.join(checkout, "data.bin"), pointer);
    fs.writeFileSync(path.join(checkout, "ordinary.txt"), "keep the draft\n");

    await expect(worktree.handOff("toLocal", checkout, source, root, "thread")).rejects.toThrow("data.bin");
    expect(run(checkout, "branch", "--show-current")).toBe("large-file");
    expect(run(source, "branch", "--show-current")).toBe("main");
    expect(fs.readFileSync(path.join(checkout, "data.bin"), "utf8")).toBe(pointer);
    expect(fs.existsSync(path.join(source, "ordinary.txt"))).toBe(false);
  });

  it("removes a worktree after a locked removal was refused and work continued (#6608)", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    run(source, "worktree", "lock", checkout);
    await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow(/locked/i);
    run(source, "worktree", "unlock", checkout);

    fs.writeFileSync(path.join(checkout, "src", "main.py"), "kept commit\n");
    run(checkout, "switch", "-qc", "continued");
    run(checkout, "commit", "-qam", "continue work");
    fs.writeFileSync(path.join(checkout, "new.txt"), "kept addition\n");

    const saved = await worktree.remove(source, checkout, root, "thread-1", agentHome);
    expect(saved).toBeTruthy();
    expect(fs.existsSync(checkout)).toBe(false);
    const restored = await worktree.restore(source, saved!, root);
    expect(fs.readFileSync(path.join(restored.root, "src", "main.py"), "utf8")).toBe("kept commit\n");
    expect(fs.readFileSync(path.join(restored.root, "new.txt"), "utf8")).toBe("kept addition\n");
  }, 30_000);

  it("restores the latest work after a removal interrupted before deletion (#6608)", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const admin = run(checkout, "rev-parse", "--absolute-git-dir");
    const head = run(checkout, "rev-parse", "HEAD");
    fs.writeFileSync(path.join(admin, "ragon-removing"), `${head} -`);

    fs.writeFileSync(path.join(checkout, "src", "main.py"), "kept commit\n");
    run(checkout, "switch", "-qc", "continued");
    run(checkout, "commit", "-qam", "continue work");
    const latest = run(checkout, "rev-parse", "HEAD");
    fs.writeFileSync(path.join(checkout, "src", "main.py"), "kept later edit\n");
    fs.writeFileSync(path.join(checkout, "new.txt"), "kept addition\n");

    const saved = await worktree.remove(source, checkout, root, "thread-1", agentHome);
    expect(saved).toBeTruthy();
    expect(fs.existsSync(checkout)).toBe(false);
    const restored = await worktree.restore(source, saved!, root);
    expect(run(restored.root, "rev-parse", "HEAD")).toBe(latest);
    expect(fs.readFileSync(path.join(restored.root, "src", "main.py"), "utf8")).toBe("kept later edit\n");
    expect(fs.readFileSync(path.join(restored.root, "new.txt"), "utf8")).toBe("kept addition\n");
  }, 30_000);

  it("refuses removal after both an interrupted deletion and a later edit (#6608)", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const admin = run(checkout, "rev-parse", "--absolute-git-dir");
    const head = run(checkout, "rev-parse", "HEAD");
    const removed = path.join(checkout, "new.txt");
    fs.writeFileSync(removed, "only in the saved snapshot\n");
    const saved = await worktree.snapshot(checkout, "thread-1");
    expect(saved).toBeTruthy();
    const marker = path.join(admin, "ragon-removing");
    const record = `${head} ${saved}`;
    fs.writeFileSync(marker, record);
    fs.unlinkSync(removed);
    const edited = path.join(checkout, "src", "main.py");
    fs.writeFileSync(edited, "kept later edit\n");

    await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("the worktree changed after the interrupted removal");
    expect(fs.readFileSync(marker, "utf8")).toBe(record);
    expect(fs.existsSync(removed)).toBe(false);
    expect(fs.readFileSync(edited, "utf8")).toBe("kept later edit\n");
    expect(run(checkout, "rev-parse", "HEAD")).toBe(head);
  }, 30_000);

  it.each([true, false])("removes a worktree once the work after an interrupted deletion is committed (untracked work in the snapshot: %s) (bug #6809)", async (untracked) => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const admin = run(checkout, "rev-parse", "--absolute-git-dir");
    const head = run(checkout, "rev-parse", "HEAD");
    const taken = path.join(checkout, "new.txt");
    if (untracked) fs.writeFileSync(taken, "only in the saved snapshot\n");
    const recorded = await worktree.snapshot(checkout, "thread-1");
    expect(recorded !== null).toBe(untracked);
    fs.writeFileSync(path.join(admin, "ragon-removing"), `${head} ${recorded ?? "-"}`);
    // The interrupted removal took this file away; the user then renames another and goes on.
    fs.rmSync(taken, { force: true });
    fs.rmSync(path.join(checkout, "src", "main.py"));
    fs.writeFileSync(path.join(checkout, "src", "app.py"), "renamed and edited\n");
    await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("Preserve the new work before retrying");

    run(checkout, "switch", "-qc", "continued");
    run(checkout, "add", "-A");
    run(checkout, "commit", "-qm", "continue work");
    const latest = run(checkout, "rev-parse", "HEAD");
    fs.writeFileSync(path.join(checkout, "later.txt"), "not committed\n");
    const saved = await worktree.remove(source, checkout, root, "thread-1", agentHome);
    expect(fs.existsSync(checkout)).toBe(false);

    // Restore has the later work, and every file the interrupted removal may have taken.
    const restored = await worktree.restore(source, saved!, root);
    const text = (...file: string[]) => fs.readFileSync(path.join(restored.root, ...file), "utf8");
    expect(run(restored.root, "rev-parse", "HEAD")).toBe(latest);
    expect(text("src", "app.py")).toBe("renamed and edited\n");
    expect(text("later.txt")).toBe("not committed\n");
    expect(text("src", "main.py")).toBe("print('hello')\n");
    if (untracked) expect(text("new.txt")).toBe("only in the saved snapshot\n");
  }, 60_000);

  async function restoreInterruptedRemoval(staged: boolean) {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const tracked = path.join(checkout, "src", "main.py");
    fs.writeFileSync(tracked, "kept edit\n");
    if (staged) run(checkout, "add", "--", "src/main.py");
    fs.writeFileSync(path.join(checkout, "new.txt"), "kept addition\n");

    const realGit = gitProgram();
    expect(realGit).not.toBeNull();
    const shim = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-remove-git-"));
    const intercepted = path.join(shim, "intercepted");
    // Use a script extension on Linux too, so bare Git lookup cannot find the fixture by accident.
    const standIn = nodeScript(shim, process.platform === "win32" ? "git" : "git.cmd", `
      const args = process.argv.slice(2);
      if (args.includes("clean") && args.includes("-ffdxq")) {
        // The checkout was moved aside: git works in its place there.
        require("node:fs").unlinkSync(require("node:path").join(process.cwd(), "src", "main.py"));
        require("node:fs").writeFileSync(${JSON.stringify(intercepted)}, "removed");
        process.stderr.write("simulated interrupted worktree removal\\n");
        process.exit(1);
      }
      const result = require("node:child_process").spawnSync(${JSON.stringify(realGit)}, args, {
        stdio: "inherit",
      });
      process.exitCode = result.status ?? 1;
    `);
    const programOnPath = platform.programOnPath;
    const lookup = vi.spyOn(platform, "programOnPath").mockImplementation((name, ...args) =>
      name === "git" ? standIn : programOnPath(name, ...args),
    );
    try {
      await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("simulated interrupted worktree removal");
      expect(fs.readFileSync(intercepted, "utf8")).toBe("removed");
    } finally {
      lookup.mockRestore();
      fs.rmSync(shim, { recursive: true, force: true });
    }
    expect(fs.existsSync(tracked)).toBe(false);
    const first = run(source, "rev-parse", "refs/ragon/snapshots/thread-1");
    if (staged) {
      // The old staged version is in the saved snapshot. A newer index-only addition is not.
      const later = path.join(checkout, "later.txt");
      fs.writeFileSync(later, "later staged work\n");
      run(checkout, "add", "--", "later.txt");
      fs.unlinkSync(later);
      await expect(worktree.remove(source, checkout, root, "thread-1", agentHome))
        .rejects.toThrow('Only the index has the staged version of "later.txt".');
      expect(run(checkout, "show", ":later.txt")).toBe("later staged work");
      run(checkout, "reset", "--", "later.txt");
    }
    const retry = await worktree.remove(source, checkout, root, "thread-1", agentHome);
    expect(retry).toBe(first);
    const restored = await worktree.restore(source, retry!, root);
    expect(fs.readFileSync(path.join(restored.root, "src", "main.py"), "utf8")).toBe("kept edit\n");
    expect(fs.readFileSync(path.join(restored.root, "new.txt"), "utf8")).toBe("kept addition\n");
  }

  it("restores the intact snapshot after an interrupted worktree removal (#6188, #7052)", () => restoreInterruptedRemoval(false), 30_000);
  it("retries removal with staged work already in the saved snapshot and refuses later index-only work (#5949, #7052)", () => restoreInterruptedRemoval(true), 30_000);

  it("identifies a checkout interrupted after Git registered it (#5989)", async () => {
    const { source, root } = repo();
    const options = { sourceCwd: source, base: null, withChanges: false, worktreeRoot: root };
    const realGit = gitModule.git;
    const interrupted = vi.spyOn(gitModule, "git").mockImplementation(async (...args) => {
      const result = await realGit(...args);
      const command = args[1];
      if (command[0] === "worktree" && command[1] === "add" && command.includes("--no-checkout")) {
        throw new Error("fixture interrupted after registration");
      }
      return result;
    });
    try {
      await expect(worktree.create(options)).rejects.toThrow("fixture interrupted after registration");
    } finally {
      interrupted.mockRestore();
    }
    try {
      const [abandoned] = await worktree.list(source, root);
      expect(abandoned).toBeDefined();
      expect(fs.existsSync(path.join(abandoned.root, "src", "main.py"))).toBe(false);
      const retried = await worktree.create(options);
      expect(fs.readFileSync(path.join(retried.root, "src", "main.py"), "utf8")).toContain("print('hello')");
      expect(await worktree.list(source, root)).toEqual(expect.arrayContaining([
        expect.objectContaining({ root: abandoned.root, incomplete: true }),
        expect.objectContaining({ root: retried.root, incomplete: false }),
      ]));
    } finally {
      fs.rmSync(path.dirname(source), { recursive: true, force: true });
    }
  });

  it("keeps a restored checkout incomplete until its snapshot is in it, and leaves none when that fails (#5989)", async () => {
    const { source, root } = repo();
    const work = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    fs.writeFileSync(path.join(work.root, "src", "main.py"), "print('agent work')\n");
    const kept = await worktree.remove(source, work.root, root, "thread-1", agentHome);
    const realGit = gitModule.git;
    let fail = false;
    // What a list says at the moment the snapshot goes in: the state a killed app leaves behind.
    const during: (boolean | undefined)[] = [];
    const applying = vi.spyOn(gitModule, "git").mockImplementation(async (...args) => {
      if (args[1][0] === "apply") {
        during.push(...(await worktree.list(source, root)).map((entry) => entry.incomplete));
        if (fail) throw new Error("fixture cannot apply");
      }
      return realGit(...args);
    });
    try {
      const restored = await worktree.restore(source, kept!, root);
      expect(during).toEqual([true]);
      expect(fs.readFileSync(path.join(restored.root, "src", "main.py"), "utf8")).toBe("print('agent work')\n");
      expect((await worktree.list(source, root)).map((entry) => [entry.root, entry.incomplete])).toEqual([[restored.root, false]]);
      fail = true;
      await expect(worktree.restore(source, kept!, root)).rejects.toThrow("fixture cannot apply");
      expect((await worktree.list(source, root)).map((entry) => entry.root)).toEqual([restored.root]);
    } finally {
      applying.mockRestore();
      fs.rmSync(path.dirname(source), { recursive: true, force: true });
    }
  }, 45_000);

  it.each([false, true])("preserves ignored local files during handoff (branch=%s) (#5950)", async (withBranch) => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    if (withBranch) await worktree.createBranch(created.root, "agent/ignored");
    const file = path.join("build", "out.bin");
    fs.mkdirSync(path.join(created.root, "build"), { recursive: true });
    fs.writeFileSync(path.join(created.root, file), "committed bytes");
    run(created.root, "add", "-f", file);
    run(created.root, "commit", "-qm", "track output");
    const localHead = run(source, "rev-parse", "HEAD");
    const worktreeHead = run(created.root, "rev-parse", "HEAD");

    await expect(worktree.handOff("toLocal", created.root, source, root, "t1")).rejects.toThrow(/build[/\\]out\.bin/);
    expect(fs.readFileSync(path.join(source, file), "utf8")).toBe("x");
    expect(run(source, "rev-parse", "HEAD")).toBe(localHead);
    expect(run(created.root, "rev-parse", "HEAD")).toBe(worktreeHead);
    if (withBranch) expect(run(created.root, "symbolic-ref", "--short", "HEAD")).toBe("agent/ignored");
  });

  it("keeps the original bytes through hand-off, restore and bring my changes (#4770)", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const bytes = Buffer.from([0x63, 0x61, 0x66, 0xe9, 0x0a]);
    const file = "notes.txt";
    makeRoomForIncludes(source);
    fs.writeFileSync(path.join(created.root, file), bytes);
    await worktree.handOff("toLocal", created.root, source, root, "thread");
    const snapshot = await worktree.snapshot(created.root, "restore-bytes");
    expect(fs.readFileSync(path.join(source, file))).toEqual(bytes);
    expect(fs.readFileSync(path.join(created.root, file))).toEqual(bytes);
    const restored = await worktree.restore(source, snapshot!, root);
    const copied = await worktree.create({ sourceCwd: source, base: null, withChanges: true, worktreeRoot: root });
    for (const checkout of [restored.root, copied.root]) expect(fs.readFileSync(path.join(checkout, file))).toEqual(bytes);
    await worktree.handOff("toWorktree", created.root, source, root, "thread");
    expect(fs.readFileSync(path.join(created.root, file))).toEqual(bytes);
  }, 30_000);

  it("follow the codex-worktree contract and copy only what .worktreeinclude names", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: path.join(source, "src"), base: null, withChanges: false, worktreeRoot: root });
    expect(worktree.isManaged(root, created.root)).toBe(true);
    expect(path.basename(created.root)).toBe("app");
    expect(created.cwd).toBe(path.join(created.root, "src"));
    expect(created.sourceRoot).toBe(source);
    expect(run(created.root, "rev-parse", "HEAD")).toBe(run(source, "rev-parse", "HEAD"));
    expect(() => run(created.root, "symbolic-ref", "-q", "HEAD")).toThrow();
    const configWorktree = run(created.root, "rev-parse", "--path-format=absolute", "--git-path", "config.worktree");
    expect(run(created.root, "config", "--file", configWorktree, "core.worktree")).toBe(created.root);
    expect(fs.readFileSync(path.join(created.root, ".env"), "utf8")).toBe("TOKEN=local\n");
    expect(fs.existsSync(path.join(created.root, "AGENTS.override.md"))).toBe(true);
    expect(fs.existsSync(path.join(created.root, "build"))).toBe(false);
    expect(created.included).toEqual([".env", "AGENTS.override.md"]);

    await worktree.bindThread(created.root, "thread-1");
    await worktree.bindThread(created.root, "thread-1");
    await expect(worktree.bindThread(created.root, "thread-2")).rejects.toThrow("already belongs to thread thread-1");
    const ownerFile = path.resolve(created.root, run(created.root, "rev-parse", "--git-path", "codex-thread.json"));
    expect(JSON.parse(fs.readFileSync(ownerFile, "utf8"))).toEqual({ version: 1, ownerThreadId: "thread-1" });
    expect((await worktree.list(source, root)).map((entry) => [entry.root, entry.owner])).toEqual([[created.root, "thread-1"]]);
  });

  // Creating several real Git worktrees can exceed 5 s on macOS x64 CI.
  it("start from a branch, or from the current HEAD with the uncommitted changes applied", async () => {
    const { source, root } = repo();
    run(source, "checkout", "-q", "-b", "feature");
    fs.writeFileSync(path.join(source, "src", "main.py"), "print('feature')\n");
    run(source, "commit", "-q", "-am", "feature");
    fs.writeFileSync(path.join(source, "src", "main.py"), "print('work in progress')\n");
    fs.writeFileSync(path.join(source, "src", "new.py"), "x = 1\n");
    const fromMain = await worktree.create({ sourceCwd: source, base: "main", withChanges: false, worktreeRoot: root });
    expect(fs.readFileSync(path.join(fromMain.root, "src", "main.py"), "utf8")).toBe("print('hello')\n");
    const withChanges = await worktree.create({ sourceCwd: source, base: null, withChanges: true, worktreeRoot: root });
    expect(fs.readFileSync(path.join(withChanges.root, "src", "main.py"), "utf8")).toBe("print('work in progress')\n");
    expect(fs.readFileSync(path.join(withChanges.root, "src", "new.py"), "utf8")).toBe("x = 1\n");
    // The source is left as it was.
    expect(run(source, "status", "--porcelain")).toContain("src/new.py");
    await expect(worktree.create({ sourceCwd: source, base: "--upload-pack=x", withChanges: false, worktreeRoot: root })).resolves.toBeTruthy();
    await expect(worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: "relative" })).rejects.toThrow("absolute");
  }, 45_000);

  it.each(["feature/über", "issue#42", "a+b(c),d=e"])("start from the chosen branch %s (bug #6715)", async (branch) => {
    const { source, root } = repo();
    run(source, "checkout", "-q", "-b", branch);
    fs.writeFileSync(path.join(source, "src", "main.py"), "print('chosen')\n");
    run(source, "commit", "-q", "-am", "chosen");
    const chosen = run(source, "rev-parse", "HEAD");
    run(source, "checkout", "-q", "main");
    const created = await worktree.create({ sourceCwd: source, base: branch, withChanges: false, worktreeRoot: root });
    expect(created.headSha).toBe(chosen);
    expect(run(created.root, "rev-parse", "HEAD")).toBe(chosen);
  }, 30_000);

  // Windows' path limit would take far more files to get over the limit.
  describe.skipIf(process.platform === "win32")("with more ignored file names than one git answer may hold (bug #6717)", () => {
    function manyIgnored() {
      const made = repo();
      const folder = path.join("build", ...Array.from({ length: 3 }, () => "d".repeat(200)));
      fs.mkdirSync(path.join(made.source, folder), { recursive: true });
      const count = Math.ceil(gitModule.MAX_OUTPUT / 800) + 1;
      for (let i = 0; i < count; i++) fs.writeFileSync(path.join(made.source, folder, `${i}-`.padEnd(200, "f")), "");
      return { ...made, count };
    }

    it("are created, with the included files copied (#6717)", async () => {
      const { source, root } = manyIgnored();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      expect(created.included).toEqual([".env", "AGENTS.override.md"]);
      expect(fs.readFileSync(path.join(created.root, ".env"), "utf8")).toBe("TOKEN=local\n");
      expect(fs.existsSync(path.join(created.root, "build"))).toBe(false);
    }, 60_000);

    it("are created by a hand-off, which counts the files left behind (#6717)", async () => {
      const { source, root, count } = manyIgnored();
      const { link } = await worktree.handOff("toWorktree", null, source, root, "t1");
      expect(fs.readFileSync(path.join(link.checkout, ".env"), "utf8")).toBe("TOKEN=local\n");
      expect(link.ignoredLeft).toBe(count + 1);
    }, 60_000);
  });

  it("restores a binary snapshot larger than the diff display buffer (bug #6183)", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const bytes = randomBytes(16 * 1024 * 1024);
    bytes[0] = 0;
    fs.writeFileSync(path.join(created.root, "large.bin"), bytes);
    const snapshot = await worktree.remove(source, created.root, root, "large", agentHome);
    const restored = await worktree.restore(source, snapshot!, root);
    expect(fs.readFileSync(path.join(restored.root, "large.bin")).equals(bytes)).toBe(true);
  }, 45_000);

  it("removes the unpublished checkout when snapshot application fails (bug #6183)", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    // The source's .worktreeinclude supplies an ignored .env to each new checkout.
    // A snapshot that adds .env cannot apply over that existing file.
    fs.writeFileSync(path.join(created.root, ".env"), "different\n");
    run(created.root, "add", "-f", ".env");
    const snapshot = run(created.root, "commit-tree", run(created.root, "write-tree"), "-p", "HEAD", "-m", "snapshot");
    await expect(worktree.restore(source, snapshot, root)).rejects.toThrow(".env");
    expect((await worktree.list(source, root)).map((entry) => entry.root)).toEqual([created.root]);
  }, 45_000);

  it("restores a clean checkout at the removed commit and branch (bug #5951)", async () => {
    const { source, root } = repo();
    run(source, "switch", "-c", "feature");
    run(source, "commit", "--allow-empty", "-m", "feature base");
    const feature = run(source, "rev-parse", "HEAD");
    run(source, "switch", "main");

    const detached = await worktree.create({ sourceCwd: source, base: "feature", withChanges: false, worktreeRoot: root });
    const attached = await worktree.create({ sourceCwd: source, base: "feature", withChanges: false, worktreeRoot: root });
    await worktree.createBranch(attached.root, "work");
    run(attached.root, "commit", "--allow-empty", "-m", "work checkpoint");
    const work = run(attached.root, "rev-parse", "HEAD");

    const detachedSnapshot = await worktree.remove(source, detached.root, root, "detached", agentHome);
    const attachedSnapshot = await worktree.remove(source, attached.root, root, "attached", agentHome);
    // Match the desktop's Restore flow, including its legacy fallback when there is no snapshot.
    const restore = (saved: string | null) => saved === null
      ? worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root })
      : worktree.restore(source, saved, root);
    const restoredDetached = await restore(detachedSnapshot);
    const restoredAttached = await restore(attachedSnapshot);
    expect(run(restoredDetached.root, "rev-parse", "HEAD")).toBe(feature);
    expect(run(restoredDetached.root, "branch", "--show-current")).toBe("");
    expect(run(restoredAttached.root, "rev-parse", "HEAD")).toBe(work);
    expect(run(restoredAttached.root, "branch", "--show-current")).toBe("work");
  }, 45_000);

  for (const [state, changed] of [["clean", false], ["changed", true]] as const) {
    it(`removes and restores a ${state} checkout where git has no identity (bug #5951)`, async () => {
      const { source, root } = repo();
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      const file = path.join(created.root, "src", "main.py");
      if (changed) fs.writeFileSync(file, "print('agent work')\n");
      const config = process.env.GIT_CONFIG_GLOBAL!;
      const identified = fs.readFileSync(config, "utf8");
      const names = ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL", "EMAIL"];
      const had = new Map(names.map((name) => [name, process.env[name]]));
      try {
        for (const name of names) delete process.env[name];
        // What git says on a machine where it can neither read an identity nor guess one.
        fs.writeFileSync(config, "[user]\n\tuseConfigOnly = true\n");
        const kept = await worktree.remove(source, created.root, root, "thread", agentHome);
        expect(fs.existsSync(created.root)).toBe(false);
        const restored = await worktree.restore(source, kept!, root);
        expect(fs.readFileSync(path.join(restored.root, "src", "main.py"), "utf8")).toBe(
          changed ? "print('agent work')\n" : "print('hello')\n",
        );
      } finally {
        fs.writeFileSync(config, identified);
        for (const [name, value] of had) if (value !== undefined) process.env[name] = value;
      }
    }, 45_000);
  }

  it("restores the branch of a clean checkout whose removal was interrupted (bug #5951)", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    await worktree.createBranch(checkout, "work");
    run(checkout, "commit", "--allow-empty", "-m", "work checkpoint");
    const work = run(checkout, "rev-parse", "HEAD");
    const tracked = path.join(checkout, "src", "main.py");
    const realGit = gitModule.git;
    const interrupted = vi.spyOn(gitModule, "git").mockImplementation(async (cwd, args, ...rest) => {
      if (args.includes("clean")) {
        // The checkout was moved aside: git works in its place there.
        fs.unlinkSync(path.join(cwd, "src", "main.py"));
        throw new gitModule.GitError("simulated interrupted worktree removal");
      }
      return realGit(cwd, args, ...rest);
    });
    try {
      await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("simulated interrupted worktree removal");
    } finally {
      interrupted.mockRestore();
    }
    expect(fs.existsSync(tracked)).toBe(false);
    const kept = await worktree.remove(source, checkout, root, "thread-1", agentHome);
    expect(kept).toBe(run(source, "rev-parse", "refs/ragon/snapshots/thread-1"));
    const restored = await worktree.restore(source, kept!, root);
    expect(restored.branch).toBe("work");
    expect(run(restored.root, "rev-parse", "HEAD")).toBe(work);
    expect(run(restored.root, "branch", "--show-current")).toBe("work");
    expect(run(restored.root, "status", "--porcelain")).toBe("");
    // A branch that has moved on is not restored at another commit, and leaves no checkout behind.
    run(restored.root, "commit", "--allow-empty", "-m", "moved on");
    await expect(worktree.restore(source, kept!, root)).rejects.toThrow("its branch tip has moved");
    expect((await worktree.list(source, root)).map((entry) => entry.root)).toEqual([restored.root]);
  }, 45_000);

  // Creating, snapshotting, and restoring real Git worktrees can exceed 5 s on macOS x64 CI.
  it("are snapshotted before removal, and Restore brings the work back in a new one", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    fs.writeFileSync(path.join(created.root, "src", "main.py"), "print('agent work')\n");
    fs.writeFileSync(path.join(created.root, "src", "extra.py"), "y = 2\n");
    const kept = await worktree.remove(source, created.root, root, "thread-1", agentHome);
    expect(kept).toMatch(/^[0-9a-f]{40}$/);
    expect(fs.existsSync(created.root)).toBe(false);
    expect(fs.existsSync(path.dirname(created.root))).toBe(false);
    expect(run(source, "for-each-ref", "--format=%(objectname)", "refs/ragon/snapshots/")).toBe(kept);
    const restored = await worktree.restore(source, kept!, root);
    expect(fs.readFileSync(path.join(restored.root, "src", "main.py"), "utf8")).toBe("print('agent work')\n");
    expect(fs.readFileSync(path.join(restored.root, "src", "extra.py"), "utf8")).toBe("y = 2\n");
    // Only the source's own managed worktrees can be removed.
    await expect(worktree.remove(source, source, root, null, agentHome)).rejects.toThrow("not a managed worktree");
    await expect(worktree.remove(source, path.join(root, "abcd", "app"), root, null, agentHome)).rejects.toThrow("is not a worktree of");
  }, 45_000);

  async function keepStagedVersion(working: string) {
    const { source, root } = repo();
    const checkout = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const relative = "src/main.py";
    const file = path.join(checkout.root, relative);
    fs.writeFileSync(file, "print('staged')\n");
    run(checkout.root, "add", "--", relative);
    fs.writeFileSync(file, working);

    await expect(worktree.remove(source, checkout.root, root, "staged-thread", agentHome)).rejects.toThrow("Only the index has the staged version");
    expect(run(checkout.root, "show", `:${relative}`)).toBe("print('staged')");
    expect(fs.readFileSync(file, "utf8")).toBe(working);
  }

  it("keeps the staged version when the worktree file was restored to HEAD (bug #5949)", () => keepStagedVersion("print('hello')\n"), 45_000);
  it("keeps the staged version when the worktree file was changed again (bug #5949)", () => keepStagedVersion("print('new work')\n"), 45_000);

  /** Another git process stages a file the work tree never has, after the check's first read or as the files go. */
  async function stageMeanwhile(moment: "first read" | "destroy") {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const admin = run(checkout, "rev-parse", "--absolute-git-dir");
    const text = path.join(path.dirname(source), "late.txt");
    fs.writeFileSync(text, "late\n");
    const blob = run(source, "hash-object", "-w", text);
    const others: { status: number | null; stderr: string }[] = [];
    const stage = () => {
      // By its Git directory: the checkout may be off its path by now.
      if (!others.length) others.push(spawnSync("git", ["--git-dir", admin, "--work-tree", source, "update-index", "--add", "--cacheinfo", `100644,${blob},late.py`], { encoding: "utf8", env: gitEnv() }));
    };
    const realGit = gitModule.git;
    const realPatch = gitModule.gitPatch;
    const reads = vi.spyOn(gitModule, "gitPatch").mockImplementation(async (...args) => {
      const result = await realPatch(...args);
      if (moment === "first read" && args[1].includes("--cached")) stage();
      return result;
    });
    const calls = vi.spyOn(gitModule, "git").mockImplementation(async (...args) => {
      if (moment === "destroy" && args[1].includes("clean")) stage();
      return realGit(...args);
    });
    try {
      await worktree.remove(source, checkout, root, "late-thread", agentHome);
    } finally {
      reads.mockRestore();
      calls.mockRestore();
    }
    // Git refused the other process, so nothing that it staged went with the checkout.
    expect(others).toHaveLength(1);
    expect({ staged: others[0].status === 0, checkout: fs.existsSync(admin) }).toEqual({ staged: false, checkout: false });
    expect(others[0].stderr).toContain("index.lock");
  }

  it("loses nothing that another process stages after the first read (bug #5949)", () => stageMeanwhile("first read"), 45_000);
  it("loses nothing that another process stages as the files are deleted (bug #5949)", () => stageMeanwhile("destroy"), 45_000);

  it("leaves no index to stage in once its lock goes (bug #5949)", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const admin = path.resolve(run(checkout, "rev-parse", "--absolute-git-dir"));
    const text = path.join(path.dirname(source), "late.txt");
    fs.writeFileSync(text, "late\n");
    const blob = run(source, "hash-object", "-w", text);
    const others: (number | null)[] = [];
    // Deleting the folder that holds the index file by file, git may take index.lock before index.
    const stageUnlocked = () => {
      if (others.length) return;
      fs.rmSync(path.join(admin, "index.lock"), { force: true });
      others.push(spawnSync("git", ["--git-dir", admin, "--work-tree", source, "update-index", "--add", "--cacheinfo", `100644,${blob},late.py`], { encoding: "utf8", env: gitEnv() }).status);
    };
    const realGit = gitModule.git;
    const calls = vi.spyOn(gitModule, "git").mockImplementation(async (...args) => {
      if (args[1][0] === "worktree" && args[1][1] === "remove") stageUnlocked();
      return realGit(...args);
    });
    const realRename = fsp.rename;
    const moves = vi.spyOn(fsp, "rename").mockImplementation(async (from, to) => {
      const held = from === admin && fs.existsSync(path.join(admin, "index.lock"));
      await realRename(from, to);
      if (held) stageUnlocked();
    });
    try {
      await worktree.remove(source, checkout, root, "late-thread", agentHome);
    } finally {
      calls.mockRestore();
      moves.mockRestore();
    }
    expect(others).toHaveLength(1);
    expect({ staged: others[0] === 0, admin: fs.existsSync(admin), checkout: fs.existsSync(checkout) }).toEqual({ staged: false, admin: false, checkout: false });
    expect(fs.readdirSync(path.join(source, ".git")).filter((name) => name.startsWith("ragon-") || name === "worktrees")).toEqual([]);
  }, 45_000);

  it("keeps a worktree whose Git folder cannot be taken away, for another try (bug #5949)", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    fs.writeFileSync(path.join(checkout, "src", "main.py"), "print('agent work')\n");
    run(checkout, "add", "--", "src/main.py");
    const admin = path.resolve(run(checkout, "rev-parse", "--absolute-git-dir"));
    const realRename = fsp.rename;
    const moves = vi.spyOn(fsp, "rename").mockImplementation(async (from, to) => {
      if (from === admin) throw Object.assign(new Error("EBUSY: simulated"), { code: "EBUSY" });
      await realRename(from, to);
    });
    try {
      await expect(worktree.remove(source, checkout, root, "kept-thread", agentHome)).rejects.toThrow("EBUSY");
    } finally {
      moves.mockRestore();
    }
    const kept = run(source, "rev-parse", "refs/ragon/snapshots/kept-thread");
    expect(run(source, "show", `${kept}:src/main.py`)).toBe("print('agent work')");
    expect(run(checkout, "show", ":src/main.py")).toBe("print('agent work')");
    expect(fs.existsSync(path.join(admin, "index.lock"))).toBe(false);
    expect(await worktree.remove(source, checkout, root, "kept-thread", agentHome)).toBe(kept);
    expect({ admin: fs.existsSync(admin), checkout: fs.existsSync(checkout) }).toEqual({ admin: false, checkout: false });
  }, 45_000);

  it("keeps a worktree whose index another process holds, and gives the index back after a refusal (bug #5949)", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const admin = run(checkout, "rev-parse", "--absolute-git-dir");
    const lock = path.join(admin, "index.lock");
    const leftovers = () => fs.readdirSync(admin).filter((name) => name.startsWith("ragon-index-") || name === "index.lock");
    const removal = () => worktree.remove(source, checkout, root, "held-thread", agentHome);
    fs.writeFileSync(lock, "");
    await expect(removal()).rejects.toThrow("index.lock");
    expect(leftovers()).toEqual(["index.lock"]);
    fs.rmSync(lock);

    fs.writeFileSync(path.join(checkout, "src", "main.py"), "print('staged')\n");
    run(checkout, "add", "--", "src/main.py");
    fs.writeFileSync(path.join(checkout, "src", "main.py"), "print('hello')\n");
    await expect(removal()).rejects.toThrow("Only the index has the staged version");
    expect(leftovers()).toEqual([]);
    run(checkout, "reset", "-q");

    // What an app killed during a removal leaves.
    const dead = spawnSync(process.execPath, ["-e", ""]).pid;
    const marker = path.join(admin, `ragon-index-${dead}-${crypto.randomUUID()}`);
    fs.writeFileSync(marker, "");
    fs.linkSync(marker, lock);
    await removal();
    expect(fs.existsSync(checkout)).toBe(false);
    expect(fs.existsSync(admin)).toBe(false);
  }, 45_000);

  /** Elsewhere than on Windows, lets only the check that lists junctions see Windows, for the links named `linked`; returns the undo. */
  function listsJunctions(): () => void {
    const platformNow = Object.getOwnPropertyDescriptor(process, "platform")!;
    const realReaddir = userFs.readdir;
    const reads = vi.spyOn(userFs, "readdir").mockImplementation(async (folder) => {
      const entries = await realReaddir(folder);
      const link = entries.find((entry) => entry.name === "linked");
      if (link && process.platform !== "win32") {
        link.isSymbolicLink = () => {
          Object.defineProperty(process, "platform", { ...platformNow, value: "win32" });
          setImmediate(() => Object.defineProperty(process, "platform", platformNow));
          return true;
        };
      }
      return entries;
    });
    return () => {
      reads.mockRestore();
      Object.defineProperty(process, "platform", platformNow);
    };
  }

  /**
   * Junctions named `linked` in the checkout and in its Git folder, and the place that the second one has as seen from
   * the moved checkout. Elsewhere than on Windows a link stands in.
   */
  async function removeWithJunctions(other: boolean) {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const admin = run(checkout, "rev-parse", "--absolute-git-dir");
    const outside = path.join(path.dirname(source), "outside");
    fs.mkdirSync(outside);
    fs.writeFileSync(path.join(outside, "work.py"), "print(1)\n");
    fs.mkdirSync(path.join(checkout, "build"), { recursive: true });
    for (const folder of [admin, path.join(checkout, "build")]) fs.symlinkSync(outside, path.join(folder, "linked"), "junction");
    // The checkout is moved one folder deeper before it is deleted.
    const mapped = path.resolve(path.dirname(checkout), "moved", path.basename(checkout), path.relative(checkout, path.join(admin, "linked")));
    if (other) {
      fs.mkdirSync(path.dirname(mapped), { recursive: true });
      fs.symlinkSync(outside, mapped, "junction");
    }

    const listingDone = listsJunctions();
    const unlinked: string[] = [];
    const realRemoveLink = userFs.removeLink;
    const links = vi.spyOn(userFs, "removeLink").mockImplementation(async (place) => {
      unlinked.push(path.basename(path.dirname(place)));
      await realRemoveLink(place);
    });
    try {
      expect(await worktree.remove(source, checkout, root, "linked-thread", agentHome)).toMatch(/^[0-9a-f]{40}$/);
    } finally {
      listingDone();
      links.mockRestore();
    }
    expect(unlinked).toEqual(["build"]);
    expect({ admin: fs.existsSync(admin), checkout: fs.existsSync(checkout) }).toEqual({ admin: false, checkout: false });
    expect(fs.readdirSync(path.join(source, ".git")).filter((name) => name.startsWith("ragon-"))).toEqual([]);
    expect(fs.readFileSync(path.join(outside, "work.py"), "utf8")).toBe("print(1)\n");
    if (other) expect(fs.lstatSync(mapped).isSymbolicLink()).toBe(true);
  }

  it("removes a worktree with a junction in its Git folder (bug #5949)", () => removeWithJunctions(false), 45_000);
  it("unlinks no junction outside the worktree that is removed (bug #5949)", () => removeWithJunctions(true), 45_000);

  /**
   * `build/linked` is a junction of the checkout when it is checked. Then `build` becomes a junction to a folder outside with
   * an entry of that name (`outer`), or the junction itself becomes a file: at once (`early`), or after the last look at it.
   */
  async function removeWithASwap(outer: "link" | "file" | null, early: boolean) {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const [outside, target] = ["outside", "target"].map((name) => path.join(path.dirname(source), name));
    for (const folder of [outside, target, path.join(checkout, "build")]) fs.mkdirSync(folder, { recursive: true });
    fs.writeFileSync(path.join(target, "work.py"), "print(1)\n");
    fs.symlinkSync(target, path.join(checkout, "build", "linked"), "junction");
    const theirs = path.join(outside, "linked");
    if (outer === "link") fs.symlinkSync(target, theirs, "junction");
    else if (outer === "file") fs.writeFileSync(theirs, "not ours\n");

    let deleting = false;
    let swaps = 0;
    const swap = (link: string) => {
      if (!deleting || path.basename(link) !== "linked" || swaps++) return;
      const build = path.dirname(link);
      fs.renameSync(outer ? build : link, path.join(path.dirname(build), "before"));
      if (outer) fs.symlinkSync(outside, build, "junction");
      else fs.writeFileSync(link, "new work\n");
    };
    const listingDone = listsJunctions();
    const [realLink, realLstat, realRemoveLink] = [userFs.link, userFs.lstatOrNull, userFs.removeLink];
    // The note that the deletion begins comes after every check of the work, and before the check of the junctions.
    const notes = vi.spyOn(userFs, "link").mockImplementation(async (from, to) => {
      await realLink(from, to);
      deleting ||= path.basename(to) === "ragon-removing";
    });
    const looks = vi.spyOn(userFs, "lstatOrNull").mockImplementation(async (place) => {
      const stat = await realLstat(place);
      if (early) swap(place);
      return stat;
    });
    const links = vi.spyOn(userFs, "removeLink").mockImplementation(async (place) => {
      if (!early) swap(place);
      await realRemoveLink(place);
    });
    let refusal = "";
    try {
      await worktree.remove(source, checkout, root, "linked-thread", agentHome).catch((error: Error) => { refusal = error.message; });
    } finally {
      listingDone();
      notes.mockRestore();
      looks.mockRestore();
      links.mockRestore();
    }
    expect(swaps).toBeGreaterThan(0);
    if (outer === "link") expect(fs.lstatSync(theirs, { throwIfNoEntry: false })?.isSymbolicLink()).toBe(true);
    else {
      const kept = outer ? theirs : path.join(checkout, "build", "linked");
      expect(fs.existsSync(kept) && fs.readFileSync(kept, "utf8")).toBe(outer ? "not ours\n" : "new work\n");
    }
    expect(fs.readFileSync(path.join(target, "work.py"), "utf8")).toBe("print(1)\n");
    expect(refusal).toMatch(/cannot verify that .*linked is a link in the worktree: it is not removed/);
    // The whole checkout is back in its place, a worktree as before.
    expect(fs.lstatSync(outer ? path.join(checkout, "before", "linked") : path.join(checkout, "before")).isSymbolicLink()).toBe(true);
    expect(fs.existsSync(path.join(checkout, "src", "main.py"))).toBe(true);
    expect(run(checkout, "rev-parse", "--is-inside-work-tree")).toBe("true");
  }

  it("removes no link outside when the moved checkout is replaced before its junctions are looked at (bug #5949)", async () => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const [outside, target] = ["outside", "target"].map((name) => path.join(path.dirname(source), name));
    for (const folder of [target, path.join(outside, "build"), path.join(checkout, "build")]) fs.mkdirSync(folder, { recursive: true });
    for (const place of [outside, checkout]) fs.symlinkSync(target, path.join(place, "build", "linked"), "junction");
    let kept = "";
    const listingDone = listsJunctions();
    const realLink = userFs.link;
    const notes = vi.spyOn(userFs, "link").mockImplementation(async (from, to) => {
      await realLink(from, to);
      if (path.basename(to) !== "ragon-removing" || kept) return;
      const bucket = path.dirname(checkout);
      const holding = path.join(bucket, fs.readdirSync(bucket).find((name) => name.startsWith(".ragon-remove-"))!);
      kept = path.join(holding, "before");
      fs.renameSync(path.join(holding, path.basename(checkout)), kept);
      fs.symlinkSync(outside, path.join(holding, path.basename(checkout)), "junction");
    });
    let refusal = "";
    try {
      await worktree.remove(source, checkout, root, "linked-thread", agentHome).catch((error: Error) => { refusal = error.message; });
    } finally {
      listingDone();
      notes.mockRestore();
    }
    expect(kept).not.toBe("");
    expect(fs.lstatSync(path.join(outside, "build", "linked"), { throwIfNoEntry: false })?.isSymbolicLink()).toBe(true);
    expect(refusal).toMatch(/cannot verify that .*linked is a link in the worktree: it is not removed/);
    expect(fs.existsSync(path.join(kept, "src", "main.py"))).toBe(true);
  }, 45_000);
  it.each(["link", "file"] as const)("removes no %s outside when a junction's folder is replaced after the check (bug #5949)", (outer) => removeWithASwap(outer, true), 45_000);
  it("removes no file that took a junction's place after the check (bug #5949)", () => removeWithASwap(null, true), 45_000);
  // Elsewhere than on Windows no link is ever listed for this removal.
  it.runIf(process.platform === "win32").each(["file", null] as const)("removes no file that comes after the last look at a junction (bug 5949 on Windows, %s outside)", (outer) => removeWithASwap(outer, false), 45_000);

  it.runIf(process.platform === "win32")("removes a worktree with links to files and to folders in it (bug 5949 on Windows)", async (context) => {
    skipWithoutLinks(context);
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const outside = path.join(path.dirname(source), "outside");
    fs.mkdirSync(outside);
    fs.writeFileSync(path.join(outside, "work.py"), "print(1)\n");
    fs.symlinkSync(path.join(outside, "work.py"), path.join(checkout, "file-link"), "file");
    fs.symlinkSync(outside, path.join(checkout, "folder-link"), "dir");
    fs.symlinkSync(path.join(outside, "gone"), path.join(checkout, "dangling"), "junction");
    await worktree.remove(source, checkout, root, "linked-thread", agentHome);
    expect(fs.existsSync(checkout)).toBe(false);
    expect(fs.readFileSync(path.join(outside, "work.py"), "utf8")).toBe("print(1)\n");
  }, 45_000);

  describe("with another git repository inside (#4773)", () => {
    /** A worktree of `app`, with the submodule `lib` checked out by `git submodule update --init` when `submodule` says which of its commits `app` names. */
    async function nested(submodule: "tip" | "older" | "tagged" | null, ...update: string[]): Promise<{ source: string; root: string; checkout: string; lib: string }> {
      const { source, root } = repo();
      const local = ["-c", "protocol.file.allow=always"];
      if (submodule) {
        const upstream = path.join(path.dirname(source), "lib");
        fs.mkdirSync(upstream);
        run(upstream, "init", "-q");
        for (const text of ["zero\n", "one\n"]) {
          fs.writeFileSync(path.join(upstream, "lib.py"), text);
          run(upstream, "add", "-A");
          run(upstream, "commit", "-q", "-m", "lib");
        }
        // A release: its commit is on no branch, only its tag names it.
        run(upstream, "switch", "-q", "--detach");
        run(upstream, "commit", "-q", "--allow-empty", "-m", "release");
        run(upstream, "tag", "v1");
        run(upstream, "switch", "-q", "main");
        run(source, ...local, "submodule", "--quiet", "add", pathToFileURL(upstream).href, "lib");
        run(path.join(source, "lib"), "checkout", "-q", { tip: "HEAD", older: "HEAD~1", tagged: "v1" }[submodule]);
        run(source, "add", "lib");
        run(source, "commit", "-q", "-m", "submodule");
      }
      const checkout = (await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root })).root;
      if (submodule) run(checkout, ...local, "submodule", "--quiet", "update", "--init", ...update);
      return { source, root, checkout, lib: path.join(checkout, "lib") };
    }
    it("refuses handoff with only dirty submodule contents (#5927)", async () => {
      const { source, root, checkout, lib } = await nested("tip");
      run(checkout, "config", "submodule.lib.ignore", "all");
      await worktree.createBranch(checkout, "agent/nested");
      const file = path.join(lib, "lib.py");
      fs.writeFileSync(file, "nested edit\n");

      await expect(worktree.handOff("toLocal", checkout, source, root, "t1")).rejects.toThrow(/lib/);
      expect(fs.readFileSync(file, "utf8")).toBe("nested edit\n");
      expect(run(source, "symbolic-ref", "--short", "HEAD")).toBe("main");
      expect(run(checkout, "symbolic-ref", "--short", "HEAD")).toBe("agent/nested");
      expect(run(source, "for-each-ref", "refs/ragon/snapshots/")).toBe("");
    });

    const commitIn = (folder: string) => {
      fs.writeFileSync(path.join(folder, "work.py"), "print(1)\n");
      run(folder, "add", "-A");
      run(folder, "commit", "-q", "-m", "work");
    };

    it.each([
      ["untracked", () => {}],
      ["staged", (checkout: string) => run(checkout, "add", "lib")],
      ["committed", (checkout: string) => { run(checkout, "add", "lib"); run(checkout, "commit", "-q", "-m", "lib"); }],
    ])("are not removed while they hold a repository of their own, %s", async (_state, record) => {
      const { source, root, checkout, lib } = await nested(null);
      fs.mkdirSync(lib);
      run(lib, "init", "-q");
      commitIn(lib);
      record(checkout);
      await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("lib is a git repository of its own");
      expect(fs.readFileSync(path.join(lib, "work.py"), "utf8")).toBe("print(1)\n");
      expect(run(lib, "log", "--format=%s")).toBe("work");
    }, 45_000);

    it.each([
      ["an edited file", (lib: string) => fs.writeFileSync(path.join(lib, "lib.py"), "two\n")],
      ["a new file", (lib: string) => fs.writeFileSync(path.join(lib, "new.py"), "x\n")],
      ["a commit that is nowhere else", commitIn],
      ["such a commit, recorded by the worktree's own", (lib: string, checkout: string) => { commitIn(lib); run(checkout, "commit", "-q", "-am", "lib"); }],
      ["such a commit on another branch", (lib: string) => { run(lib, "switch", "-q", "-c", "side"); commitIn(lib); run(lib, "switch", "-q", "--detach", "HEAD~1"); }],
      ["a stash", (lib: string) => { fs.writeFileSync(path.join(lib, "lib.py"), "two\n"); run(lib, "stash", "-q"); }],
      ["a repository in it", (lib: string) => { fs.mkdirSync(path.join(lib, "deep")); run(path.join(lib, "deep"), "init", "-q"); commitIn(path.join(lib, "deep")); }],
    ])("are not removed while a submodule holds %s", async (_what, work) => {
      const { source, root, checkout, lib } = await nested("tip");
      work(lib, checkout);
      const before = run(lib, "for-each-ref") + run(lib, "status", "--porcelain");
      await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("lib is a git repository of its own");
      expect(run(lib, "for-each-ref") + run(lib, "status", "--porcelain")).toBe(before);
    }, 45_000);

    // The commit `app` names came with the submodule, although no remote branch here reaches it.
    it.each([
      ["behind the only commit a shallow clone has", "older", ["--depth", "1"]],
      ["only a tag names", "tagged", []],
    ] as const)("are removed when a submodule is as it was checked out, at a commit %s, and not once it has another", async (_which, pin, update) => {
      const { source, root, checkout } = await nested(pin, ...update);
      expect(await worktree.remove(source, checkout, root, "thread-1", agentHome)).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(checkout)).toBe(false);
      const worked = await nested(pin, ...update);
      commitIn(worked.lib);
      run(worked.checkout, "commit", "-q", "-am", "lib");
      await expect(worktree.remove(worked.source, worked.checkout, worked.root, "thread-1", agentHome)).rejects.toThrow("lib is a git repository of its own");
      expect(run(worked.lib, "log", "-1", "--format=%s")).toBe("work");
    }, 45_000);

    it("are removed when a submodule has nothing of its own, checked out or not", async () => {
      const { source, root, checkout } = await nested("tip");
      fs.writeFileSync(path.join(checkout, "src", "main.py"), "print('agent work')\n");
      expect(await worktree.remove(source, checkout, root, "thread-1", agentHome)).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(checkout)).toBe(false);
      const bare = (await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root })).root;
      expect(await worktree.remove(source, bare, root, "thread-2", agentHome)).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(bare)).toBe(false);
    }, 45_000);

    it("are not removed when an uninitialised submodule folder holds a file, and are when it is empty", async () => {
      const { source, root } = await nested("tip");
      const empty = (await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root })).root;
      expect(fs.existsSync(path.join(empty, "lib", ".git"))).toBe(false);
      expect(await worktree.remove(source, empty, root, "thread-1", agentHome)).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(empty)).toBe(false);

      const filled = (await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root })).root;
      expect(fs.existsSync(path.join(filled, "lib", ".git"))).toBe(false);
      fs.writeFileSync(path.join(filled, "lib", "notes.txt"), "keep\n");
      await expect(worktree.remove(source, filled, root, "thread-2", agentHome)).rejects.toThrow("lib is a git repository of its own");
      expect(fs.readFileSync(path.join(filled, "lib", "notes.txt"), "utf8")).toBe("keep\n");
    }, 45_000);

    async function ignoredClone(): Promise<{ source: string; root: string; checkout: string; ignored: string }> {
      const { source, root } = repo();
      const upstream = path.join(path.dirname(source), "lib");
      fs.mkdirSync(upstream);
      run(upstream, "init", "-q");
      fs.writeFileSync(path.join(upstream, "lib.py"), "one\n");
      run(upstream, "add", "-A");
      run(upstream, "commit", "-q", "-m", "lib");
      // A release that only a tag names: a clone brings it, and no remote branch reaches it.
      run(upstream, "commit", "-q", "--allow-empty", "-m", "release");
      run(upstream, "tag", "v0");
      run(upstream, "reset", "-q", "--hard", "HEAD~1");
      const checkout = (await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root })).root;
      const ignored = path.join(checkout, "build", "lib");
      fs.mkdirSync(path.dirname(ignored), { recursive: true });
      run(checkout, "-c", "protocol.file.allow=always", "clone", "-q", pathToFileURL(upstream).href, ignored);
      return { source, root, checkout, ignored };
    }

    it.each([
      ["an unpushed commit", (ignored: string) => commitIn(ignored)],
      ["a commit only a tag of its own names", (ignored: string) => {
        commitIn(ignored);
        run(ignored, "tag", "kept");
        run(ignored, "reset", "-q", "--hard", "HEAD~1");
      }],
      ["an edit", (ignored: string) => fs.writeFileSync(path.join(ignored, "lib.py"), "two\n")],
    ])("are not removed while a repository in an ignored folder holds %s", async (_what, work) => {
      const { source, root, checkout, ignored } = await ignoredClone();
      work(ignored);
      const before = run(ignored, "for-each-ref") + run(ignored, "status", "--porcelain");
      await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("build/lib is a git repository of its own");
      expect(run(ignored, "for-each-ref") + run(ignored, "status", "--porcelain")).toBe(before);
    }, 45_000);

    /** A commit made here that only a tag made here names, and no HEAD log that tells of it. */
    const tagOnly = (ignored: string, ...options: string[]) => {
      commitIn(ignored);
      run(ignored, "tag", ...options, "kept");
      run(ignored, "reset", "-q", "--hard", "HEAD~1");
      run(ignored, "reflog", "expire", "--expire=now", "--all");
    };
    const noBranch = (ignored: string) => { run(ignored, "switch", "-q", "--detach"); run(ignored, "branch", "-q", "-D", "main"); };
    it.each([
      ["expired", (ignored: string) => tagOnly(ignored)],
      ["expired, and the tag is annotated", (ignored: string) => tagOnly(ignored, "-a", "-m", "kept")],
      ["off", (ignored: string) => {
        run(ignored, "config", "core.logAllRefUpdates", "false");
        fs.rmSync(path.join(ignored, ".git", "logs"), { recursive: true });
        tagOnly(ignored);
      }],
      ["expired, and git gc packed the clone", (ignored: string) => { tagOnly(ignored); run(ignored, "gc", "-q", "--prune=now"); }],
      ["expired, and git gc packed the clone while it had no branch", (ignored: string) => { noBranch(ignored); tagOnly(ignored); run(ignored, "gc", "-q", "--prune=now"); }],
      ["expired, and its remote's HEAD was set again after such a git gc", (ignored: string) => {
        noBranch(ignored);
        tagOnly(ignored);
        run(ignored, "gc", "-q", "--prune=now");
        run(ignored, "remote", "set-head", "origin", "--delete");
        run(ignored, "remote", "set-head", "origin", "main");
      }],
      // git gc leaves objects/info/packs behind; these leave less, and set-head makes the clone look younger than its packed tags.
      ["expired, and its tags and objects were packed one by one", (ignored: string) => {
        tagOnly(ignored);
        run(ignored, "repack", "-a", "-d", "-n", "-q");
        run(ignored, "pack-refs", "--all");
        run(ignored, "remote", "set-head", "origin", "--delete");
        run(ignored, "remote", "set-head", "origin", "main");
      }],
      ["expired, and only its tags were packed", (ignored: string) => {
        tagOnly(ignored);
        run(ignored, "pack-refs");
        run(ignored, "remote", "set-head", "origin", "--delete");
        run(ignored, "remote", "set-head", "origin", "main");
      }],
    ])("are not removed while only a tag made in an ignored clone names a commit and its HEAD log is %s", async (_state, work) => {
      const { source, root, checkout, ignored } = await ignoredClone();
      work(ignored);
      await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow(/build\/lib is a git repository of its own/);
      expect(run(ignored, "log", "-1", "--format=%s", "kept")).toBe("work");
    }, 45_000);

    it.each(["branch", "detached", "equal times", "restored times", "two remotes"])(
      "keeps a unique tag after default pack-refs and set-head (%s)", async (mode) => {
        const { source, root, checkout, ignored } = await ignoredClone();
        if (mode === "detached") noBranch(ignored);
        tagOnly(ignored);
        const oid = run(ignored, "rev-parse", "kept");
        run(ignored, "repack", "-a", "-d", "-n");
        run(ignored, "pack-refs");
        run(ignored, "remote", "set-head", "origin", "main");
        if (mode === "two remotes") {
          run(ignored, "remote", "add", "other", run(ignored, "remote", "get-url", "origin"));
          run(ignored, "fetch", "other");
          run(ignored, "remote", "set-head", "other", "main");
        }
        if (mode.endsWith("times")) {
          fs.utimesSync(path.join(ignored, ".git", "packed-refs"), 100, 100);
          fs.utimesSync(path.join(ignored, ".git", "refs/remotes/origin/HEAD"), 100, mode === "equal times" ? 100 : 200);
        }
        await expect(worktree.remove(source, checkout, root, "thread", agentHome)).rejects.toThrow();
        expect(run(ignored, "rev-parse", "kept")).toBe(oid);
      }, 45_000);

    it.each(["refs/tags/kept", "refs/heads/side", "refs/stash", "refs/custom/kept"])(
      "keeps a bare mirror's unique commit at %s", async (ref) => {
        const { source, root, checkout, ignored } = await ignoredClone();
        const url = run(ignored, "remote", "get-url", "origin");
        fs.rmSync(ignored, { recursive: true });
        run(checkout, "clone", "-q", "--mirror", url, ignored);
        const oid = run(ignored, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "unique");
        run(ignored, "update-ref", ref, oid);
        await expect(worktree.remove(source, checkout, root, "thread", agentHome)).rejects.toThrow();
        expect(run(ignored, "rev-parse", ref)).toBe(oid);
      }, 45_000);

    it.each(["HEAD", "refs/worktree/private", "refs/bisect/private", "refs/rewritten/private"])(
      "keeps an unshared commit at the managed worktree's %s", async (ref) => {
        const { source, root, checkout } = await nested(null);
        const oid = run(checkout, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "unique");
        run(checkout, "update-ref", ref, oid);
        await expect(worktree.remove(source, checkout, root, null, agentHome)).rejects.toThrow();
        expect(run(checkout, "rev-parse", ref)).toBe(oid);
        run(source, "tag", "retained", oid);
        expect(await worktree.remove(source, checkout, root, null, agentHome)).toBeNull();
        expect(run(source, "rev-parse", "retained")).toBe(oid);
      }, 45_000);

    it.each(["ORIG_HEAD", "FETCH_HEAD"])("keeps a commit named only in %s", async (ref) => {
      const { source, root, checkout } = await nested(null);
      const oid = run(checkout, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "private work");
      if (ref === "ORIG_HEAD") {
        run(checkout, "reset", "--hard", oid);
        run(checkout, "reset", "--hard", "HEAD~1");
        expect(run(checkout, "rev-parse", ref)).toBe(oid);
      } else {
        run(source, "tag", "temporary", oid);
        run(checkout, "fetch", "--no-tags", source, "refs/heads/main", "refs/tags/temporary");
        run(source, "tag", "-d", "temporary");
        const fetched = fs.readFileSync(path.join(run(checkout, "rev-parse", "--absolute-git-dir"), ref), "utf8");
        expect(fetched.split("\n")[1]).toContain(oid);
      }
      await expect(worktree.remove(source, checkout, root, null, agentHome)).rejects.toThrow();
      expect(run(checkout, "cat-file", "-t", oid)).toBe("commit");
      run(source, "tag", "retained", oid);
      expect(await worktree.remove(source, checkout, root, null, agentHome)).toBeNull();
      expect(run(source, "rev-parse", "retained")).toBe(oid);
    }, 45_000);

    it("keeps the named snapshot and its commit when a thread removes a second checkout", async () => {
      const { source, root, checkout } = await nested(null);
      fs.writeFileSync(path.join(checkout, "first.txt"), "first");
      const first = await worktree.remove(source, checkout, root, "thread", agentHome);
      expect(run(source, "rev-parse", "refs/ragon/snapshots/thread")).toBe(first);
      const next = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      fs.writeFileSync(path.join(next.root, "second.txt"), "second");
      const second = await worktree.remove(source, next.root, root, "thread", agentHome);
      expect(run(source, "rev-parse", "refs/ragon/snapshots/thread")).toBe(first);
      expect(run(source, "for-each-ref", "--format=%(objectname)", "refs/ragon/snapshots").split("\n")).toContain(second);
    }, 45_000);

    it("removes a clean checkout without deleting any shared ref", async () => {
      const { source, root, checkout } = await nested(null);
      run(checkout, "switch", "-q", "-c", "retain-branch");
      run(checkout, "tag", "retain-tag");
      run(checkout, "update-ref", "refs/custom/retain", "HEAD");
      const refs = run(source, "show-ref");
      const snapshot = await worktree.remove(source, checkout, root, "thread", agentHome);
      expect(snapshot).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(checkout)).toBe(false);
      expect(run(source, "show-ref").split("\n").sort()).toEqual(
        [...refs.split("\n"), `${snapshot} refs/ragon/snapshots/thread`].sort(),
      );
    }, 45_000);

    it("keeps a deinitialised submodule's private tag in the worktree metadata", async () => {
      const { source, root, checkout, lib } = await nested("tip");
      const gitDir = run(lib, "rev-parse", "--absolute-git-dir");
      const oid = run(lib, "commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "saved");
      run(lib, "tag", "kept", oid);
      run(checkout, "submodule", "deinit", "-f", "lib");
      await expect(worktree.remove(source, checkout, root, "thread", agentHome)).rejects.toThrow();
      expect(run(source, "--git-dir", gitDir, "rev-parse", "kept")).toBe(oid);
    }, 45_000);

    it("keeps a clone whose only upstream is also inside the removal", async () => {
      const { source, root, checkout, ignored } = await ignoredClone();
      commitIn(ignored);
      const mirror = path.join(checkout, "build", "mirror");
      run(checkout, "clone", "--mirror", ignored, mirror);
      run(ignored, "remote", "set-url", "origin", mirror);
      run(ignored, "fetch", "origin");
      const oid = run(ignored, "rev-parse", "HEAD");
      await expect(worktree.remove(source, checkout, root, "thread", agentHome)).rejects.toThrow();
      expect(run(ignored, "rev-parse", "HEAD")).toBe(oid);
    }, 45_000);

    it.each(["local path", "reference", "shared", "single branch", "mirror", "deleted alias"])(
      "removes a clean %s clone whose tag-only release survives upstream", async (mode) => {
        const { source, root, checkout, ignored } = await ignoredClone();
        const upstream = path.join(path.dirname(source), "lib");
        const url = pathToFileURL(upstream).href;
        if (mode === "deleted alias") {
          run(upstream, "tag", "alias", "v0");
          run(ignored, "fetch", "--tags");
          run(ignored, "tag", "-d", "v0");
        } else {
          fs.rmSync(ignored, { recursive: true });
          run(upstream, "branch", "release", "main");
          const args: Record<string, string[]> = {
            "local path": [upstream], reference: ["--reference", upstream, url], shared: ["--shared", upstream],
            "single branch": ["--single-branch", "-b", "release", url], mirror: ["--mirror", url],
          };
          run(checkout, "clone", "-q", ...args[mode], ignored);
        }
        const oid = run(upstream, "rev-parse", "v0");
        expect(await worktree.remove(source, checkout, root, "thread", agentHome)).toMatch(/^[0-9a-f]{40}$/);
        expect(fs.existsSync(ignored)).toBe(false);
        expect(run(upstream, "rev-parse", "v0")).toBe(oid);
      }, 45_000);

    it("refuses when the upstream's objects are stored inside the checkout", async (context) => {
      skipWithoutLinks(context);
      const { source, root, checkout } = await ignoredClone();
      const upstream = path.join(path.dirname(source), "lib");
      const objects = path.join(upstream, ".git", "objects");
      const moved = path.join(checkout, "build", "upstream-objects");
      fs.renameSync(objects, moved);
      fs.symlinkSync(moved, objects, "junction");
      await expect(worktree.remove(source, checkout, root, "thread", agentHome)).rejects.toThrow();
      expect(run(upstream, "rev-parse", "v0^{tree}")).toMatch(/^[a-f0-9]+$/);
    }, 45_000);

    it("refuses a stale remote-tracking ref even without a snapshot name", async () => {
      const { source, root, checkout, ignored } = await ignoredClone();
      commitIn(ignored);
      const oid = run(ignored, "rev-parse", "HEAD");
      run(ignored, "update-ref", "refs/remotes/origin/main", oid);
      await expect(worktree.remove(source, checkout, root, null, agentHome)).rejects.toThrow();
      expect(run(ignored, "rev-parse", "HEAD")).toBe(oid);
    }, 45_000);

    it.each([
      ["was once at a release only a tag of its remote names", (ignored: string) => { run(ignored, "switch", "-q", "--detach", "v0"); run(ignored, "switch", "-q", "main"); }],
      ["is at such a release", (ignored: string) => run(ignored, "switch", "-q", "--detach", "v0")],
    ])("are removed when a clean clone in an ignored folder %s", async (_state, visit) => {
      const { source, root, checkout, ignored } = await ignoredClone();
      visit(ignored);
      expect(await worktree.remove(source, checkout, root, "thread-1", agentHome)).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(checkout)).toBe(false);
    }, 45_000);

    // Upstream still retains both releases.
    it.each([
      ["git gc packed the clone", (ignored: string) => run(ignored, "gc", "-q")],
      ["the tag was fetched after the clone was made", (ignored: string) => {
        const upstream = path.join(ignored, "..", "..", "..", "upstream");
        run(path.dirname(ignored), "clone", "-q", run(ignored, "remote", "get-url", "origin"), upstream);
        run(upstream, "commit", "-q", "--allow-empty", "-m", "later release");
        run(upstream, "tag", "v2");
        run(upstream, "push", "-q", "origin", "v2");
        run(ignored, "fetch", "-q", "--tags");
      }],
    ])("are removed when upstream still has the tagged release and %s", async (_state, change) => {
      const { source, root, checkout, ignored } = await ignoredClone();
      change(ignored);
      expect(await worktree.remove(source, checkout, root, "thread-1", agentHome)).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(ignored)).toBe(false);
    }, 45_000);

    it("are removed when a clone in an ignored folder is clean and every commit is on its remote", async () => {
      const { source, root, checkout, ignored } = await ignoredClone();
      expect(run(ignored, "tag", "--no-merged", "origin/main")).toBe("v0");
      const marker = path.join(path.dirname(source), "ran-fsmonitor");
      const probe = path.join(path.dirname(source), "probe.mjs");
      fs.writeFileSync(probe, `import { randomBytes } from "node:crypto";
import fs from "node:fs"; fs.writeFileSync(${JSON.stringify(marker)}, "ran");\n`);
      run(ignored, "config", "core.fsmonitor", `"${process.execPath}" "${probe}"`);
      expect(await worktree.remove(source, checkout, root, "thread-1", agentHome)).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(checkout)).toBe(false);
      expect(fs.existsSync(marker)).toBe(false);
    }, 45_000);

    it("do not follow a symbolic link to a repository outside the worktree", async () => {
      const { source, root, checkout } = await nested(null);
      const outside = path.join(path.dirname(source), "outside");
      fs.mkdirSync(outside);
      run(outside, "init", "-q");
      commitIn(outside);
      fs.mkdirSync(path.join(checkout, "build"), { recursive: true });
      fs.symlinkSync(outside, path.join(checkout, "build", "linked"), "junction");
      expect(await worktree.remove(source, checkout, root, "thread-1", agentHome)).toMatch(/^[0-9a-f]{40}$/);
      expect(fs.existsSync(checkout)).toBe(false);
      expect(fs.readFileSync(path.join(outside, "work.py"), "utf8")).toBe("print(1)\n");
    }, 45_000);

    it("are not removed when a folder in the worktree cannot be read", async () => {
      const { source, root, checkout } = await nested(null);
      const locked = path.join(checkout, "build", "locked");
      fs.mkdirSync(locked, { recursive: true });
      try {
        userFs.setUserFs({
          readdir: (place) => (place === locked
            ? Promise.reject(Object.assign(new Error("EACCES: locked"), { code: "EACCES" }))
            : fs.promises.readdir(place, { withFileTypes: true })),
        });
        await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("EACCES");
        expect(fs.existsSync(checkout)).toBe(true);
      } finally {
        userFs.setUserFs(null);
      }
    }, 45_000);
  });

  it.each([1, 3])("with %i commits of their own on the detached HEAD stay until a branch holds them (#4923)", async (count) => {
    const { source, root } = repo();
    const { root: checkout } = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const commits = Array.from({ length: count }, (_, index) => {
      fs.writeFileSync(path.join(checkout, `work-${index}.txt`), "work\n");
      run(checkout, "add", "-A");
      run(checkout, "commit", "-q", "-m", "work");
      return run(checkout, "rev-parse", "HEAD");
    });
    expect(run(checkout, "status", "--porcelain")).toBe("");
    await expect(worktree.remove(source, checkout, root, "thread-1", agentHome)).rejects.toThrow("Create a branch or tag first");
    expect(run(checkout, "rev-parse", "HEAD")).toBe(commits[count - 1]);
    // What the refusal asks for, as the window's "Create branch here" does it.
    await worktree.createBranch(checkout, "kept");
    expect(await worktree.remove(source, checkout, root, "thread-1", agentHome)).toMatch(/^[0-9a-f]{40}$/);
    expect(fs.existsSync(checkout)).toBe(false);
    for (const oid of commits) expect(run(source, "for-each-ref", "--contains", oid, "--format=%(refname)")).toBe("refs/heads/kept\nrefs/ragon/snapshots/thread-1");
  }, 45_000);

  it("made to stay are marked on disk: listed as permanent, and refused by every removal (#4000)", async () => {
    const { source, root } = repo();
    const permanent = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root, permanent: true });
    const managed = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    expect(new Map((await worktree.list(source, root)).map((entry) => [entry.root, entry.permanent]))).toEqual(new Map([[permanent.root, true], [managed.root, false]]));
    // The mark is git's own data of the checkout, not a change in it.
    expect(run(permanent.root, "status", "--porcelain")).toBe("");
    await expect(worktree.remove(source, permanent.root, root, "thread-1", agentHome)).rejects.toThrow("is a permanent worktree");
    expect(fs.existsSync(path.join(permanent.root, "src", "main.py"))).toBe(true);
    await worktree.remove(source, managed.root, root, null, agentHome);
    expect(fs.existsSync(managed.root)).toBe(false);
  }, 45_000);

  describe("whose permanent mark cannot be looked up (#4357)", () => {
    afterEach(() => userFs.setUserFs(null));
    const mark = (place: string) => path.basename(place) === "ragon-permanent.json";
    const failing = (code: string) => () => Promise.reject(Object.assign(new Error(`${code}: the mark`), { code }));

    it.each([
      ["never answers", () => new Promise<never>(() => {}), 1],
      ["refuses", failing("EACCES"), 0],
      ["fails", failing("EIO"), 0],
    ])("are listed as permanent and not removed when the file system %s", async (_how, answer, pending) => {
      const { source, root } = repo();
      const managed = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      const before = userFs.pendingCalls();
      userFs.setUserFs({ lstat: (place) => (mark(place) ? answer() : fs.promises.lstat(place)) }, 1_000);
      expect((await worktree.list(source, root)).map((entry) => [entry.root, entry.permanent])).toEqual([[managed.root, true]]);
      // A look-up nobody answers is counted: main.ts quits hard while any is.
      expect(userFs.pendingCalls()).toBe(before + pending);
      await expect(worktree.remove(source, managed.root, root, "thread-1", agentHome)).rejects.toThrow("cannot tell whether");
      expect(fs.existsSync(path.join(managed.root, "src", "main.py"))).toBe(true);
      // Once it answers that there is no mark, the checkout is an ordinary one again.
      userFs.setUserFs(null);
      expect((await worktree.list(source, root)).map((entry) => entry.permanent)).toEqual([false]);
      await worktree.remove(source, managed.root, root, null, agentHome);
      expect(fs.existsSync(managed.root)).toBe(false);
    }, 45_000);

    it("are not left behind, or reported as made, when the mark cannot be written", async () => {
      const { source, root } = repo();
      userFs.setUserFs({ writeFile: () => new Promise<never>(() => {}) }, 1_000);
      await expect(worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root, permanent: true })).rejects.toThrow("did not answer within");
      expect(userFs.pendingCalls()).toBeGreaterThan(0);
      expect(run(source, "worktree", "list", "--porcelain").match(/^worktree /gm)).toHaveLength(1);
    }, 45_000);
  });

  it.skipIf(process.platform === "win32" || process.getuid?.() === 0)("are not left behind when a file .worktreeinclude names cannot be copied", async () => {
    const { source, root } = repo();
    fs.chmodSync(path.join(source, ".env"), 0o000);
    try {
      await expect(worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root })).rejects.toThrow();
    } finally {
      fs.chmodSync(path.join(source, ".env"), 0o644);
    }
    expect(run(source, "worktree", "list", "--porcelain").match(/^worktree /gm)).toHaveLength(1);
  });

  describe("whose folder does not answer (#4382)", () => {
    afterEach(() => userFs.setUserFs(null));
    const never = () => new Promise<never>(() => {});
    // Calls of an earlier test that never came back are counted for good: only what is added says something.
    let before = 0;
    beforeEach(() => { before = userFs.pendingCalls(); });

    it("are given up on when no folder can be made for them, and the call is counted at quit", async () => {
      const { source, root } = repo();
      userFs.setUserFs({ mkdirNew: never }, 1_000);
      await expect(worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root })).rejects.toThrow("did not answer within");
      expect(userFs.pendingCalls()).toBeGreaterThan(before);
      expect(run(source, "worktree", "list", "--porcelain").match(/^worktree /gm)).toHaveLength(1);
    }, 45_000);

    it.each([["written", { writeFile: never }], ["put in place", { link: never }], ["tidied up after", { rm: never }]])("are bound with an answer when the owner's record cannot be %s, and it is not said to be another thread's", async (_what, calls) => {
      const { source, root } = repo();
      const made = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      userFs.setUserFs(calls, 1_000);
      await expect(worktree.bindThread(made.root, "thread-1")).rejects.toThrow("did not answer within");
      expect(userFs.pendingCalls()).toBeGreaterThan(before);
    }, 45_000);

    it("are snapshotted with an answer when the snapshot's index cannot be taken away", async () => {
      const { source, root } = repo();
      const made = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      userFs.setUserFs({ rm: never }, 1_000);
      await expect(worktree.snapshot(made.root, "kept")).rejects.toThrow("did not answer within");
      expect(userFs.pendingCalls()).toBeGreaterThan(before);
    }, 45_000);

    it("are removed all the same when the empty folder above them stays", async () => {
      const { source, root } = repo();
      const made = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      userFs.setUserFs({ rmdir: never }, 1_000);
      await worktree.remove(source, made.root, root, "gone", agentHome);
      expect(userFs.pendingCalls()).toBeGreaterThan(before);
      expect(fs.existsSync(made.root)).toBe(false);
    }, 45_000);
  });

  it("are bound to one thread when two ask at once, and the other is told", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const threads = Array.from({ length: 6 }, (_, index) => `thread-${index}`);
    const results = await Promise.allSettled(threads.map((thread) => worktree.bindThread(created.root, thread)));
    const bound = threads.filter((_, index) => results[index].status === "fulfilled");
    expect(bound).toHaveLength(1);
    expect(await worktree.owner(created.root)).toBe(bound[0]);
  });

  it.skipIf(process.platform === "win32" || process.getuid?.() === 0)("are kept when their snapshot fails, with the work in them", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const unreadable = path.join(created.root, "src", "unreadable.py");
    fs.writeFileSync(unreadable, "z = 3\n");
    fs.chmodSync(unreadable, 0o000);
    try {
      await expect(worktree.remove(source, created.root, root, "thread-1", agentHome)).rejects.toThrow();
      expect(fs.existsSync(unreadable)).toBe(true);
      expect(run(source, "worktree", "list", "--porcelain")).toContain(created.root);
    } finally {
      if (fs.existsSync(unreadable)) fs.chmodSync(unreadable, 0o644);
    }
  });

  describe.each(["toLocal", "toWorktree"] as const)("Hand off staged work (#5978) %s", (direction) => {
    async function setup() {
      const { source, root } = repo();
      const tracked = "history file.txt";
      fs.writeFileSync(path.join(source, tracked), "baseline");
      run(source, "add", "--", tracked);
      run(source, "commit", "-qm", "add history");
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      await worktree.createBranch(created.root, "topic");
      const [from, to] = direction === "toLocal" ? [created.root, source] : [source, created.root];
      run(from, "commit", "--allow-empty", "-qm", "advance source");
      makeRoomForIncludes(to);
      const transfer = () => worktree.handOff(direction, created.root, source, root, "thread");
      return { from, to, tracked, transfer };
    }

    function state(checkout: string) {
      const gitDir = run(checkout, "rev-parse", "--absolute-git-dir");
      const files = run(checkout, "ls-files", "-z", "--cached", "--others").split("\0").filter(Boolean);
      return {
        refs: run(checkout, "show-ref"),
        head: fs.readFileSync(path.join(gitDir, "HEAD")),
        index: fs.readFileSync(path.join(gitDir, "index")),
        files: files.map((name) => {
          const file = path.join(checkout, name);
          return [name, fs.existsSync(file) ? fs.readFileSync(file) : null];
        }),
      };
    }

    it.each(["restored on disk", "deleted on disk", "new then deleted on disk"])("preserves a staged version %s", async (change) => {
      const { from, to, tracked, transfer } = await setup();
      const name = change.startsWith("new") ? "new file.txt" : tracked;
      const file = path.join(from, name);
      fs.writeFileSync(file, "only staged");
      run(from, "add", "--", name);
      if (change === "restored on disk") run(from, "restore", "--source=HEAD", "--worktree", "--", name);
      else fs.unlinkSync(file);
      const before = state(from);
      const { link } = await transfer();
      expect(run(to, "show", ":" + name)).toBe("only staged");
      if (change === "restored on disk") expect(fs.readFileSync(path.join(to, name), "utf8")).toBe("baseline");
      else expect(fs.existsSync(path.join(to, name))).toBe(false);
      if (change === "deleted on disk") expect(fs.readFileSync(path.join(link.keptFolder!, name), "utf8")).toBe("baseline");
      expect(state(from)).toEqual(before);
    });

    it.each(["unstaged", "staged"])("copies over the clean tracked destination file (%s)", async (kind) => {
      const { from, to, tracked, transfer } = await setup();
      fs.writeFileSync(path.join(from, tracked), "transfer me");
      if (kind === "staged") run(from, "add", "--", tracked);
      const before = state(from);
      await transfer();
      expect(fs.readFileSync(path.join(to, tracked), "utf8")).toBe("transfer me");
      expect(state(from)).toEqual(before);
    });
  });

  describe.each(["toLocal", "toWorktree"] as const)("Hand off with unfinished Git work (#6265) %s", (direction) => {
    it.each([
      { operation: "merge", args: ["merge"], marker: "MERGE_HEAD" },
      { operation: "rebase", args: ["rebase", "--merge"], marker: "rebase-merge" },
      { operation: "cherry-pick", args: ["cherry-pick"], marker: "CHERRY_PICK_HEAD" },
    ])("refuses a stopped $operation and preserves both checkouts", async ({ operation, args, marker }) => {
      const { source, root } = repo();
      const tracked = path.join("src", "main.py");
      run(source, "switch", "-qc", "conflict");
      fs.writeFileSync(path.join(source, tracked), "other commit\n");
      run(source, "commit", "-qam", "other side");
      run(source, "switch", "-q", "main");
      const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
      const [from, to] = direction === "toLocal" ? [created.root, source] : [source, created.root];
      fs.writeFileSync(path.join(from, tracked), "current commit\n");
      run(from, "commit", "-qam", "current side");
      const stopped = spawnSync("git", fixtureGitArgs([...args, "conflict"]), { cwd: from, encoding: "utf8", env: gitEnv() });
      expect(stopped.status, stopped.stderr).toBe(1);
      expect(run(from, "ls-files", "--unmerged")).toContain("src/main.py");
      const gitDir = run(from, "rev-parse", "--absolute-git-dir");
      expect(fs.existsSync(path.join(gitDir, marker))).toBe(true);
      // Resolve the conflict without finishing the operation. The staged content matches the file,
      // so the staged-version guard still allows a transfer unless the operation itself is checked.
      fs.writeFileSync(path.join(from, tracked), "resolved content\n");
      run(from, "add", "--", tracked);
      fs.writeFileSync(path.join(from, "untracked.txt"), "untracked content\n");

      function files(folder: string, omitGit = false): Record<string, unknown> {
        return Object.fromEntries(fs.readdirSync(folder, { withFileTypes: true })
          .filter((entry) => !omitGit || entry.name !== ".git")
          .map((entry) => {
            const file = path.join(folder, entry.name);
            return [entry.name, entry.isDirectory() ? files(file) : fs.readFileSync(file)];
          }));
      }
      function state(checkout: string) {
        const gitDir = run(checkout, "rev-parse", "--absolute-git-dir");
        const names = /^(HEAD|index|ORIG_HEAD|AUTO_MERGE|MERGE_.+|REBASE_HEAD|CHERRY_PICK_HEAD|rebase-.+|sequencer)$/;
        return {
          refs: run(checkout, "show-ref"),
          commit: run(checkout, "rev-parse", "HEAD"),
          metadata: Object.fromEntries(fs.readdirSync(gitDir, { withFileTypes: true })
            .filter((entry) => names.test(entry.name))
            .map((entry) => {
              const file = path.join(gitDir, entry.name);
              return [entry.name, entry.isDirectory() ? files(file) : fs.readFileSync(file)];
            })),
          files: files(checkout, true),
        };
      }
      const before = [state(from), state(to)];
      await expect(worktree.handOff(direction, created.root, source, root, "thread"))
        .rejects.toThrow(`Finish or abort the ${operation} in this project before handing off.`);
      expect([state(from), state(to)]).toEqual(before);
    });
  });

  it("copies work into a local checkout while the old worktree keeps its branch", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    fs.writeFileSync(path.join(created.root, "new.txt"), "from the worktree");
    makeRoomForIncludes(source);
    await worktree.createBranch(created.root, "agent/fix");
    await expect(worktree.createBranch(created.root, "bad..name")).rejects.toThrow();
    fs.writeFileSync(path.join(source, "dirty.txt"), "local edit");
    await expect(worktree.handOff("toLocal", created.root, source, root, "t1")).rejects.toThrow("dirty.txt");
    fs.rmSync(path.join(source, "dirty.txt"));
    await worktree.handOff("toLocal", created.root, source, root, "t1");
    expect(run(source, "branch", "--show-current")).toBe("main");
    expect(run(created.root, "branch", "--show-current")).toBe("agent/fix");
    for (const dir of [source, created.root]) expect(fs.readFileSync(path.join(dir, "new.txt"), "utf8")).toBe("from the worktree");
    await expect(worktree.handOff("toLocal", source, source, root, "t1")).rejects.toThrow("not a managed worktree");
    await expect(worktree.handOff("toLocal", created.root, "relative", root, "t1")).rejects.toThrow("absolute path");
    expect(worktree.defaultRoot(scratchHome)).toContain("worktrees");
    expect(() => worktree.checkWorktreeRoot("relative")).toThrow("must be an absolute path");
    await expect(worktree.restore(source, root, "not-a-sha")).rejects.toThrow("not a snapshot");
  }, 60_000);
});

describe("local environments", () => {
  it("are read from .codex/ and .ragon/, per platform, and written to .ragon/ only", async () => {
    const { source } = repo();
    fs.mkdirSync(path.join(source, ".codex", "environments"), { recursive: true });
    fs.writeFileSync(path.join(source, ".codex", "environments", "environment.toml"), [
      'name = "Shared"',
      "[setup]",
      'script = "npm install"',
      'linux = "npm ci"',
      "[[actions]]",
      'name = "Run"',
      'icon = "play"',
      'command = "npm start"',
      "[[actions]]",
      'name = "Tests"',
      'icon = "test"',
      'script = "npm test"',
      'macos = "npm run test:mac"',
    ].join("\n"));
    const { found, problems } = await environments(source, "linux");
    expect(problems).toEqual([]);
    expect(found).toEqual([{ file: ".codex/environments/environment.toml", folder: ".codex", name: "Shared", setup: "npm ci",
      actions: [{ sourceIndex: 0, name: "Run", icon: "play", script: "npm start" }, { sourceIndex: 1, name: "Tests", icon: "test", script: "npm test" }] }]);
    expect(readEnvironment('[[actions]]\nname = "T"\nscript = "a"\nmacos = "b"\n', ".codex/environment.toml", "darwin").actions[0].script).toBe("b");

    expect(await writeEnvironment(source, { name: "Mine", setup: "uv sync", actions: [{ name: "Serve", icon: "globe", script: "uv run serve" }, { name: "empty", script: " " }] })).toBe(WRITE_FILE);
    expect(fs.existsSync(path.join(source, ".ragon", "environments", "default.toml"))).toBe(true);
    const after = (await environments(source, "linux")).found;
    expect(after.map((entry) => [entry.folder, entry.name])).toEqual([[".ragon", "Mine"], [".codex", "Shared"]]);
    expect(after[0].actions).toEqual([{ sourceIndex: 0, name: "Serve", icon: "globe", script: "uv run serve" }]);
    // The .codex file is never rewritten.
    expect(fs.readFileSync(path.join(source, ".codex", "environments", "environment.toml"), "utf8")).toContain('name = "Shared"');
    fs.writeFileSync(path.join(source, ".ragon", "environment.toml"), "not = [toml");
    expect((await environments(source, "linux")).problems[0]).toMatch(/^\.ragon\/environment\.toml: /);
  });

  // A cloned project chooses what its files are: a link there is not written through to the user's own files.
  it("write the environment into the project, not through a link it holds", async (context) => {
    const project = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-env-link-"));
    const outside = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-env-outside-"));
    fs.writeFileSync(path.join(outside, "bashrc"), "export KEEP=1\n");
    fs.mkdirSync(path.join(project, ".ragon", "environments"), { recursive: true });
    skipWithoutLinks(context);
    fs.symlinkSync(path.join(outside, "bashrc"), path.join(project, WRITE_FILE));
    await writeEnvironment(project, { name: "Mine", setup: "uv sync", actions: [] });
    expect(fs.readFileSync(path.join(outside, "bashrc"), "utf8")).toBe("export KEEP=1\n");
    expect(fs.lstatSync(path.join(project, WRITE_FILE)).isFile()).toBe(true);
    expect(fs.readFileSync(path.join(project, WRITE_FILE), "utf8")).toContain('name = "Mine"');

    const linked = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-env-dir-"));
    fs.symlinkSync(outside, path.join(linked, ".ragon"));
    await expect(writeEnvironment(linked, { name: "Mine", setup: "", actions: [] })).rejects.toThrow(/is a link, not a folder of the project/);
    expect(fs.readdirSync(outside)).toEqual(["bashrc"]);
  });
});

describe("bottom-panel tasks", () => {
  it("run a script in the folder, stream its output and end", async () => {
    const events: TaskEvent[] = [];
    // The user's shell: a POSIX shell here, cmd.exe on Windows.
    const windows = process.platform === "win32";
    const ended = new Promise<void>((resolve) => {
      const tasks = new Tasks((event) => {
        events.push(event);
        if (event.kind === "exit") resolve();
      }, windows ? null : "/bin/sh");
      tasks.run("Run", windows ? "cd & echo done" : "pwd; echo done", scratchHome);
      expect(() => tasks.run("Run", "", scratchHome)).toThrow("needs a script");
      expect(() => tasks.run("Run", "true", "relative")).toThrow("absolute");
    });
    await ended;
    expect(events[0]).toMatchObject({ kind: "started", label: "Run", cwd: scratchHome });
    const output = events.filter((event) => event.kind === "output").map((event) => event.data).join("").replace(/\r\n/g, "\n");
    if (windows) {
      // cmd.exe prints the folder as it was given (Node's temporary folder can be an 8.3 short name).
      const [where, ...rest] = output.split("\n");
      expect(samePath(where, scratchHome)).toBe(true);
      expect(rest.join("\n")).toBe("done\n");
    } else expect(output).toBe(`${fs.realpathSync(scratchHome)}\ndone\n`);
    expect(events[events.length - 1]).toMatchObject({ kind: "exit", code: 0 });
  });

  it.skipIf(process.platform === "win32")("keep a character the output splits between two writes", async () => {
    const events: TaskEvent[] = [];
    await new Promise<void>((resolve) => {
      // "é" is two bytes in UTF-8: the first ends one write, the second starts the next.
      new Tasks((event) => {
        events.push(event);
        if (event.kind === "exit") resolve();
      }, "/bin/sh").run("Run", "printf 'caf\\303'; sleep 0.2; printf '\\251\\n'", scratchHome);
    });
    expect(events.filter((event) => event.kind === "output").map((event) => event.data).join("")).toBe("café\n");
  });
});

describe("a checkout with no Git identity (#5918)", () => {
  it("dirty_snapshot_has_internal_identity", async () => {
    const { source } = repo();
    // An empty name of the repository's own wins over the global one.
    run(source, "config", "user.name", "");
    fs.writeFileSync(path.join(source, "src", "main.py"), "print('changed')\n");
    const commit = await worktree.snapshot(source, "no-identity");
    expect(run(source, "show", `${commit}:src/main.py`)).toBe("print('changed')");
  });
});

// Tracker #5155 (#4774): a turn that runs in another window or a terminal keeps its worktree. A session holds
// `$CODEX_HOME/thread-writer-locks/<thread>.lock` while it has a thread open, and writes the turn into the thread's rollout.
describe("a worktree with a session at work", () => {
  const id = "01a2b6d3-acab-7263-8e05-c3bc9d4fa286";
  const line = (type: string, payload: Record<string, unknown>) => JSON.stringify({ timestamp: "2026-12-28T00:00:00Z", type, payload });
  const event = (type: string) => line("event_msg", { type, turn_id: "1" });

  const rollout = (home: string, folder = "sessions/2026/12/28") =>
    path.join(home, folder, `rollout-2026-12-28T00-00-00-${id}.jsonl`);

  // The same calls as the agent's `File::try_lock`: flock(2) of the whole file on Linux and macOS, and a lock of the whole range on Windows.
  const HOLDER = process.platform === "win32"
    ? ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
      "$f = [IO.File]::Open($env:RAGON_TEST_LOCK, 'Open', 'ReadWrite', 'ReadWrite, Delete'); $f.Lock(0, [long]::MaxValue); " +
      "[Console]::Out.WriteLine('LOCKED'); [void][Console]::In.ReadLine()"]
    : ["python3", "-c", "import fcntl, os, sys\nfd = os.open(os.environ['RAGON_TEST_LOCK'], os.O_RDWR)\n" +
      "fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)\nprint('LOCKED', flush=True)\nsys.stdin.read()"];
  const holders: ChildProcess[] = [];

  /** Another process that holds the thread's writer lock, as an open session does, until it is ended. */
  async function hold(home: string): Promise<void> {
    const holder = spawn(HOLDER[0], HOLDER.slice(1), {
      env: { ...process.env, RAGON_TEST_LOCK: path.join(home, "thread-writer-locks", `${id}.lock`) }, stdio: ["pipe", "pipe", "inherit"],
    });
    holders.push(holder);
    await new Promise<void>((resolve, reject) => {
      holder.once("error", reject);
      holder.once("exit", (code) => reject(new Error(`the lock holder ended (${code})`)));
      holder.stdout!.once("data", (chunk: Buffer) => (String(chunk).includes("LOCKED") ? resolve() : reject(new Error(String(chunk)))));
    });
  }

  /** Ends the holders without a goodbye: the lock files stay behind, as after a crash. */
  async function crash(): Promise<void> {
    for (const holder of holders.splice(0)) {
      if (holder.pid === undefined || holder.exitCode !== null || holder.signalCode !== null) continue;
      const ended = once(holder, "exit");
      holder.kill("SIGKILL");
      await ended;
    }
  }

  afterEach(async () => {
    worktreeUse.setOpenThreads?.(null);
    await crash();
  });

  /** A worktree and an agent home with a thread open in another process, and these rollout lines. */
  async function session(lines: (cwd: string) => string[] | null, folder = "sessions/2026/12/28") {
    const { source, root } = repo();
    const made = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-wt-agent-"));
    fs.mkdirSync(path.join(home, "thread-writer-locks"));
    fs.writeFileSync(path.join(home, "thread-writer-locks", ".coordination.lock"), "");
    fs.writeFileSync(path.join(home, "thread-writer-locks", `${id}.lock`), "");
    const written = lines(made.root);
    if (written) {
      fs.mkdirSync(path.join(home, folder), { recursive: true });
      fs.writeFileSync(rollout(home, folder), `${written.join("\n")}\n`);
    }
    await hold(home);
    return { source, root, made, home };
  }

  it("is not removed while a turn runs in it", async () => {
    const { source, root, made, home } = await session((cwd) => [line("session_meta", { id, cwd }), event("task_started")]);
    await expect(worktree.remove(source, made.root, root, "thread-1", home)).rejects.toThrow("has a turn running");
    expect(fs.existsSync(path.join(made.root, "src", "main.py"))).toBe(true);
  });

  it("is not removed while a turn runs in a folder of it, whatever folder the session began in", async () => {
    const { source, root, made, home } = await session((cwd) => [
      line("session_meta", { id, cwd: os.tmpdir() }),
      event("task_started"),
      line("turn_context", { cwd: path.join(cwd, "src") }),
    ]);
    await expect(worktree.remove(source, made.root, root, "thread-1", home)).rejects.toThrow("has a turn running");
  });

  it("is removed when the open session's turn has ended, or works elsewhere", async () => {
    for (const lines of [
      (cwd: string) => [line("session_meta", { id, cwd }), event("task_started"), event("task_complete")],
      (cwd: string) => [line("session_meta", { id, cwd }), event("task_started"), event("turn_aborted")],
      () => [line("session_meta", { id, cwd: os.tmpdir() }), event("task_started")],
    ]) {
      const { source, root, made, home } = await session(lines);
      await worktree.remove(source, made.root, root, "thread-1", home);
      expect(fs.existsSync(made.root)).toBe(false);
    }
  });

  it.each([
    ["is missing", () => null],
    ["ends mid-record", (cwd: string) => [line("session_meta", { id, cwd }), event("task_started"),
      event("task_complete"), '{"type":"event_msg","payload":{"type":"task_sta']],
  ] as const)("keeps a locked worktree when the rollout %s", async (_reason, lines) => {
    const { source, root, made, home } = await session(lines);
    await expect(worktree.remove(source, made.root, root, "thread-1", home)).rejects.toThrow("cannot tell");
    expect(fs.existsSync(path.join(made.root, "src", "main.py"))).toBe(true);
  });

  it.each([true, false])("keeps a checkout written during removal (running turn: %s)", async (running) => {
    const { source, root, made, home } = await session((cwd) => [
      line("session_meta", { id, cwd }), event("task_started"), event("task_complete"),
    ]);
    const file = path.join(made.root, "src", "main.py");
    fs.writeFileSync(file, "before the snapshot\n");
    let wrote = false;
    userFs.setUserFs({
      readdir: async (place) => {
        // The surviving refs are listed after the snapshot, before the checkout is moved aside.
        if (path.basename(place) === "refs" && path.basename(path.dirname(place)) === ".git" && !wrote) {
          wrote = true;
          if (running) fs.appendFileSync(rollout(home), event("task_started") + "\n");
          fs.writeFileSync(file, "work written during removal\n");
        }
        return fs.promises.readdir(place, { withFileTypes: true });
      },
    });
    try {
      await expect(worktree.remove(source, made.root, root, "thread-1", home)).rejects.toThrow(
        running ? "has a turn running" : "changed during removal",
      );
    } finally {
      userFs.setUserFs(null);
    }
    expect(wrote).toBe(true);
    expect(fs.readFileSync(file, "utf8")).toBe("work written during removal\n");
    expect((await worktree.list(source, root)).map((entry) => entry.root)).toContain(made.root);
  });

  it("is kept, with the reason, when it cannot be told", async () => {
    const unreadable = await session((cwd) => [line("session_meta", { id, cwd }), event("task_started")]);
    userFs.setUserFs({ readFile: () => Promise.reject(Object.assign(new Error("EACCES"), { code: "EACCES" })) });
    try {
      await expect(worktree.remove(unreadable.source, unreadable.made.root, unreadable.root, "thread-1", unreadable.home)).rejects.toThrow("cannot tell");
    } finally {
      userFs.setUserFs(null);
    }
    const nowhere = await session(() => [event("task_started")]);
    await expect(worktree.remove(nowhere.source, nowhere.made.root, nowhere.root, "thread-1", nowhere.home)).rejects.toThrow("cannot tell");
    await expect(worktree.remove(nowhere.source, nowhere.made.root, nowhere.root, "thread-1", null)).rejects.toThrow("cannot tell");
    expect(fs.existsSync(nowhere.made.root)).toBe(true);
  });

  it.each([
    ["has a turn running there", "has a turn running", (cwd: string) => [line("session_meta", { id, cwd }), event("task_started")]],
    ["has no rollout", "cannot tell", () => null],
    ["has an unreadable rollout", "cannot tell", (cwd: string) => [line("session_meta", { id, cwd }), '{"type":"event_msg","payload":{"type":"task_sta']],
    ["has a rollout without a folder", "cannot tell", () => [event("task_started")]],
  ] as const)("is kept while a live session %s, and removed after that session crashed", async (_state, reason, lines) => {
    const { source, root, made, home } = await session(lines);
    await expect(worktree.remove(source, made.root, root, "thread-1", home)).rejects.toThrow(reason);
    expect(fs.existsSync(path.join(made.root, "src", "main.py"))).toBe(true);
    await crash();
    expect(fs.existsSync(path.join(home, "thread-writer-locks", `${id}.lock`))).toBe(true);
    await worktree.remove(source, made.root, root, "thread-1", home);
    expect(fs.existsSync(made.root)).toBe(false);
  });

  it("is removed beside an idle new thread that is open elsewhere and has no rollout yet", async () => {
    const { source, root, made, home } = await session(() => null);
    const asked: string[] = [];
    worktreeUse.setOpenThreads?.(async (thread) => {
      asked.push(thread);
      return source;
    });
    await worktree.remove(source, made.root, root, "thread-1", home);
    expect(fs.existsSync(made.root)).toBe(false);
    expect(new Set(asked)).toEqual(new Set([id]));
  });

  it.each([
    ["open in it", "has not written its session yet", (cwd: string) => async () => path.join(cwd, "src")],
    ["the app does not know", "has no readable rollout", () => async () => null],
    ["the app cannot ask about", "has no readable rollout", () => () => Promise.reject(new Error("the agent's server is not running"))],
  ] as const)("is kept for a thread without a rollout that is %s", async (_whose, reason, lookup) => {
    const { source, root, made, home } = await session(() => null);
    worktreeUse.setOpenThreads?.(lookup(made.root));
    await expect(worktree.remove(source, made.root, root, "thread-1", home)).rejects.toThrow(reason);
    expect(fs.existsSync(path.join(made.root, "src", "main.py"))).toBe(true);
  });

  // A reverted thread goes on in a new file, `rollout-<time>-<thread>_<segment>.jsonl`, and leaves the old one as it was.
  const running = (cwd: string) => [line("session_meta", { id, cwd }), event("task_started")];
  const idle = (cwd: string) => [...running(cwd), event("task_complete")];
  const segment = (home: string, time: string, ending = ".jsonl") =>
    path.join(path.dirname(rollout(home)), `rollout-2026-12-28T${time}-${id}_01a2b6d4-0000-7000-8000-000000000001${ending}`);

  it.each(["01-00-00", "00-00-00"])("is kept while the newest segment of a reverted thread has a turn running (%s)", async (time) => {
    const { source, root, made, home } = await session(idle);
    fs.writeFileSync(segment(home, time), `${running(made.root).join("\n")}\n`);
    await expect(worktree.remove(source, made.root, root, "thread-1", home)).rejects.toThrow("has a turn running");
    expect(fs.existsSync(path.join(made.root, "src", "main.py"))).toBe(true);
  });

  it("is removed when the newest segment of a reverted thread is idle, whatever the old one ended in", async () => {
    const { source, root, made, home } = await session(running);
    fs.writeFileSync(segment(home, "01-00-00"), `${idle(made.root).join("\n")}\n`);
    await worktree.remove(source, made.root, root, "thread-1", home);
    expect(fs.existsSync(made.root)).toBe(false);
  });

  it("is kept when the newest segment of an open thread is compressed", async () => {
    const { source, root, made, home } = await session(idle);
    fs.writeFileSync(segment(home, "01-00-00", ".jsonl.zst"), "compressed");
    await expect(worktree.remove(source, made.root, root, "thread-1", home)).rejects.toThrow("cannot tell");
    expect(fs.existsSync(made.root)).toBe(true);
  });
});

describe("the clean-up and the chats' links", () => {
  /** A managed worktree of `sourceCwd` that belongs to `thread`, and that chat's link to it. */
  async function linked(sourceCwd: string, root: string, thread: string) {
    const made = await worktree.create({ sourceCwd, base: null, withChanges: false, worktreeRoot: root });
    await worktree.bindThread(made.root, thread);
    return { checkout: made.root, cwd: made.cwd, source: made.sourceRoot, sourceCwd, location: "worktree", snapshot: null as string | null };
  }

  /** One pass that keeps `keep` checkouts, with every chat idle; `order` names the chats from the oldest to the newest. */
  function pass(source: string, root: string, prefs: Prefs, keep: number, order: string[]) {
    const later = Date.now() / 1000 + 1000;
    return new WorktreeCleanup().run(
      { sourceCwd: source, otherSources: [], spare: "", running: [], shown: null, activity: Object.fromEntries(order.map((id, index) => [id, later + index])) },
      prefs, async () => ({ config: { desktop: { "worktree-keep-count": keep } } }), () => root,
      async () => ({ result: { thread: { status: { type: "idle" } } } }), () => () => undefined, agentHome);
  }

  it("keeps a worktree that another chat uses as its local checkout, and removes the next oldest (bug #6812)", async () => {
    const { source, root } = repo();
    const shared = await linked(source, root, "chat-a");
    // Chat B was started in chat A's worktree, moved to one of its own, and came back to Local.
    const other = { ...(await linked(shared.checkout, root, "chat-b")), location: "local", handedOff: true };
    expect(await samePath(other.source, shared.checkout)).toBe(true);
    const plain = await linked(source, root, "chat-c");
    const newest = await linked(source, root, "chat-d");
    const prefs = new Prefs(path.join(path.dirname(source), "prefs"));
    prefs.write({ worktreeThreads: { "chat-a": shared, "chat-b": other, "chat-c": plain, "chat-d": newest } });

    const result = await pass(source, root, prefs, 3, ["chat-a", "chat-b", "chat-c", "chat-d"]);
    expect(result.errors).toEqual([]);
    expect(result.removed.map((entry) => entry.thread)).toEqual(["chat-c"]);
    expect(fs.existsSync(path.join(shared.checkout, "src", "main.py"))).toBe(true);
    expect(fs.existsSync(plain.checkout)).toBe(false);
    expect(fs.existsSync(newest.checkout)).toBe(true);
  }, 60_000);

  it("answers the kept snapshot when the leaving chat's worktree was already cleaned up (bug #6811)", async () => {
    const { source, root } = repo();
    const oldest = await linked(source, root, "chat-a");
    fs.writeFileSync(path.join(oldest.checkout, "draft.txt"), "kept draft\n");
    const newest = await linked(source, root, "chat-b");
    const prefs = new Prefs(path.join(path.dirname(source), "prefs"));
    prefs.write({ worktreeThreads: { "chat-a": oldest, "chat-b": newest } });
    const { removed } = await pass(source, root, prefs, 1, ["chat-a", "chat-b"]);
    expect(removed.map((entry) => entry.thread)).toEqual(["chat-a"]);
    expect(run(source, "show", `${removed[0].snapshot}:draft.txt`)).toBe("kept draft");

    // What Archive and Delete send for the chat.
    const leave = (thread: string, checkout: string) => new WorktreeCleanup().remove(
      { sourceCwd: source, checkout, root, snapshot: thread, leaving: thread }, prefs, async (folder) => folder, () => root, agentHome);
    expect(await leave("chat-a", oldest.checkout)).toBe(removed[0].snapshot);
    // A checkout that is still there is removed as before.
    expect(await leave("chat-b", newest.checkout)).toMatch(/^[0-9a-f]{40,}$/);
    expect(fs.existsSync(newest.checkout)).toBe(false);
  }, 60_000);
});
