import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

import { send } from "./handoff";

// The real git runner; `after` is told of each command once git has finished it.
const hook = vi.hoisted(() => ({ after: (_args: string[]) => {} }));
vi.mock("./git", async (original) => {
  const real = await original<typeof import("./git")>();
  return {
    ...real,
    git: async (...call: Parameters<typeof real.git>) => {
      const output = await real.git(...call);
      hook.after(call[1]);
      return output;
    },
  };
});

const cleanup: string[] = [];
afterEach(() => {
  hook.after = () => {};
  for (const root of cleanup.splice(0)) fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});

const run = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });

describe("a handoff beside a linked worktree", () => {
  it.fails("carries its own stash when another worktree stashes right after it (#5937)", async () => {
    const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-handoff-stash-")));
    cleanup.push(root);
    const project = path.join(root, "project");
    const linked = path.join(root, "linked");
    fs.mkdirSync(project);
    run(project, "init", "-q", "-b", "main");
    run(project, "config", "user.name", "Handoff Test");
    run(project, "config", "user.email", "handoff@example.invalid");
    run(project, "config", "core.autocrlf", "false");
    fs.writeFileSync(path.join(project, "code.txt"), "original\n");
    run(project, "add", ".");
    run(project, "commit", "-qm", "Initial project");
    run(project, "remote", "add", "origin", "https://example.invalid/project.git");
    run(project, "worktree", "add", "-q", "-b", "other", linked);
    fs.writeFileSync(path.join(project, "code.txt"), "the chat's change\n");
    fs.writeFileSync(path.join(linked, "code.txt"), "another worktree's change\n");

    const home = path.join(root, "home");
    fs.mkdirSync(path.join(home, "sessions"), { recursive: true });
    fs.writeFileSync(path.join(home, "config.toml"), "[features]\nremote_sessions = true\n");
    const id = randomUUID();
    const history = path.join(home, "sessions", `rollout-2026-01-01T00-00-00-${id}.jsonl`);
    fs.writeFileSync(history, JSON.stringify({ type: "session_meta", payload: { id, cwd: project } }) + "\n");
    const request = async (method: string) => method === "thread/read"
      ? { result: { thread: { id, path: history, cwd: project, ephemeral: false, status: { type: "idle" }, turns: [] } } }
      : { result: {} };

    let raced = 0;
    hook.after = (args) => {
      if (args[0] === "stash" && args[1] === "push" && !raced++) run(linked, "stash", "push", "-q", "--message", "somebody else's");
    };
    const file = path.join(root, "chat.ragon-handoff");
    await send(home, request, id, project, file);

    expect(raced).toBe(1);
    const { stash } = JSON.parse(fs.readFileSync(file, "utf8")) as { stash: string };
    expect(run(project, "show", `${stash}:code.txt`)).toBe("the chat's change\n");
  });
});
