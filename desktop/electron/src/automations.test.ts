// Scheduled automations Electron host tests (`desktop/electron/src/automations.ts`,
// `specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§3, 4.1, 4.6, 4.7).

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import {
  AutomationReportPoller,
  handleAutomationsRequest,
  isAllowedNodeIp,
  scheduledTrayUnreadCount,
  unreadAutomationInboxCount,
  type AutomationNotification,
  type LocalRunRecord,
} from "./automations";

const tempDirs: string[] = [];

function makeTempDir(prefix: string): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), `ragon-auto-p4-${prefix}-`));
  tempDirs.push(dir);
  return dir;
}

function gitCmd(cwd: string, args: string[]): string {
  return execFileSync(
    "git",
    ["-c", "user.name=Ragon", "-c", "user.email=ragon@localhost", "-c", "commit.gpgsign=false", ...args],
    { cwd, env: { ...process.env, GIT_CONFIG_NOSYSTEM: "1" }, encoding: "utf8" },
  ).trim();
}

afterEach(() => {
  while (tempDirs.length > 0) {
    const dir = tempDirs.pop()!;
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

describe("node IP allow-list (§4.10)", () => {
  it("allows loopback, RFC1918 LAN, link-local and NetBird CGNAT, and refuses public IPs", () => {
    expect(isAllowedNodeIp("127.0.0.1")).toBe(true);
    expect(isAllowedNodeIp("::1")).toBe(true);
    expect(isAllowedNodeIp("192.168.1.25")).toBe(true);
    expect(isAllowedNodeIp("100.64.0.1")).toBe(true);
    expect(isAllowedNodeIp("8.8.8.8")).toBe(false);
    expect(isAllowedNodeIp("1.1.1.1")).toBe(false);
  });
});

describe("local automations store, apply, diff and discard with snapshot", () => {
  it("creates, edits preserving comments & unknown keys, lists invalid files, and moves deleted items to trash", async () => {
    const root = makeTempDir("crud");
    const codexHome = path.join(root, ".ragon");
    const env = { ...process.env, RAGON_AUTOMATIONS_NODE: "box-a", RAGON_WEB_PORT: "65531" };

    // Invalid RRULE (BYDAY=MON) is refused upfront.
    await expect(
      handleAutomationsRequest({
        codexHome,
        home: root,
        env,
        request: {
          method: "POST",
          path: "/api/automations",
          body: {
            name: "Bad weekday",
            prompt: "Check.",
            rrule: "RRULE:FREQ=WEEKLY;BYDAY=MON;BYHOUR=9;BYMINUTE=0",
            cwds: [],
          },
        },
      }),
    ).rejects.toThrow(/MON/);

    const created = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: {
        method: "POST",
        path: "/api/automations",
        body: {
          id: "daily-check",
          name: "Daily check",
          prompt: "Inspect dependencies.",
          status: "ACTIVE",
          rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/work/app"],
          sidecar: { run_in: "worktree", notify: "findings", placement: "computer" },
        },
      },
    })) as { automation: { id: string; owner: string } };
    expect(created.automation.id).toBe("daily-check");
    expect(created.automation.owner).toBe("box-a");

    // Inject a comment and an unknown upstream key, then PATCH and verify both survive.
    const tomlPath = path.join(codexHome, "automations", "daily-check", "automation.toml");
    const withUnknown = `# Upstream comment\n${fs.readFileSync(tomlPath, "utf8")}future_upstream_key = "kept"\n`;
    fs.writeFileSync(tomlPath, withUnknown, "utf8");

    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: {
        method: "PATCH",
        path: "/api/automations/daily-check",
        body: { status: "PAUSED", name: "Daily check paused" },
      },
    });
    const editedRaw = fs.readFileSync(tomlPath, "utf8");
    expect(editedRaw).toContain("# Upstream comment");
    expect(editedRaw).toContain('future_upstream_key = "kept"');
    expect(editedRaw).toContain('status = "PAUSED"');

    // Add a corrupted automation file on disk and verify GET /api/automations surfaces it as invalid.
    const brokenDir = path.join(codexHome, "automations", "broken-one");
    fs.mkdirSync(brokenDir, { recursive: true });
    fs.writeFileSync(path.join(brokenDir, "automation.toml"), 'version = 1\nid = "broken-one"\nkind = "cron"\nname = "Broken"\nprompt = "x"\nstatus = "ACTIVE"\nrrule = "RRULE:BYHOUR=9"\n', "utf8");

    const listed = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "GET", path: "/api/automations" },
    })) as { automations: { id: string; valid: boolean; validation_error: string | null }[] };
    expect(listed.automations.find((a) => a.id === "broken-one")?.valid).toBe(false);

    // DELETE moves to automations-trash.
    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "DELETE", path: "/api/automations/daily-check" },
    });
    expect(fs.existsSync(tomlPath)).toBe(false);
    expect(fs.readdirSync(path.join(codexHome, "automations-trash")).length).toBe(1);
  });

  it("applies worktree changes uncommitted, refuses conflicts, snapshots on discard and updates unread counts", async () => {
    const root = makeTempDir("git");
    const codexHome = path.join(root, ".ragon");
    const repo = path.join(root, "project");
    fs.mkdirSync(repo, { recursive: true });
    gitCmd(repo, ["init", "-q"]);
    fs.writeFileSync(path.join(repo, "app.ts"), "export const v = 1;\n", "utf8");
    gitCmd(repo, ["add", "-A"]);
    gitCmd(repo, ["commit", "-q", "-m", "init"]);

    const env = { ...process.env, RAGON_AUTOMATIONS_NODE: "box-a", RAGON_WEB_PORT: "65531" };
    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: {
        method: "POST",
        path: "/api/automations",
        body: {
          id: "fix-v",
          name: "Fix v",
          prompt: "Bump v.",
          status: "ACTIVE",
          rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: [repo],
          sidecar: { placement: "computer" },
        },
      },
    });

    const wt = path.join(codexHome, "session-worktrees", "run-100");
    fs.mkdirSync(path.dirname(wt), { recursive: true });
    const branch = "automation/fix-v/run-100";
    gitCmd(repo, ["worktree", "add", "-q", wt, "-b", branch, "HEAD"]);
    fs.writeFileSync(path.join(wt, "app.ts"), "export const v = 2;\n", "utf8");
    fs.writeFileSync(path.join(wt, "added.txt"), "hello\n", "utf8");

    const runDir = path.join(codexHome, "ragon-automations", "fix-v", "runs");
    fs.mkdirSync(runDir, { recursive: true });
    const rec: LocalRunRecord = {
      run_id: "run-100",
      automation_id: "fix-v",
      scheduled_at_ms: 1_796_083_200_000,
      started_at_ms: 1_796_083_201_000,
      ended_at_ms: 1_796_083_205_000,
      state: "done",
      machine: "box-a",
      thread_id: "019a-t100",
      worktree: wt,
      branch,
      diff_stat: "1 file changed\n1 untracked file(s)",
      final_message: "Bumped v to 2.",
      findings: true,
      read: false,
      archived: false,
      pinned: false,
    };
    fs.writeFileSync(path.join(runDir, "run-100.json"), JSON.stringify(rec, null, 2), "utf8");

    expect(unreadAutomationInboxCount(codexHome)).toBe(1);

    // Read diff before apply.
    const diffBefore = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "GET", path: "/api/automations/runs/run-100/diff" },
    })) as { diff: string };
    expect(diffBefore.diff).toContain("+export const v = 2;");
    expect(diffBefore.diff).toContain("+hello");

    // Conflict in repo refuses apply cleanly without modifying files.
    fs.writeFileSync(path.join(repo, "app.ts"), "export const v = 99;\n", "utf8");
    await expect(
      handleAutomationsRequest({
        codexHome,
        home: root,
        env,
        request: { method: "POST", path: "/api/automations/runs/run-100/apply", body: {} },
      }),
    ).rejects.toThrow(/conflict/i);
    expect(fs.existsSync(path.join(repo, "added.txt"))).toBe(false);

    // Clean repo applies uncommitted changes without committing.
    gitCmd(repo, ["checkout", "--", "app.ts"]);
    const applied = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: "/api/automations/runs/run-100/apply", body: {} },
    })) as { applied: boolean };
    expect(applied.applied).toBe(true);
    expect(fs.readFileSync(path.join(repo, "app.ts"), "utf8")).toBe("export const v = 2;\n");
    expect(fs.readFileSync(path.join(repo, "added.txt"), "utf8")).toBe("hello\n");
    expect(gitCmd(repo, ["rev-list", "--count", "HEAD"])).toBe("1");

    // Pin refuses discard; unpin allows discard with snapshot under refs/ragon/snapshots/run-100.
    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: "/api/automations/runs/run-100/pin", body: { value: true } },
    });
    await expect(
      handleAutomationsRequest({
        codexHome,
        home: root,
        env,
        request: { method: "POST", path: "/api/automations/runs/run-100/discard", body: {} },
      }),
    ).rejects.toThrow(/pinned/i);

    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: "/api/automations/runs/run-100/pin", body: { value: false } },
    });
    const discarded = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: "/api/automations/runs/run-100/discard", body: {} },
    })) as { discarded: boolean; snapshot_ref: string; run: LocalRunRecord };
    expect(discarded.discarded).toBe(true);
    expect(discarded.snapshot_ref).toBe("refs/ragon/snapshots/run-100");
    expect(fs.existsSync(wt)).toBe(false);
    expect(gitCmd(repo, ["branch", "--list", branch])).toBe("");
    expect(gitCmd(repo, ["show", "--stat", "refs/ragon/snapshots/run-100"])).toContain("added.txt");

    // Mark read drops unread count to 0.
    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: "/api/automations/runs/run-100/read", body: { value: true } },
    });
    expect(unreadAutomationInboxCount(codexHome)).toBe(0);
  });
});

describe("bridge delivery switch (AU-2)", () => {
  // No process environment and no network: the stand-in transport answers "ragon web is not running".
  const noWeb = async () => ({ handled: false as const });
  const setup = (tag: string) => {
    const root = makeTempDir(tag);
    const codexHome = path.join(root, ".ragon");
    const env: NodeJS.ProcessEnv = { RAGON_AUTOMATIONS_NODE: "box-a" };
    const call = (method: string, p: string, b?: unknown, airgapped = false) =>
      handleAutomationsRequest({
        codexHome, home: root, env, airgapped, webTransport: noWeb, request: { method, path: p, body: b },
      } as never);
    const create = (sidecar: Record<string, unknown>) =>
      call("POST", "/api/automations", {
        id: "daily-check", name: "Daily check", prompt: "Check.", status: "ACTIVE",
        rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0", cwds: ["/work/app"], sidecar: { placement: "computer", ...sidecar },
      });
    const seed = (runId: string, at: number) => {
      const runDir = path.join(codexHome, "ragon-automations", "daily-check", "runs");
      fs.mkdirSync(runDir, { recursive: true });
      fs.writeFileSync(path.join(runDir, `${runId}.json`), JSON.stringify({
        run_id: runId, automation_id: "daily-check", scheduled_at_ms: at, started_at_ms: at, ended_at_ms: at + 1000,
        state: "done", machine: "box-a", thread_id: "t", worktree: null, branch: null, diff_stat: " 2 files changed, 3 insertions(+)",
        final_message: "SECRET-BODY", error: null, findings: true, read: false, archived: false, pinned: false,
      }), "utf8");
    };
    type Item = { run_id: string; text: string; final_message?: unknown };
    type Reply = { reports: Item[]; latest: number; airgapped?: boolean };
    const poll = async (after: number, desktop = false, airgapped = false) =>
      (await call("GET", `/api/automations/reports?after=${after}${desktop ? "&desktop=1" : ""}`, undefined, airgapped)) as Reply;
    return { root, call, create, seed, poll };
  };

  it("is off by default and accepts only a boolean", async () => {
    const t = setup("bridge");
    await expect(t.create({ bridge: "yes" })).rejects.toThrow(/bridge/);
    await t.create({ notify: "always" });
    t.seed("run-1", 1_796_083_200_000);
    expect((await t.poll(0)).reports).toEqual([]);
  });

  it("delivers a finished run once, redacted, across repeated polls, only after opt-in and never at air-gap", async () => {
    const t = setup("bridge-on");
    await t.create({ notify: "always", bridge: true });
    t.seed("run-1", 1_796_083_200_000);
    const first = await t.poll(0);
    expect(first.reports.map((r) => r.run_id)).toEqual(["run-1"]);
    const item = first.reports[0];
    expect(item.text).toBe("**Daily check** (app)\nDone, 2 files changed, findings\nragon://automations/run-1");
    expect(JSON.stringify(first)).not.toContain("SECRET-BODY");
    expect(item.final_message).toBeUndefined();
    // Repeated polls from the returned watermark deliver nothing more.
    expect((await t.poll(first.latest)).reports).toEqual([]);
    expect((await t.poll(first.latest)).reports).toEqual([]);
    // The desktop view of the same run still carries the message.
    expect((await t.poll(0, true)).reports[0].final_message).toBe("SECRET-BODY");
    // At air-gap nothing is delivered, whatever the opt-in.
    const silent = await t.poll(0, false, true);
    expect(silent.reports).toEqual([]);
    expect(silent.airgapped).toBe(true);
  });

  it("does not release results of the period the switch was off when it is turned on (off, poll, on)", async () => {
    const t = setup("bridge-cursor");
    await t.create({ notify: "always" });
    t.seed("old-run", 1_796_083_200_000);
    const off = await t.poll(0);
    expect(off.reports).toEqual([]);
    expect(off.latest).toBe(1_796_083_201_000); // the filtered run advanced the watermark
    await t.call("PATCH", "/api/automations/daily-check", { sidecar: { bridge: true, notify: "always" } });
    t.seed("new-run", 1_796_086_800_000);
    const on = await t.poll(off.latest);
    expect(on.reports.map((r) => r.run_id)).toEqual(["new-run"]);
    expect(JSON.stringify(on)).not.toContain("old-run");
  });
});

describe("run records may only name what Ragon created (apply, discard, diff share one check)", () => {
  async function rig(runId: string) {
    const root = makeTempDir("neg");
    const codexHome = path.join(root, ".ragon");
    const repo = path.join(root, "project");
    fs.mkdirSync(repo, { recursive: true });
    gitCmd(repo, ["init", "-q"]);
    fs.writeFileSync(path.join(repo, "app.ts"), "one\n", "utf8");
    gitCmd(repo, ["add", "-A"]);
    gitCmd(repo, ["commit", "-q", "-m", "init"]);
    const env = { ...process.env, RAGON_AUTOMATIONS_NODE: "box-a", RAGON_WEB_PORT: "65531" };
    const call = (method: "GET" | "POST", p: string, body?: unknown) =>
      handleAutomationsRequest({ codexHome, home: root, env, request: { method, path: p, body } });
    await call("POST", "/api/automations", {
      id: "fix-v", name: "Fix v", prompt: "Bump v.", status: "ACTIVE", rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0", cwds: [repo], sidecar: { placement: "computer" },
    });
    const save = (over: Partial<LocalRunRecord>) => {
      const runDir = path.join(codexHome, "ragon-automations", "fix-v", "runs");
      fs.mkdirSync(runDir, { recursive: true });
      const rec: LocalRunRecord = {
        run_id: runId, automation_id: "fix-v", scheduled_at_ms: 1_796_083_200_000, started_at_ms: 1_796_083_201_000,
        ended_at_ms: 1_796_083_205_000, state: "done", machine: "box-a", thread_id: "t", worktree: null, branch: null,
        diff_stat: "", final_message: "", findings: true, read: false, archived: false, pinned: false, ...over,
      };
      fs.writeFileSync(path.join(runDir, `${runId}.json`), JSON.stringify(rec), "utf8");
    };
    const all = async () => {
      const base = `/api/automations/runs/${runId}`;
      await expect(call("GET", `${base}/diff`)).rejects.toThrow(/not one Ragon created/);
      await expect(call("POST", `${base}/apply`, {})).rejects.toThrow(/not one Ragon created/);
      await expect(call("POST", `${base}/discard`, {})).rejects.toThrow(/not one Ragon created/);
    };
    return { root, codexHome, repo, call, save, all };
  }

  it("refuses an unmanaged worktree path and leaves worktree and branch alone", async () => {
    const t = await rig("run-1");
    const wt = path.join(t.root, "elsewhere");
    gitCmd(t.repo, ["worktree", "add", "-q", wt, "-b", "automation/fix-v/run-1", "HEAD"]);
    t.save({ worktree: wt, branch: "automation/fix-v/run-1" });
    await t.all();
    expect(fs.existsSync(wt)).toBe(true);
    expect(gitCmd(t.repo, ["branch", "--list", "automation/fix-v/run-1"])).not.toBe("");
  });

  it("refuses a symlinked worktree", async () => {
    const t = await rig("run-2");
    const real = path.join(t.root, "real");
    gitCmd(t.repo, ["worktree", "add", "-q", real, "-b", "automation/fix-v/run-2", "HEAD"]);
    const link = path.join(t.codexHome, "session-worktrees", "run-2");
    fs.mkdirSync(path.dirname(link), { recursive: true });
    fs.symlinkSync(real, link);
    t.save({ worktree: link, branch: "automation/fix-v/run-2" });
    await t.all();
    expect(fs.existsSync(real)).toBe(true);
  });

  it("refuses a foreign branch name and keeps that branch", async () => {
    const t = await rig("run-3");
    gitCmd(t.repo, ["branch", "precious"]);
    t.save({ branch: "precious" });
    await t.all();
    expect(gitCmd(t.repo, ["branch", "--list", "precious"])).not.toBe("");
  });

  it("snapshots a branch tip that differs from the worktree head before deleting the branch", async () => {
    const t = await rig("run-4");
    const wt = path.join(t.codexHome, "session-worktrees", "run-4");
    fs.mkdirSync(path.dirname(wt), { recursive: true });
    const branch = "automation/fix-v/run-4";
    gitCmd(t.repo, ["worktree", "add", "-q", wt, "-b", branch, "HEAD"]);
    gitCmd(wt, ["checkout", "-q", "--detach"]);
    fs.writeFileSync(path.join(wt, "app.ts"), "branch work\n", "utf8");
    gitCmd(wt, ["commit", "-q", "-am", "work"]);
    const tip = gitCmd(wt, ["rev-parse", "HEAD"]);
    gitCmd(t.repo, ["branch", "-f", branch, tip]);
    gitCmd(wt, ["checkout", "-q", "--detach", "HEAD~1"]);
    t.save({ worktree: wt, branch });
    await t.call("POST", "/api/automations/runs/run-4/discard", {});
    expect(gitCmd(t.repo, ["rev-parse", "refs/ragon/snapshots/run-4-branch"])).toBe(tip);
    expect(gitCmd(t.repo, ["branch", "--list", branch])).toBe("");
  });

  it("refuses a record whose run_id or automation_id was edited (R1/R2)", async () => {
    const t = await rig("run-9");
    const wt = path.join(t.root, "my-feature-wt");
    gitCmd(t.repo, ["worktree", "add", "-q", wt, "-b", "my-feature", "HEAD"]);
    gitCmd(t.repo, ["branch", "automation/fix-v/run-9"]);
    // run_id replaced by an absolute path inside runs/run-9.json
    t.save({ run_id: wt, worktree: wt });
    const base = "/api/automations/runs/run-9";
    for (const [m, p] of [["GET", "/diff"], ["POST", "/apply"], ["POST", "/discard"]] as const) {
      await expect(t.call(m, base + p, m === "POST" ? {} : undefined)).rejects.toThrow();
    }
    expect(fs.existsSync(wt)).toBe(true);
    // a record in a foreign folder claiming another automation's id, or a slash id
    const foreignRuns = path.join(t.codexHome, "ragon-automations", "foreign-b", "runs");
    fs.mkdirSync(foreignRuns, { recursive: true });
    for (const claimed of ["fix-v", "nested/slash"]) {
      const rec = { run_id: "run-9", automation_id: claimed, scheduled_at_ms: 1, state: "done", machine: "box-a", worktree: null, branch: `automation/${claimed}/run-9`, findings: true, read: false, archived: false, pinned: false };
      fs.writeFileSync(path.join(foreignRuns, "run-9.json"), JSON.stringify(rec), "utf8");
      fs.rmSync(path.join(t.codexHome, "ragon-automations", "fix-v", "runs", "run-9.json"), { force: true });
      for (const [m, p] of [["GET", "/diff"], ["POST", "/apply"], ["POST", "/discard"]] as const) {
        await expect(t.call(m, base + p, m === "POST" ? {} : undefined)).rejects.toThrow();
      }
      expect(gitCmd(t.repo, ["branch", "--list", "automation/fix-v/run-9"])).not.toBe("");
    }
  });

  it("checks Night records against the task's own branch and never passes a non-hex base to git", async () => {
    const t = await rig("run-5");
    gitCmd(t.repo, ["branch", "night/t1"]);
    gitCmd(t.repo, ["branch", "other"]);
    const tasks = path.join(t.codexHome, "night", "tasks");
    fs.mkdirSync(tasks, { recursive: true });
    const out = path.join(t.repo, "pwned");
    fs.writeFileSync(path.join(tasks, "t1.json"), JSON.stringify({ repo: t.repo, base: `--output=${out}`, result: { branch: "night/t1" } }), "utf8");
    t.save({ night_task_id: "t1", branch: "other" });
    await t.all();
    expect(gitCmd(t.repo, ["branch", "--list", "other"])).not.toBe("");

    t.save({ night_task_id: "t1", branch: "night/t1" });
    await t.call("GET", "/api/automations/runs/run-5/diff");
    await t.call("POST", "/api/automations/runs/run-5/apply", {}).catch(() => undefined);
    expect(fs.existsSync(out)).toBe(false);
  });

  it("refuses hostile Night task JSON (unmanaged branch, bad base, odd repo) in persisted and synthesized runs", async () => {
    const t = await rig("run-6");
    gitCmd(t.repo, ["branch", "develop"]);
    const tasks = path.join(t.codexHome, "night", "tasks");
    fs.mkdirSync(tasks, { recursive: true });
    const out = path.join(t.repo, "pwned");
    const hostile = ["-D", "develop", "night/../develop", "night/a b", "night/x.lock", "night/"];
    hostile.forEach((branch, n) => {
      const id = `20261205-0400-h0${n}`;
      fs.writeFileSync(
        path.join(tasks, `${id}.json`),
        JSON.stringify({ id, repo: n % 2 ? "-C" : "relative/repo", base: `--output=${out}`, branch, status: "done", task: "x", result: { branch, last_message: "m" } }),
        "utf8",
      );
    });
    const listed = (await t.call("GET", "/api/automations/runs")) as { runs: Array<{ run_id: string; branch?: string | null }> };
    for (const run of listed.runs) {
      expect(run.branch ?? null).toBeNull();
      for (const [method, verb] of [["POST", "discard"], ["POST", "apply"], ["GET", "diff"]] as const) {
        await t.call(method, `/api/automations/runs/${run.run_id}/${verb}`, method === "POST" ? {} : undefined).catch(() => undefined);
      }
    }
    // A persisted record naming a task branch that is not Night's managed shape is refused as well.
    fs.writeFileSync(path.join(tasks, "t2.json"), JSON.stringify({ repo: t.repo, result: { branch: "develop" } }), "utf8");
    t.save({ night_task_id: "t2", branch: "develop" });
    await t.all();
    expect(gitCmd(t.repo, ["branch", "--list", "develop"])).not.toBe("");
    expect(fs.existsSync(out)).toBe(false);
  });
});

describe("loopback ragon web forwarding & OS notifications (§4.7)", () => {
  it("mints a loopback login code when web state exists and forwards /api/automations", async () => {
    const root = makeTempDir("web");
    const codexHome = path.join(root, ".ragon");
    fs.mkdirSync(path.join(codexHome, "web", "logins"), { recursive: true });

    let seenCookie = "";
    const server = http.createServer((req, res) => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      if (url.pathname === "/login") {
        const code = url.searchParams.get("code") ?? "";
        const hash = crypto.createHash("sha256").update(code, "utf8").digest("hex");
        const codeFile = path.join(codexHome, "web", "logins", hash);
        if (fs.existsSync(codeFile)) {
          fs.unlinkSync(codeFile);
          res.writeHead(303, { "Set-Cookie": "ragon_session=tok-123; Path=/; HttpOnly", Location: "/" });
          res.end();
          return;
        }
        res.writeHead(403);
        res.end();
        return;
      }
      seenCookie = String(req.headers.cookie ?? "");
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ machine: "web-node", automations: [] }));
    });

    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    try {
      const addr = server.address() as { port: number };
      const res = (await handleAutomationsRequest({
        codexHome,
        home: root,
        env: { ...process.env, RAGON_WEB_PORT: String(addr.port) },
        request: { method: "GET", path: "/api/automations" },
      })) as { machine: string };
      expect(res.machine).toBe("web-node");
      expect(seenCookie).toBe("ragon_session=tok-123");
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });

  it("uses the owner login for a paired desktop notifier and keeps device requests restricted", async () => {
    const home = makeTempDir("paired-notifier");
    const web = path.join(home, "web");
    fs.mkdirSync(web);
    fs.writeFileSync(path.join(web, "device-cookie"), "paired-device");
    const cookies: string[] = [];
    let stamp = 1;
    let count = 1;
    const server = http.createServer((req, res) => {
      const url = new URL(req.url ?? "/", "http://localhost");
      if (url.pathname === "/login") {
        const hash = crypto.createHash("sha256").update(url.searchParams.get("code") ?? "").digest("hex");
        const code = path.join(web, "logins", hash);
        if (!fs.existsSync(code)) { res.writeHead(403).end(); return; }
        fs.unlinkSync(code);
        res.writeHead(303, { "Set-Cookie": "ragon_session=owner-session; HttpOnly" }).end();
        return;
      }
      const cookie = req.headers.cookie ?? "";
      cookies.push(cookie);
      const item = { run_id: "run-new", stamp_ms: stamp, summary: "Desktop finding" };
      const reports = cookie === "ragon_session=owner-session" ? Array(count).fill(item) : [];
      res.end(JSON.stringify({ latest: stamp, reports }));
    });
    await new Promise<void>((resolve) => server.listen(0, "localhost", resolve));
    try {
      const addr = server.address() as { address: string; port: number };
      const host = addr.address.includes(":") ? `[${addr.address}]` : addr.address;
      const env = { RAGON_AUTOMATIONS_API_URL: `http://${host}:${addr.port}` };
      const delivered: AutomationNotification[] = [];
      const poller = new AutomationReportPoller({
        codexHome: () => home, home, env, now: () => 1,
        airgappedOn: async () => false, onNotify: item => delivered.push(item),
      });
      await poller.tick();
      stamp = 2;
      count = 1025;
      await poller.tick();
      expect(delivered).toEqual([]);
      count = 1;
      await poller.tick();
      await poller.tick();
      expect(delivered.map(item => item.body)).toEqual(["Desktop finding"]);
      const result = await handleAutomationsRequest({
        codexHome: home, home, env, request: { method: "GET", path: "/api/automations/reports?desktop=1" },
      });
      expect(result).toEqual({ latest: 2, reports: [] });
      expect(cookies.at(-1)).toBe("ragon_device=paired-device");
      const sent = cookies.length;
      for (const invalid of ["x".repeat(4097), "invalid;cookie"]) {
        fs.writeFileSync(path.join(web, "device-cookie"), invalid);
        await expect(handleAutomationsRequest({
          codexHome: home, home, env, request: { method: "GET", path: "/api/automations" },
        })).rejects.toThrow(/cookie/);
        expect(cookies.length).toBe(sent);
      }
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });

  it("refuses a symlinked, FIFO or directory device cookie and sends no request", async () => {
    for (const kind of ["symlink", "fifo", "directory"] as const) {
      const home = makeTempDir(`cookie-${kind}`);
      const web = path.join(home, "web");
      fs.mkdirSync(web);
      const cookie = path.join(web, "device-cookie");
      if (kind === "symlink") {
        fs.writeFileSync(path.join(home, "elsewhere"), "paired-device");
        fs.symlinkSync(path.join(home, "elsewhere"), cookie);
      } else if (kind === "fifo") {
        execFileSync("mkfifo", [cookie]);
      } else {
        fs.mkdirSync(cookie);
      }
      let requests = 0;
      const server = http.createServer((_req, res) => { requests += 1; res.end("{}"); });
      await new Promise<void>((resolve) => server.listen(0, "localhost", resolve));
      try {
        const addr = server.address() as { address: string; port: number };
        const host = addr.address.includes(":") ? `[${addr.address}]` : addr.address;
        const env = { RAGON_AUTOMATIONS_API_URL: `http://${host}:${addr.port}` };
        // A FIFO with no writer would block a plain open: the call must fail, not hang.
        await expect(handleAutomationsRequest({
          codexHome: home, home, env, request: { method: "GET", path: "/api/automations" },
        })).rejects.toThrow();
        expect(requests).toBe(0);
      } finally {
        await new Promise<void>((resolve) => server.close(() => resolve()));
      }
    }
  });

  it("notifies on new findings while open and stays silent at /airgapped on (§4.7)", async () => {
    const root = makeTempDir("notify");
    const codexHome = path.join(root, ".ragon");
    const env = { RAGON_AUTOMATIONS_NODE: "box-a" };
    const webTransport = async () => ({ handled: false as const });

    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      webTransport,
      request: {
        method: "POST",
        path: "/api/automations",
        body: {
          id: "sec-scan",
          name: "Security scan",
          prompt: "Check.",
          status: "ACTIVE",
          rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/work/api"],
          sidecar: { placement: "computer" },
        },
      },
    });
    const runDir = path.join(codexHome, "ragon-automations", "sec-scan", "runs");
    fs.mkdirSync(runDir, { recursive: true });

    const writeFinding = (runId: string, endedMs: number, msg: string) => {
      const rec: LocalRunRecord = {
        run_id: runId,
        automation_id: "sec-scan",
        scheduled_at_ms: endedMs - 1000,
        ended_at_ms: endedMs,
        state: "done",
        machine: "box-a",
        final_message: msg,
        findings: true,
        read: false,
        archived: false,
        pinned: false,
      };
      fs.writeFileSync(path.join(runDir, `${runId}.json`), JSON.stringify(rec), "utf8");
    };

    // Historical finding before app start does not fire on initial seed tick.
    writeFinding("run-old", 1000, "Old finding");
    let now = 2000;
    let airgapped = false;
    const delivered: AutomationNotification[] = [];
    const poller = new AutomationReportPoller({
      codexHome: () => codexHome,
      home: root,
      airgappedOn: async () => airgapped,
      onNotify: (item) => delivered.push(item),
      env,
      webTransport,
      now: () => now,
    });

    await poller.tick();
    expect(delivered).toHaveLength(0);

    // New finding while open fires OS notification with ragon://automations/<run> link.
    now = 3000;
    writeFinding("run-new", 2500, "Found outdated TLS config");
    await poller.tick();
    expect(delivered).toHaveLength(1);
    expect(delivered[0]).toEqual({
      runId: "run-new",
      automationId: "sec-scan",
      title: "Security scan (api)",
      body: "Found outdated TLS config",
      link: "ragon://automations/run-new",
    });

    // At /airgapped on, nothing is sent (§4.7).
    airgapped = true;
    now = 5000;
    writeFinding("run-airgapped", 4000, "Suppressed while airgapped");
    await poller.tick();
    expect(delivered).toHaveLength(1);
  });

  it("synthesizes legacy night/tasks, supports apply/discard/pin/archive on Night Shift runs, and never duplicates night reports (§4.6, §4.8)", async () => {
    const root = makeTempDir("p8b-night");
    const codexHome = path.join(root, ".ragon");
    const repo = path.join(root, "repo");
    fs.mkdirSync(repo, { recursive: true });
    gitCmd(repo, ["init", "-q"]);
    fs.writeFileSync(path.join(repo, "app.py"), "VALUE = 1\n", "utf8");
    gitCmd(repo, ["add", "-A"]);
    const baseSha = gitCmd(repo, ["commit", "-q", "-m", "init"]).length >= 0 ? gitCmd(repo, ["rev-parse", "HEAD"]) : "";

    const taskId = "20261205-0200-abc";
    const branch = `night/${taskId}`;
    gitCmd(repo, ["checkout", "-q", "-b", branch]);
    fs.writeFileSync(path.join(repo, "app.py"), "VALUE = 2\n", "utf8");
    gitCmd(repo, ["add", "-A"]);
    gitCmd(repo, ["commit", "-q", "-m", "night change"]);
    const mainBranch = gitCmd(repo, ["branch", "--list", "main"]) ? "main" : "master";
    gitCmd(repo, ["checkout", "-q", mainBranch]);

    const nightDir = path.join(codexHome, "night");
    fs.mkdirSync(path.join(nightDir, "tasks"), { recursive: true });
    fs.mkdirSync(path.join(nightDir, "logs"), { recursive: true });
    fs.writeFileSync(
      path.join(nightDir, "tasks", `${taskId}.json`),
      JSON.stringify({
        id: taskId,
        repo,
        base: baseSha,
        branch,
        task: "Bump VALUE to 2",
        status: "done",
        history: [{ at: "2026-12-05T02:00:00Z", status: "queued" }, { at: "2026-12-05T02:15:00Z", status: "done" }],
        result: { branch, best_of: { chosen: 2 }, diff_stat: "1 file changed, 1 insertion(+), 1 deletion(-)" },
      }),
      "utf8",
    );
    fs.writeFileSync(path.join(nightDir, "logs", `${taskId}-a2.last.txt`), "Updated VALUE to 2.\n", "utf8");
    fs.writeFileSync(
      path.join(nightDir, "logs", `${taskId}-a2.jsonl`),
      `${JSON.stringify({ type: "thread.started", thread_id: "thread-night-2" })}\n`,
      "utf8",
    );

    const env = { ...process.env, RAGON_AUTOMATIONS_NODE: "local", RAGON_WEB_PORT: "65531" };

    // Legacy completed task appears in /api/automations/runs with thread_id, message, repo and task.
    const runsRes = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "GET", path: "/api/automations/runs?archived=false" },
    })) as { runs: Record<string, unknown>[] };
    expect(runsRes.runs).toHaveLength(1);
    expect(runsRes.runs[0]).toMatchObject({
      run_id: `night-${taskId}`,
      automation_id: "night-shift",
      night_task_id: taskId,
      thread_id: "thread-night-2",
      final_message: "Updated VALUE to 2.",
      night_repo: repo,
      night_task: "Bump VALUE to 2",
      findings: true,
      archived: false,
    });

    // Unified tray unread count sees 1 unread item, dropping to 0 when marked read via nightRead or /read.
    expect(scheduledTrayUnreadCount(codexHome, {})).toBe(1);
    expect(scheduledTrayUnreadCount(codexHome, { nightRead: [taskId] })).toBe(0);

    // Apply writes uncommitted changes into the task's repo; pin/unpin/discard snapshots and deletes branch.
    const applied = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: `/api/automations/runs/night-${taskId}/apply`, body: {} },
    })) as { applied: boolean };
    expect(applied.applied).toBe(true);
    expect(fs.readFileSync(path.join(repo, "app.py"), "utf8")).toBe("VALUE = 2\n");
    gitCmd(repo, ["checkout", "--", "app.py"]);

    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: `/api/automations/runs/night-${taskId}/pin`, body: { value: true } },
    });
    await expect(
      handleAutomationsRequest({
        codexHome,
        home: root,
        env,
        request: { method: "POST", path: `/api/automations/runs/night-${taskId}/discard`, body: {} },
      }),
    ).rejects.toThrow(/pinned/);

    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: `/api/automations/runs/night-${taskId}/pin`, body: { value: false } },
    });
    const discarded = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: `/api/automations/runs/night-${taskId}/discard`, body: {} },
    })) as { discarded: boolean; snapshot_ref: string };
    expect(discarded.discarded).toBe(true);
    expect(discarded.snapshot_ref).toBe(`refs/ragon/snapshots/night-${taskId}`);
    expect(gitCmd(repo, ["branch", "--list", branch])).toBe("");

    // Diff still resolves from snapshot ref after discard!
    const diffAfter = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "GET", path: `/api/automations/runs/night-${taskId}/diff` },
    })) as { diff: string };
    expect(diffAfter.diff).toContain("+VALUE = 2");

    // Archive sets archived=true and clears tray unread badge.
    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "POST", path: `/api/automations/runs/night-${taskId}/archive`, body: { value: true } },
    });
    expect(scheduledTrayUnreadCount(codexHome, {})).toBe(0);

    // Even when `automations/night-shift/automation.toml` exists without sidecar, `/api/automations/reports` never emits Night Shift runs (§4.8).
    fs.mkdirSync(path.join(codexHome, "automations", "night-shift"), { recursive: true });
    fs.writeFileSync(
      path.join(codexHome, "automations", "night-shift", "automation.toml"),
      'version = 1\nid = "night-shift"\nkind = "cron"\nname = "Night Shift"\nprompt = "Run"\nstatus = "ACTIVE"\nrrule = "FREQ=DAILY;BYHOUR=1;BYMINUTE=0"\ncwds = []\ncreated_at = 1000\nupdated_at = 1000\n',
      "utf8",
    );
    const reports = (await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: { method: "GET", path: "/api/automations/reports?after=0" },
    })) as { reports: unknown[] };
    expect(reports.reports).toEqual([]);
  });
});

describe("the creation question: node or own computer (AU-1)", () => {
  const base = {
    name: "Ask",
    prompt: "Check.",
    status: "ACTIVE",
    rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
    cwds: [] as string[],
  };

  async function call(codexHome: string, root: string, method: string, apiPath: string, body: unknown) {
    return handleAutomationsRequest({
      codexHome,
      home: root,
      env: { ...process.env, RAGON_AUTOMATIONS_NODE: "box-a", RAGON_WEB_PORT: "65531" },
      request: { method, path: apiPath, body },
    });
  }

  it("refuses a create without an answer, stores the computer answer, and cannot place a node run without a primary", async () => {
    const root = makeTempDir("ask");
    const codexHome = path.join(root, ".ragon");
    await expect(call(codexHome, root, "POST", "/api/automations", { ...base, id: "one" })).rejects.toThrow(/placement is required/);
    await expect(call(codexHome, root, "POST", "/api/automations", { ...base, id: "one", sidecar: { placement: "cloud" } })).rejects.toThrow(
      /node or computer/,
    );
    await expect(call(codexHome, root, "POST", "/api/automations", { ...base, id: "one", sidecar: { placement: "node" } })).rejects.toThrow(
      /reachable primary/,
    );
    await expect(
      call(codexHome, root, "POST", "/api/automations", { ...base, id: "one", sidecar: { placement: "computer", placed_from: "box-z" } }),
    ).rejects.toThrow(/placed_from/);
    const made = (await call(codexHome, root, "POST", "/api/automations", { ...base, id: "one", sidecar: { placement: "computer" } })) as {
      automation: { sidecar: { placement: string } };
    };
    expect(made.automation.sidecar.placement).toBe("computer");
    const toml = fs.readFileSync(path.join(codexHome, "ragon-automations", "one", "ragon.toml"), "utf8");
    expect(toml).toMatch(/placement = "computer"/);
    await expect(call(codexHome, root, "PATCH", "/api/automations/one", { sidecar: { placement: "node" } })).rejects.toThrow(/cannot be changed/);
    await expect(call(codexHome, root, "POST", "/api/automations", { ...base, id: "placed", sidecar: { placement: "computer" } })).rejects.toThrow(
      /route name/,
    );
  });
});
