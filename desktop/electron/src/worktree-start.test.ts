// New chats in new worktrees whose start was cut off (worktree-start.ts, tracker #6463), on a real repository.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { gitEnv } from "./git";
import { bindThread, list, owner, startRecord } from "./worktree";
import { WorktreeStarts } from "./worktree-start";

let dir: string;
let repo: string;
let root: string;
const git = (...args: string[]) =>
  execFileSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", ...args], { cwd: repo, encoding: "utf8", env: gitEnv() });
const page = { isDestroyed: () => false };
const options = () => ({ sourceCwd: repo, base: null, withChanges: false, worktreeRoot: root });

beforeEach(() => {
  dir = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-starts-")));
  repo = path.join(dir, "project");
  root = path.join(dir, "worktrees");
  fs.mkdirSync(path.join(repo, "app"), { recursive: true });
  git("init", "-q");
  fs.writeFileSync(path.join(repo, "app", "a.txt"), "alpha\n");
  git("add", ".");
  git("commit", "-q", "-m", "first");
});
afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

describe("starts of new chats in new worktrees", { timeout: 30_000 }, () => {
  it("#6463: a start is listed once it was cut off, and not while it runs", async () => {
    const starts = new WorktreeStarts();
    let closed = false;
    const folder = path.join(repo, "app");
    const made = await starts.create({ ...options(), sourceCwd: folder }, folder, { isDestroyed: () => closed });
    expect(await starts.list(root)).toEqual([]);
    expect(() => starts.resume(made.root, page)).toThrow("A chat is being started in this worktree.");
    const cutOff = { checkout: made.root, cwd: path.join(made.root, "app"), source: repo, sourceCwd: folder, owner: null, incomplete: false };
    expect(await new WorktreeStarts().list(root)).toEqual([cutOff]); // the app was started again
    closed = true;
    expect(await starts.list(root)).toEqual([cutOff]);
    starts.resume(made.root, page);
    expect(await starts.list(root)).toEqual([]);
    await starts.end(made.root, false);
    expect(await starts.list(root)).toEqual([cutOff]);
    await starts.end(made.root, true);
    expect(await starts.list(root)).toEqual([]);
    expect(fs.existsSync(startRecord(made.root))).toBe(false);
    expect(fs.existsSync(path.join(made.root, "app", "a.txt"))).toBe(true);
  });

  it.skipIf(process.platform === "win32")("#6463: the start is on disk before Git makes the checkout", async () => {
    const hook = path.join(repo, ".git", "hooks", "reference-transaction");
    const seen = path.join(dir, "seen");
    fs.mkdirSync(path.dirname(hook), { recursive: true });
    fs.writeFileSync(hook, `#!/bin/sh\ntest -e "${seen}" || ls -A "${root}"/*/ >"${seen}"\n`, { mode: 0o755 });
    const made = await new WorktreeStarts().create(options(), repo, page);
    expect(fs.readFileSync(seen, "utf8")).toContain(path.basename(startRecord(made.root)));
  });

  it("#6463: a checkout that could not be made leaves no start behind", async () => {
    const starts = new WorktreeStarts();
    await expect(starts.create({ ...options(), sourceCwd: fs.mkdirSync(path.join(repo, "untracked"), { recursive: true })! }, repo, page))
      .rejects.toThrow("does not contain the working directory");
    expect(fs.readdirSync(root)).toEqual([]);
    expect(await starts.list(root)).toEqual([]);
    expect(await new WorktreeStarts().list(path.join(dir, "nowhere"))).toEqual([]);
  });

  it("#6463: only an owner named as gone gives way to another chat", async () => {
    const made = await new WorktreeStarts().create(options(), repo, page);
    await bindThread(made.root, "first");
    await expect(bindThread(made.root, "second")).rejects.toThrow("already belongs to thread first");
    await expect(bindThread(made.root, "second", "other")).rejects.toThrow("already belongs to thread first");
    await bindThread(made.root, "second", "first");
    expect(await owner(made.root)).toBe("second");
    expect((await list(repo, root)).map((entry) => entry.owner)).toEqual(["second"]);
  });
});
