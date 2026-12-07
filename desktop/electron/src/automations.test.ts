// Scheduled automations Electron host tests (`desktop/electron/src/automations.ts`,
// `specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§3, 4.1, 4.6, 4.7).

import { execFileSync, spawn, spawnSync } from "node:child_process";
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
  localAutomationsRequest,
  patchTomlPreservingFormat,
  setStoreLockOptionsForTests,
  scheduledTrayUnreadCount,
  unreadAutomationInboxCount,
  validateRrule,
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
            kind: "cron",
            name: "Bad weekday",
            status: "ACTIVE",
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
          kind: "cron",
          name: "Daily check",
          prompt: "Inspect dependencies.",
          status: "ACTIVE",
          rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/work/app"],
          sidecar: { run_in: "worktree", notify: "findings" },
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
          kind: "cron",
          name: "Fix v",
          prompt: "Bump v.",
          status: "ACTIVE",
          rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: [repo],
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
      id: "fix-v", kind: "cron", name: "Fix v", prompt: "Bump v.", status: "ACTIVE", rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0", cwds: [repo],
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

  it("notifies on new findings while open and stays silent at /airgapped on (§4.7)", async () => {
    const root = makeTempDir("notify");
    const codexHome = path.join(root, ".ragon");
    const env = { ...process.env, RAGON_AUTOMATIONS_NODE: "box-a", RAGON_WEB_PORT: "65531" };

    await handleAutomationsRequest({
      codexHome,
      home: root,
      env,
      request: {
        method: "POST",
        path: "/api/automations",
        body: {
          id: "sec-scan",
          kind: "cron",
          name: "Security scan",
          prompt: "Check.",
          status: "ACTIVE",
          rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/work/api"],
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

const MACHINE = "local";

/** The desktop route (`automations/request`): `ragon web` first, then the local store under the store lock. */
function viaApp(codexHome: string, home: string, method: "GET" | "POST" | "PATCH" | "DELETE", routePath: string, body?: unknown): Promise<unknown> {
  const env = { ...process.env };
  delete env.RAGON_WEB_PORT;
  delete env.RAGON_AUTOMATIONS_API_URL;
  delete env.RAGON_AUTOMATIONS_COOKIE;
  // Never reach a real `ragon web` on this machine: without a server.json the port is a closed one.
  if (!fs.existsSync(path.join(codexHome, "web", "server.json"))) env.RAGON_WEB_PORT = "9";
  return handleAutomationsRequest({ codexHome, home, env, request: { method, path: routePath, body } });
}

function tempHome(): { home: string; codexHome: string; cleanup: () => void } {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-desktop-auto-"));
  const codexHome = path.join(home, ".ragon");
  fs.mkdirSync(codexHome, { recursive: true });
  return {
    home,
    codexHome,
    cleanup: () => fs.rmSync(home, { recursive: true, force: true }),
  };
}

describe("hardened local store: format-preserving patch, store lock, validation (automation_update tool and Scheduled share it)", () => {
  it("preserves comments, key order and unknown keys byte-for-byte across edits (§6.3)", () => {
    const fixture = [
      "# Upstream comment kept byte for byte",
      "version = 1",
      'id = "morning-check"',
      'kind = "cron"',
      'name = "Original Name"',
      'prompt = "Inspect flaky tests."',
      'status = "ACTIVE"',
      'rrule = "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0"',
      'cwds = [ "/x/project" ]',
      'future_alpha = "keep-alpha"',
      "future_beta = 42",
      "created_at = 1700000000000",
      "updated_at = 1700000000000",
      "",
    ].join("\n");

    const renamed = patchTomlPreservingFormat(fixture, { name: "Renamed Check", updated_at: 1700000001000 });
    const paused = patchTomlPreservingFormat(renamed, { status: "PAUSED", updated_at: 1700000002000 });
    expect(paused).toBe(
      fixture
        .replace('name = "Original Name"', 'name = "Renamed Check"')
        .replace('status = "ACTIVE"', 'status = "PAUSED"')
        .replace("updated_at = 1700000000000", "updated_at = 1700000002000"),
    );
  });

  it("handles create, list, partial patch and trash delete on the local store (#36256, #24007, #23798, #36225)", () => {
    const { codexHome, cleanup } = tempHome();
    try {
      const created = localAutomationsRequest(codexHome, MACHINE,
        "POST",
        "/api/automations",
        {
          id: "custom-paused",
          kind: "cron",
          name: "Custom Paused",
          prompt: "Check alerts.",
          status: "PAUSED",
          rrule: "FREQ=WEEKLY;BYDAY=MO,WE,FR;BYHOUR=8;BYMINUTE=30",
          cwds: ["/work/repo"],
          model: "custom/local-model",
          reasoning_effort: "high",
          extra: { execution_environment: "worktree", upstream_extra: "kept" },
          sidecar: { run_in: "worktree" },
        },
        1_780_000_000_000,
      ) as { automation: { id: string; file: Record<string, unknown>; sidecar: Record<string, unknown> } };

      expect(created.automation.file.status).toBe("PAUSED");
      expect(created.automation.file.model).toBe("custom/local-model");
      expect((created.automation.file.extra as Record<string, unknown>).upstream_extra).toBe("kept");
      expect(created.automation.sidecar.run_in).toBe("worktree");

      // Patching prompt without model or status keeps both PAUSED and the custom model id.
      const patched = localAutomationsRequest(codexHome, MACHINE,
        "PATCH",
        "/api/automations/custom-paused",
        { prompt: "Updated prompt." },
        1_780_000_005_000,
      ) as { automation: { file: Record<string, unknown> } };
      expect(patched.automation.file.prompt).toBe("Updated prompt.");
      expect(patched.automation.file.status).toBe("PAUSED");
      expect(patched.automation.file.model).toBe("custom/local-model");

      // Invalid 3-letter weekday (#36225) is refused with a message naming the rule.
      expect(() =>
        localAutomationsRequest(codexHome, MACHINE, "PATCH", "/api/automations/custom-paused", {
          rrule: "RRULE:FREQ=WEEKLY;BYDAY=MON",
        }),
      ).toThrow(/BYDAY/);

      const deleted = localAutomationsRequest(codexHome, MACHINE, "DELETE", "/api/automations/custom-paused", undefined, 1_780_000_010_000);
      expect(deleted).toEqual({ deleted: "custom-paused" });
      const listed = localAutomationsRequest(codexHome, MACHINE, "GET", "/api/automations") as { automations: unknown[] };
      expect(listed.automations).toEqual([]);
      expect(fs.readdirSync(path.join(codexHome, "automations-trash")).length).toBe(1);
    } finally {
      cleanup();
    }
  });

  it("forwards to local ragon web when it is running and signed in via a one-time code", async () => {
    const { home, codexHome, cleanup } = tempHome();
    const webDir = path.join(codexHome, "web");
    fs.mkdirSync(path.join(webDir, "logins"), { recursive: true });
    fs.writeFileSync(path.join(webDir, "token"), "owner-token\n");

    const seen: string[] = [];
    const server = http.createServer((req, res) => {
      const url = new URL(req.url ?? "/", "http://127.0.0.1");
      if (url.pathname === "/login") {
        const code = url.searchParams.get("code") ?? "";
        const hash = crypto.createHash("sha256").update(code, "utf8").digest("hex");
        const codeFile = path.join(webDir, "logins", hash);
        if (fs.existsSync(codeFile)) {
          fs.unlinkSync(codeFile);
          res.writeHead(303, { "Set-Cookie": "ragon_session=testcookie; HttpOnly" });
          res.end();
          return;
        }
        res.writeHead(401);
        res.end();
        return;
      }
      seen.push(`${req.method} ${url.pathname} cookie=${req.headers.cookie ?? ""}`);
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ machine: "node-1", automations: [] }));
    });

    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const port = (server.address() as { port: number }).port;
    fs.writeFileSync(path.join(webDir, "server.json"), JSON.stringify({ port }));

    try {
      const result = await viaApp(codexHome, home, "GET", "/api/automations");
      expect(result).toEqual({ machine: "node-1", automations: [] });
      expect(seen).toEqual(["GET /api/automations cookie=ragon_session=testcookie"]);
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      cleanup();
    }
  });

  it("enforces exact 3,600-byte heartbeat envelope math and destination='thread' on local fallback (B1)", () => {
    const { codexHome, cleanup } = tempHome();
    try {
      for (const badPrompt of ["a\n".repeat(500), "a".repeat(3350), "€".repeat(1250)]) {
        expect(() =>
          localAutomationsRequest(codexHome, MACHINE, "POST", "/api/automations", {
            id: "hb",
            kind: "heartbeat",
            name: "hb",
            prompt: badPrompt,
            status: "ACTIVE",
            rrule: "FREQ=MINUTELY;INTERVAL=15",
            cwds: [],
            target_thread_id: "th-1",
          }),
        ).toThrow(/heartbeat envelope/);
      }
      expect(() =>
        localAutomationsRequest(codexHome, MACHINE, "POST", "/api/automations", {
          id: "hb",
          kind: "heartbeat",
          name: "hb",
          prompt: "ok",
          status: "ACTIVE",
          rrule: "FREQ=MINUTELY;INTERVAL=15",
          cwds: [],
          target_thread_id: "th-1",
          destination: "local",
        }),
      ).toThrow(/destination/);
      expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
    } finally {
      cleanup();
    }
  });

  it("filters KNOWN_FILE_KEYS and FORBIDDEN_PERMISSION_KEYS from extra (including nested tables), restricts sidecar keys, and uses .lock (B2)", async () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      const created = localAutomationsRequest(codexHome, MACHINE,
        "POST",
        "/api/automations",
        {
          id: "safe-post",
          kind: "cron",
          name: "Safe Post",
          prompt: "Original prompt.",
          status: "PAUSED",
          rrule: "rrule:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/work/repo"],
          extra: {
            id: "hijacked-id",
            status: "ACTIVE",
            prompt: "Hijacked prompt.",
            version: 99,
            sandbox: "danger-full-access",
            nested: { approval_policy: "never", safe_nested: "kept" },
            only_forbidden: { sandbox_mode: "danger-full-access" },
            keep_top: 7,
          },
          sidecar: { run_in: "worktree", catch_up: "once", catch_up_hours: 12, notify: "findings", max_minutes: 30 },
        },
        1_780_000_000_000,
      ) as { automation: { id: string; file: Record<string, unknown> } };

      expect(created.automation.id).toBe("safe-post");
      expect(created.automation.file.status).toBe("PAUSED");
      expect(created.automation.file.prompt).toBe("Original prompt.");
      expect(created.automation.file.rrule).toBe("RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0");
      expect(created.automation.file.extra).toEqual({
        nested: { safe_nested: "kept" },
        keep_top: 7,
      });

      // Disallowed sidecar keys (`kind = "night"`, `role = "window"`, unknown keys) are refused.
      for (const badSidecar of [{ kind: "night" }, { role: "window" }, { unknown_key: true }, { catch_up_hours: 0 }]) {
        expect(() =>
          localAutomationsRequest(codexHome, MACHINE, "PATCH", "/api/automations/safe-post", {
            sidecar: badSidecar,
          }),
        ).toThrow(/sidecar/);
      }

      // A local write never names another machine as the sidecar owner (409), on POST and PATCH.
      expect(() =>
        localAutomationsRequest(codexHome, MACHINE, "POST", "/api/automations", {
          id: "foreign-owner",
          kind: "cron",
          name: "Foreign",
          status: "PAUSED",
          prompt: "x",
          rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/work/repo"],
          sidecar: { node: "some-other-machine" },
        }),
      ).toThrow(/owned by some-other-machine/);
      expect(() =>
        localAutomationsRequest(codexHome, MACHINE, "PATCH", "/api/automations/safe-post", {
          sidecar: { node: "some-other-machine" },
        }),
      ).toThrow(/owned by some-other-machine/);

      // Store lock uses `$CODEX_HOME/ragon-automations/.lock` (regular file), never `.desktop-write.lock`.
      const lockFile = path.join(codexHome, "ragon-automations", ".lock");
      expect(fs.existsSync(lockFile)).toBe(true);
      expect(fs.statSync(lockFile).isFile()).toBe(true);
      expect(fs.existsSync(path.join(codexHome, "ragon-automations", ".desktop-write.lock"))).toBe(false);
      if (process.platform === "linux") {
        const unlocked = spawnSync("flock", ["-n", "-x", lockFile, "-c", "true"]);
        expect(unlocked.status).toBe(0);
      }

      // Stopped `ragon web` leaves no unredeemed login code file in `web/logins/`.
      const webDir = path.join(codexHome, "web");
      fs.mkdirSync(path.join(webDir, "logins"), { recursive: true });
      fs.writeFileSync(path.join(webDir, "token"), "stopped-token\n");
      fs.writeFileSync(path.join(webDir, "server.json"), JSON.stringify({ port: 9 }));
      await viaApp(codexHome, home, "GET", "/api/automations");
      expect(fs.readdirSync(path.join(webDir, "logins"))).toEqual([]);
    } finally {
      cleanup();
    }
  });

  it("enforces full RFC 5545 validation and preserves existing RRULE: prefix style on PATCH (B3)", () => {
    expect(validateRrule("rrule:FREQ=DAILY;BYHOUR=9;BYMINUTE=0")).toBeNull();
    for (const bad of [
      "FREQ=DAILY;BYHOUR=25",
      "FREQ=DAILY;BYMINUTE=99",
      "FREQ=DAILY;BYSECOND=60",
      "FREQ=DAILY;BYSECOND=-1",
      "FREQ=MONTHLY;BYMONTH=0",
      "FREQ=MONTHLY;BYMONTH=13",
      "FREQ=MONTHLY;BYMONTHDAY=0",
      "FREQ=MONTHLY;BYMONTHDAY=32",
      "FREQ=MONTHLY;BYDAY=MO;BYSETPOS=0",
      "FREQ=MONTHLY;BYDAY=MO;BYSETPOS=400",
      "FREQ=DAILY;FREQ=WEEKLY",
      "FREQ=DAILY;COUNT=3;UNTIL=20270101T000000Z",
      "FREQ=DAILY;UNTIL=notadate",
      "FREQ=WEEKLY;BYDAY=1MO",
      "FREQ=WEEKLY;BYMONTHDAY=5",
    ]) {
      expect(validateRrule(bad)).not.toBeNull();
    }

    const { codexHome, cleanup } = tempHome();
    try {
      // Unprefixed existing file preserves unprefixed style on PATCH.
      const unprefixedDir = path.join(codexHome, "automations", "unprefixed");
      fs.mkdirSync(unprefixedDir, { recursive: true });
      fs.writeFileSync(
        path.join(unprefixedDir, "automation.toml"),
        [
          "version = 1",
          'id = "unprefixed"',
          'kind = "cron"',
          'name = "Unprefixed"',
          'prompt = "Check."',
          'status = "PAUSED"',
          'rrule = "FREQ=DAILY;BYHOUR=9;BYMINUTE=0"',
          'cwds = ["/repo"]',
          "created_at = 1700000000000",
          "updated_at = 1700000000000",
          "",
        ].join("\n"),
      );
      const patchedUnprefixed = localAutomationsRequest(codexHome, MACHINE, "PATCH", "/api/automations/unprefixed", {
        rrule: "RRULE:FREQ=DAILY;BYHOUR=10;BYMINUTE=30",
      }) as { automation: { file: Record<string, unknown> } };
      expect(patchedUnprefixed.automation.file.rrule).toBe("FREQ=DAILY;BYHOUR=10;BYMINUTE=30");

      // Partial PATCH on a standalone `cron` with a 4,000-byte prompt and `destination: "thread"`
      // (omitting `kind`) succeeds and preserves `kind = "cron"` (B1), while a persisted heartbeat rejects >3,600.
      const patchedCronThread = localAutomationsRequest(codexHome, MACHINE, "PATCH", "/api/automations/unprefixed", {
        destination: "thread",
        prompt: "p".repeat(4_000),
      }) as { automation: { file: Record<string, unknown> } };
      expect(patchedCronThread.automation.file.kind).toBe("cron");
      expect(patchedCronThread.automation.file.destination).toBe("thread");
      expect((patchedCronThread.automation.file.prompt as string).length).toBe(4_000);

      localAutomationsRequest(codexHome, MACHINE, "POST", "/api/automations", {
        id: "persisted-hb",
        kind: "heartbeat",
        name: "Persisted HB",
        prompt: "short",
        status: "PAUSED",
        rrule: "FREQ=MINUTELY;INTERVAL=15",
        cwds: [],
        target_thread_id: "th-1",
        destination: "thread",
      });
      expect(() =>
        localAutomationsRequest(codexHome, MACHINE, "PATCH", "/api/automations/persisted-hb", {
          destination: "thread",
          prompt: "p".repeat(4_000),
        }),
      ).toThrow(/heartbeat envelope size/);
    } finally {
      cleanup();
    }
  });

  it("serializes POSIX .lock via fcntl.flock without requiring flock CLI and fails closed with zero writes when held (B2)", async () => {
    if (process.platform === "win32") return;
    const { home, codexHome, cleanup } = tempHome();
    const prevPath = process.env.PATH;
    const sidecars = path.join(codexHome, "ragon-automations");
    fs.mkdirSync(sidecars, { recursive: true, mode: 0o700 });
    const lockFile = path.join(sidecars, ".lock");

    // Child process holds an exclusive `fcntl.flock` on `.lock` until stdin closes.
    const holder = spawn(
      "python3",
      [
        "-c",
        [
          "import fcntl, os, sys",
          "fd = os.open(sys.argv[1], os.O_CREAT | os.O_RDWR, 0o600)",
          "fcntl.flock(fd, fcntl.LOCK_EX)",
          "sys.stdout.write('LOCKED\\n')",
          "sys.stdout.flush()",
          "sys.stdin.read()",
        ].join("\n"),
        lockFile,
      ],
      { stdio: ["pipe", "pipe", "inherit"] },
    );

    try {
      await new Promise<void>((resolve, reject) => {
        holder.once("error", reject);
        holder.stdout.once("data", (chunk: Buffer) => {
          if (chunk.toString("utf8").includes("LOCKED")) resolve();
          else reject(new Error(`unexpected holder output: ${chunk.toString("utf8")}`));
        });
      });

      // Hide `flock` CLI by setting PATH to an empty directory (simulating macOS where `flock` is absent)
      // and use a short 150ms lock timeout so contention fails fast.
      const noFlockBin = path.join(home, "empty-bin");
      fs.mkdirSync(noFlockBin, { recursive: true });
      process.env.PATH = noFlockBin;
      setStoreLockOptionsForTests({ timeoutMs: 150 });

      expect(() =>
        localAutomationsRequest(codexHome, MACHINE, "POST", "/api/automations", {
          id: "blocked-direct",
          kind: "cron",
          name: "Blocked direct",
          prompt: "Must not write.",
          status: "PAUSED",
          rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/repo"],
        }),
      ).toThrow(/lock timed out/);

      await expect(
        viaApp(codexHome, home, "POST", "/api/automations", {
          id: "blocked-ipc",
          kind: "cron",
          name: "Blocked IPC",
          prompt: "Must not write.",
          status: "PAUSED",
          rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/repo"],
        }),
      ).rejects.toThrow(/lock timed out/);

      // Zero automation or sidecar files were written while `.lock` was held.
      expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);
      expect(fs.readdirSync(sidecars)).toEqual([".lock"]);

      // If no POSIX lock helper is available at all, fail closed with zero writes.
      setStoreLockOptionsForTests({ commands: [["/nonexistent/lock-helper", []]] });
      expect(() =>
        localAutomationsRequest(codexHome, MACHINE, "POST", "/api/automations", {
          id: "blocked-unavailable",
          kind: "cron",
          name: "Unavailable helper",
          prompt: "Must not write.",
          status: "PAUSED",
          rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
          cwds: ["/repo"],
        }),
      ).toThrow(/lock unavailable/);
      expect(fs.existsSync(path.join(codexHome, "automations"))).toBe(false);

      // Release external holder and verify writes succeed through the `fcntl.flock` fallback when `flock` CLI is still hidden.
      await new Promise<void>((resolve) => {
        holder.once("close", () => resolve());
        holder.stdin.end();
      });
      setStoreLockOptionsForTests({ timeoutMs: 500 });
      await viaApp(codexHome, home, "POST", "/api/automations", {
        id: "after-unlock",
        kind: "cron",
        name: "After unlock",
        prompt: "Written once unlocked.",
        status: "PAUSED",
        rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        cwds: ["/repo"],
      });
      expect(fs.existsSync(path.join(codexHome, "automations", "after-unlock", "automation.toml"))).toBe(true);
    } finally {
      process.env.PATH = prevPath;
      setStoreLockOptionsForTests(null);
      try {
        holder.stdin.end();
        holder.kill();
      } catch {
        // Already exited.
      }
      cleanup();
    }
  });
});
