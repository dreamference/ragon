// Managed worktrees, hand-off and local environments against scratch repositories (DESKTOP_PARITY
// §2.6): the codex-worktree contract (bucket, detached, core.worktree, owner record), the source's
// changes and `.worktreeinclude`, snapshot before removal and Restore, Create branch here, hand-off
// both ways, environments read from .codex/ and .ragon/ and written to .ragon/ only, and a
// task's output. Each repository lives in a temporary folder with no global git configuration.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";

import { WRITE_FILE, environments, readEnvironment, writeEnvironment } from "./environments";
import { gitEnv } from "./git";
import { samePath } from "./platform";
import { Tasks, type TaskEvent } from "./tasks";
import * as userFs from "./userfs";
import * as worktree from "./worktree";
import { skipWithoutLinks } from "./symlink-support";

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

const run = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8", env: gitEnv() }).trim();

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

describe("managed worktrees", () => {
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

  // Creating, snapshotting, and restoring real Git worktrees can exceed 5 s on macOS x64 CI.
  it("are snapshotted before removal, and Restore brings the work back in a new one", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    fs.writeFileSync(path.join(created.root, "src", "main.py"), "print('agent work')\n");
    fs.writeFileSync(path.join(created.root, "src", "extra.py"), "y = 2\n");
    const kept = await worktree.remove(source, created.root, root, "thread-1");
    expect(kept).toMatch(/^[0-9a-f]{40}$/);
    expect(fs.existsSync(created.root)).toBe(false);
    expect(fs.existsSync(path.dirname(created.root))).toBe(false);
    expect(run(source, "for-each-ref", "--format=%(objectname)", "refs/ragon/snapshots/")).toBe(kept);
    const restored = await worktree.restore(source, kept!, root);
    expect(fs.readFileSync(path.join(restored.root, "src", "main.py"), "utf8")).toBe("print('agent work')\n");
    expect(fs.readFileSync(path.join(restored.root, "src", "extra.py"), "utf8")).toBe("y = 2\n");
    // Only the source's own managed worktrees can be removed.
    await expect(worktree.remove(source, source, root, null)).rejects.toThrow("not a managed worktree");
    await expect(worktree.remove(source, path.join(root, "abcd", "app"), root, null)).rejects.toThrow("is not a worktree of");
  }, 45_000);

  it("made to stay are marked on disk: listed as permanent, and refused by every removal (#4000)", async () => {
    const { source, root } = repo();
    const permanent = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root, permanent: true });
    const managed = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    expect(new Map((await worktree.list(source, root)).map((entry) => [entry.root, entry.permanent]))).toEqual(new Map([[permanent.root, true], [managed.root, false]]));
    // The mark is git's own data of the checkout, not a change in it.
    expect(run(permanent.root, "status", "--porcelain")).toBe("");
    await expect(worktree.remove(source, permanent.root, root, "thread-1")).rejects.toThrow("is a permanent worktree");
    expect(fs.existsSync(path.join(permanent.root, "src", "main.py"))).toBe(true);
    await worktree.remove(source, managed.root, root, null);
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
      await expect(worktree.remove(source, managed.root, root, "thread-1")).rejects.toThrow("cannot tell whether");
      expect(fs.existsSync(path.join(managed.root, "src", "main.py"))).toBe(true);
      // Once it answers that there is no mark, the checkout is an ordinary one again.
      userFs.setUserFs(null);
      expect((await worktree.list(source, root)).map((entry) => entry.permanent)).toEqual([false]);
      await worktree.remove(source, managed.root, root, null);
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
      await expect(worktree.remove(source, created.root, root, "thread-1")).rejects.toThrow();
      expect(fs.existsSync(unreadable)).toBe(true);
      expect(run(source, "worktree", "list", "--porcelain")).toContain(created.root);
    } finally {
      if (fs.existsSync(unreadable)) fs.chmodSync(unreadable, 0o644);
    }
  });

  it("hand a thread's work to the local checkout and back, with its branch", async () => {
    const { source, root } = repo();
    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    fs.writeFileSync(path.join(created.root, "src", "main.py"), "print('from the worktree')\n");
    await worktree.createBranch(created.root, "agent/fix");
    expect(run(created.root, "symbolic-ref", "--short", "HEAD")).toBe("agent/fix");
    await expect(worktree.createBranch(created.root, "bad..name")).rejects.toThrow();

    // To Local: the branch and the change move; the worktree is left clean and detached.
    fs.writeFileSync(path.join(source, "dirty.txt"), "local edit\n");
    await expect(worktree.handOff("toLocal", created.root, source, root, "t1")).rejects.toThrow("the local checkout has uncommitted changes");
    fs.rmSync(path.join(source, "dirty.txt"));
    const toLocal = await worktree.handOff("toLocal", created.root, source, root, "t1");
    expect(toLocal.snapshot).toMatch(/^[0-9a-f]{40}$/);
    expect(run(source, "symbolic-ref", "--short", "HEAD")).toBe("agent/fix");
    expect(fs.readFileSync(path.join(source, "src", "main.py"), "utf8")).toBe("print('from the worktree')\n");
    expect(run(created.root, "status", "--porcelain")).toBe("");
    expect(() => run(created.root, "symbolic-ref", "-q", "HEAD")).toThrow();
    // Ignored files stay where they are.
    expect(fs.existsSync(path.join(created.root, ".env"))).toBe(true);

    // Back to the worktree: the change moves again and the local checkout is clean.
    const back = await worktree.handOff("toWorktree", created.root, source, root, "t1");
    expect(back.snapshot).toMatch(/^[0-9a-f]{40}$/);
    expect(fs.readFileSync(path.join(created.root, "src", "main.py"), "utf8")).toBe("print('from the worktree')\n");
    expect(run(source, "status", "--porcelain")).toBe("");
    await expect(worktree.handOff("toLocal", source, source, root, "t1")).rejects.toThrow("not a managed worktree");
    await expect(worktree.handOff("toLocal", created.root, "relative", root, "t1")).rejects.toThrow("absolute path");
    await expect(worktree.handOff("toWorktree", created.root, source, root, "t1")).rejects.toThrow("the worktree has uncommitted changes");

    expect(worktree.defaultRoot(scratchHome)).toContain("worktrees");
    expect(() => worktree.checkWorktreeRoot("relative")).toThrow("must be an absolute path");
    await expect(worktree.restore(source, root, "not-a-sha")).rejects.toThrow("not a snapshot");
  }, 60_000);

  it("preserves non-UTF-8 text files byte for byte across create withChanges, hand-off both ways, and restore (#4770)", async () => {
    const { source, root } = repo();
    const cp1252Initial = Buffer.concat([Buffer.from("title = ", "ascii"), Buffer.from([0x93, 0x4d, 0xfc, 0x6c, 0x6c, 0x65, 0x72, 0x94, 0x0a])]);
    const cp1252Edited = Buffer.concat([cp1252Initial, Buffer.from("note = ", "ascii"), Buffer.from([0x63, 0x61, 0x66, 0xe9, 0x0a])]);
    const latin1Bytes = Buffer.from([0x63, 0x61, 0x66, 0xe9, 0x20, 0x4d, 0xfc, 0x6c, 0x6c, 0x65, 0x72, 0x0a]);
    const sjisBytes = Buffer.from([0x82, 0xa0, 0x82, 0xa2, 0x0a]);

    const created = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    fs.writeFileSync(path.join(created.root, "cafe.txt"), latin1Bytes);
    fs.writeFileSync(path.join(created.root, "sjis.txt"), sjisBytes);
    await worktree.handOff("toLocal", created.root, source, root, "t-4770");
    expect(fs.existsSync(path.join(created.root, "cafe.txt"))).toBe(false);
    expect(fs.readFileSync(path.join(source, "cafe.txt")).equals(latin1Bytes)).toBe(true);
    expect(fs.readFileSync(path.join(source, "sjis.txt")).equals(sjisBytes)).toBe(true);

    // Also when a committed file already carries non-UTF-8 context lines: create withChanges, handOff both ways, and restore.
    fs.rmSync(path.join(source, "cafe.txt"));
    fs.rmSync(path.join(source, "sjis.txt"));
    fs.writeFileSync(path.join(source, "src", "notes.txt"), cp1252Initial);
    run(source, "add", "src/notes.txt");
    run(source, "commit", "-q", "-m", "non-utf8 tracked");

    const second = await worktree.create({ sourceCwd: source, base: null, withChanges: false, worktreeRoot: root });
    fs.writeFileSync(path.join(source, "src", "notes.txt"), cp1252Edited);
    fs.writeFileSync(path.join(source, "cafe.txt"), latin1Bytes);
    fs.writeFileSync(path.join(source, "sjis.txt"), sjisBytes);

    const brought = await worktree.create({ sourceCwd: source, base: null, withChanges: true, worktreeRoot: root });
    expect(fs.readFileSync(path.join(brought.root, "src", "notes.txt")).equals(cp1252Edited)).toBe(true);
    expect(fs.readFileSync(path.join(brought.root, "cafe.txt")).equals(latin1Bytes)).toBe(true);
    expect(fs.readFileSync(path.join(brought.root, "sjis.txt")).equals(sjisBytes)).toBe(true);

    await worktree.handOff("toWorktree", second.root, source, root, "t-4770");
    expect(run(source, "status", "--porcelain")).toBe("");
    expect(fs.readFileSync(path.join(second.root, "src", "notes.txt")).equals(cp1252Edited)).toBe(true);
    expect(fs.readFileSync(path.join(second.root, "cafe.txt")).equals(latin1Bytes)).toBe(true);
    expect(fs.readFileSync(path.join(second.root, "sjis.txt")).equals(sjisBytes)).toBe(true);

    const kept = await worktree.remove(source, second.root, root, "t-4770");
    const restored = await worktree.restore(source, kept!, root);
    expect(fs.readFileSync(path.join(restored.root, "src", "notes.txt")).equals(cp1252Edited)).toBe(true);
    expect(fs.readFileSync(path.join(restored.root, "cafe.txt")).equals(latin1Bytes)).toBe(true);
    expect(fs.readFileSync(path.join(restored.root, "sjis.txt")).equals(sjisBytes)).toBe(true);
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
      actions: [{ name: "Run", icon: "play", script: "npm start" }, { name: "Tests", icon: "test", script: "npm test" }] }]);
    expect(readEnvironment('[[actions]]\nname = "T"\nscript = "a"\nmacos = "b"\n', ".codex/environment.toml", "darwin").actions[0].script).toBe("b");

    expect(await writeEnvironment(source, { name: "Mine", setup: "uv sync", actions: [{ name: "Serve", icon: "globe", script: "uv run serve" }, { name: "empty", script: " " }] })).toBe(WRITE_FILE);
    expect(fs.existsSync(path.join(source, ".ragon", "environments", "default.toml"))).toBe(true);
    const after = (await environments(source, "linux")).found;
    expect(after.map((entry) => [entry.folder, entry.name])).toEqual([[".ragon", "Mine"], [".codex", "Shared"]]);
    expect(after[0].actions).toEqual([{ name: "Serve", icon: "globe", script: "uv run serve" }]);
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
