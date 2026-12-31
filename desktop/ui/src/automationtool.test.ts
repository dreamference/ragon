import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { AutomationCreateCard } from "./AutomationCreateCard";
import {
  AUTOMATION_NAMESPACE,
  AUTOMATION_TOOL,
  formatViewResponse,
  isAutomationThreadSource,
  isAutomationTool,
  isPhoneBridgeThreadCwd,
  mutationRequest,
  parseAutomationCall,
  resolvedAutomationPermissions,
  toolReply,
} from "./automationtool";

describe("automation_update tool client logic", () => {
  it("matches codex_app.automation_update and builds DynamicToolCallResponse", () => {
    expect(isAutomationTool(AUTOMATION_NAMESPACE, AUTOMATION_TOOL)).toBe(true);
    expect(isAutomationTool(null, AUTOMATION_TOOL)).toBe(true);
    expect(isAutomationTool("other", AUTOMATION_TOOL)).toBe(false);
    expect(isAutomationTool(AUTOMATION_NAMESPACE, "other")).toBe(false);
    expect(toolReply(true, "ok")).toEqual({
      success: true,
      contentItems: [{ type: "inputText", text: "ok" }],
    });
  });

  it("recognises a phone bridge's Ask folder, so a window never answers automation_update there", () => {
    expect(isPhoneBridgeThreadCwd("/home/u/.ragon/ask/chat-0123456789abcdef")).toBe(true);
    expect(isPhoneBridgeThreadCwd("/home/u/.ragon/ask/chat-0123456789abcdef/")).toBe(true);
    expect(isPhoneBridgeThreadCwd("C:\\Users\\u\\.ragon\\ask\\chat-0123456789abcdef")).toBe(true);
    expect(isPhoneBridgeThreadCwd("/home/u/.ragon/ask/q-0123456789abcdef")).toBe(false);
    expect(isPhoneBridgeThreadCwd("/home/u/work/chat-0123456789abcdef")).toBe(false);
    expect(isPhoneBridgeThreadCwd(null)).toBe(false);
  });

  const daily = { mode: "create", name: "x", prompt: "y", rrule: "FREQ=DAILY;BYHOUR=9" };
  const refused = (error: string) => ({ ok: false, error });

  it("refuses cwds that are not plain absolute folders (bug #6785)", () => {
    const bad = ["~/repo", "../repo", "repo", "/", "/.", "/a/../b", "/a/~b", "//host/share", "\\\\host\\share", "C:repo", "/a\u0007", "/a\u200B", `/${"a".repeat(500)}`];
    for (const dir of bad) {
      expect(parseAutomationCall({ ...daily, cwds: [dir] }, null, null), dir).toEqual(refused("cwds must contain plain absolute project folder paths"));
    }
    expect(parseAutomationCall({ mode: "update", id: "a1", cwds: ["~/repo"] }, null, null).ok).toBe(false);
  });

  it("refuses a cwd that is not a plain absolute folder (bug #6785)", () => {
    expect(parseAutomationCall({ ...daily, cwd: "../repo" }, null, null)).toEqual(refused("cwd must be a plain absolute project folder path"));
  });

  it("refuses a default folder that is not a plain absolute folder (bug #6785)", () => {
    expect(parseAutomationCall(daily, null, "~/repo")).toEqual(refused("default cwd must be a plain absolute project folder path"));
  });

  const refusedEverywhere = (dir: string) => {
    expect(parseAutomationCall({ ...daily, cwds: [dir] }, null, null), dir).toEqual(refused("cwds must contain plain absolute project folder paths"));
    expect(parseAutomationCall({ ...daily, cwd: dir }, null, null), dir).toEqual(refused("cwd must be a plain absolute project folder path"));
    expect(parseAutomationCall(daily, null, dir), dir).toEqual(refused("default cwd must be a plain absolute project folder path"));
  };

  it("refuses a folder with a leading blank, which would be stored as a relative path (bug #6785)", () => {
    for (const dir of [" /w/repo", " C:\\work", "\u3000/w/repo"]) refusedEverywhere(dir);
  });

  it("counts trailing padding in the 500 characters of a stored folder (bug #6785)", () => {
    refusedEverywhere(`/${"a".repeat(499)}${" ".repeat(2000)}`);
  });

  it("accepts plain absolute folders of both path styles (#6785)", () => {
    for (const dir of ["/w/repo", "/w/.cache", "C:\\work", "d:/work", `/${"a".repeat(499)}`]) {
      expect(parseAutomationCall({ ...daily, cwds: [dir] }, null, null).ok, dir).toBe(true);
    }
  });

  it("parses create keeping PAUSED, custom model, worktree mode and unknown keys (#36256, #24007, row 28)", () => {
    const res = parseAutomationCall(
      {
        mode: "create",
        name: "Nightly Flake Check",
        prompt: "Inspect flaky tests.",
        status: "PAUSED",
        rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
        model: "custom/local-qwen",
        reasoningEffort: "high",
        executionEnvironment: "worktree",
        future_key: "preserved",
      },
      "th-1",
      "/work/repo",
      null,
    );
    expect(res.ok).toBe(true);
    if (!res.ok || res.op.mode !== "create") throw new Error("expected create");
    expect(res.op.body.status).toBe("PAUSED");
    expect(res.op.body.model).toBe("custom/local-qwen");
    expect(res.op.body.cwds).toEqual(["/work/repo"]);
    expect(res.op.body.extra).toEqual({ execution_environment: "worktree", future_key: "preserved" });
    expect(res.op.body.sidecar).toEqual({ run_in: "worktree" });
    expect(mutationRequest(res.op)).toEqual({ method: "POST", path: "/api/automations", body: res.op.body });
  });

  it("never drops omitted keys on update (#23798, #24007, #36256)", () => {
    const res = parseAutomationCall(
      {
        mode: "update",
        id: "morning-lint",
        prompt: "Check clippy warnings.",
      },
      "th-1",
      "/work/repo",
      null,
    );
    expect(res.ok).toBe(true);
    if (!res.ok || res.op.mode !== "update") throw new Error("expected update");
    expect(res.op.body).toEqual({ prompt: "Check clippy warnings." });
    expect(res.op.body).not.toHaveProperty("model");
    expect(res.op.body).not.toHaveProperty("status");
    expect(mutationRequest(res.op)).toEqual({
      method: "PATCH",
      path: "/api/automations/morning-lint",
      body: { prompt: "Check clippy warnings." },
    });
  });

  it("refuses 3-letter weekday BYDAY=MON (#36225), permission keys (§5), and cross-automation updates (§5)", () => {
    const badDay = parseAutomationCall(
      { mode: "create", name: "Bad", prompt: "Run", rrule: "RRULE:FREQ=WEEKLY;BYDAY=MON" },
      null,
      null,
    );
    expect(badDay.ok).toBe(false);
    if (!badDay.ok) {
      expect(badDay.error).toContain("BYDAY=MON");
      expect(badDay.error).toContain("MO,TU,WE,TH,FR,SA,SU");
    }

    const perm = parseAutomationCall({ mode: "update", id: "a1", sandbox: "danger-full-access" }, null, null);
    expect(perm.ok).toBe(false);
    if (!perm.ok) expect(perm.error).toContain("cannot change sandbox or approval permissions");

    expect(isAutomationThreadSource("automation")).toBe(true);
    expect(isAutomationThreadSource({ feature: "automation" })).toBe(true);
    expect(isAutomationThreadSource("cli")).toBe(false);

    expect(
      parseAutomationCall({ mode: "create", name: "New", prompt: "x", rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" }, null, null, "own-id").ok,
    ).toBe(false);
    expect(parseAutomationCall({ mode: "update", id: "other-id", prompt: "x" }, null, null, "own-id").ok).toBe(false);
    expect(parseAutomationCall({ mode: "delete", id: "own-id" }, null, null, "own-id").ok).toBe(false);
    expect(parseAutomationCall({ mode: "update", id: "own-id", prompt: "x" }, null, null, "own-id").ok).toBe(true);
  });

  it("formats view responses and resolves unattended permissions with upstream advice (§5)", () => {
    const viewAll = formatViewResponse({ machine: "n1", automations: [{ id: "a1", name: "A1" }] }, null);
    expect(viewAll.ok && viewAll.text).toContain('"a1"');
    const viewOne = formatViewResponse({ machine: "n1", automations: [{ id: "a1", name: "A1" }] }, "a1");
    expect(viewOne.ok && viewOne.text).toContain('"A1"');
    const notRun = { machine: "n1", automations: [{ id: "a1" }], not_run_here: "Linux only" };
    for (const id of [null, "a1"]) expect(formatViewResponse(notRun, id)).toMatchObject({ ok: true, text: expect.stringContaining("Linux only") });
    const missing = formatViewResponse({ machine: "n1", automations: [] }, "a1");
    expect(missing.ok).toBe(false);

    const safe = resolvedAutomationPermissions({ sandbox_mode: "workspace-write", approval_policy: "on-request" }, null, false);
    expect(safe).toMatchObject({ sandbox: "workspace-write", approval: "never", elevatedRisk: false, skippedAirgapped: false });
    expect(safe.advice).toContain("workspace-write");

    const elevated = resolvedAutomationPermissions(
      { sandbox_mode: "danger-full-access", approval_policy: "on-request" },
      { allowedApprovalPolicies: ["on-request"] },
      true,
    );
    expect(elevated).toMatchObject({
      sandbox: "danger-full-access",
      approval: "on-request",
      elevatedRisk: true,
      skippedAirgapped: true,
    });
    expect(elevated.advice).toContain("Elevated risk");
  });

  it("renders the create confirmation card with name, schedule, prompt and resolved permissions (§5)", () => {
    const html = renderToStaticMarkup(
      createElement(AutomationCreateCard, {
        params: {
          threadId: "th-1",
          arguments: {
            mode: "create",
            name: "Morning Lint",
            prompt: "Run cargo clippy and report findings.",
            rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0",
            executionEnvironment: "worktree",
          },
        },
        defaultCwd: "/work/repo",
        airgappedOn: false,
        userConfig: { sandbox_mode: "danger-full-access", approval_policy: "on-request" },
        requirements: null,
        onAnswer: () => {},
      }),
    );
    expect(html).toContain("Create scheduled automation?");
    expect(html).toContain("Morning Lint");
    expect(html).toContain("RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0");
    expect(html).toContain("Run cargo clippy and report findings.");
    expect(html).toContain("/work/repo");
    expect(html).toContain("danger-full-access");
    expect(html).toContain("Elevated risk");
    expect(html).toContain("workspace-write");
    expect(html).toContain("Create automation");
    expect(html).toContain("Decline");
  });

  it("keeps a folder whose name ends with a space (dreamference/ragon-tracker#3874)", () => {
    const call = { mode: "create", kind: "cron", name: "n", prompt: "p", rrule: "RRULE:FREQ=DAILY;BYHOUR=9;BYMINUTE=0" };
    const folders = [{ cwd: "/w/task " }, { cwds: ["/w/task "] }, {}].map((named) => parseAutomationCall({ ...call, ...named }, "th-1", "/w/task "));
    for (const parsed of folders) expect(JSON.stringify(parsed)).toContain('["/w/task "]');
  });

  it("enforces exact 3,600-byte heartbeat envelope math, slugged id cost, and destination='thread' (B1)", () => {
    expect(
      parseAutomationCall(
        { mode: "create", kind: "heartbeat", name: "hb", prompt: "a\n".repeat(500), rrule: "FREQ=MINUTELY;INTERVAL=15" },
        "th-1",
        null,
      ).ok,
    ).toBe(false);
    expect(
      parseAutomationCall(
        { mode: "create", kind: "heartbeat", name: "hb", prompt: "a".repeat(3350), rrule: "FREQ=MINUTELY;INTERVAL=15" },
        "th-1",
        null,
      ).ok,
    ).toBe(false);
    expect(
      parseAutomationCall(
        { mode: "create", kind: "heartbeat", name: "hb", prompt: "€".repeat(1250), rrule: "FREQ=MINUTELY;INTERVAL=15" },
        "th-1",
        null,
      ).ok,
    ).toBe(false);
    expect(
      parseAutomationCall(
        { mode: "create", kind: "heartbeat", name: "n".repeat(130), prompt: "a".repeat(3200), rrule: "FREQ=MINUTELY;INTERVAL=15" },
        "th-1",
        null,
      ).ok,
    ).toBe(false);
    expect(
      parseAutomationCall(
        { mode: "create", id: "hb", kind: "heartbeat", name: "hb", prompt: "a".repeat(3322), rrule: "FREQ=MINUTELY;INTERVAL=15" },
        "th-1",
        null,
      ).ok,
    ).toBe(true);
    expect(
      parseAutomationCall(
        { mode: "create", id: "hb", kind: "heartbeat", name: "hb", prompt: "a".repeat(3323), rrule: "FREQ=MINUTELY;INTERVAL=15" },
        "th-1",
        null,
      ).ok,
    ).toBe(false);
    expect(
      parseAutomationCall(
        { mode: "create", kind: "heartbeat", destination: "local", name: "hb", prompt: "ok", rrule: "FREQ=MINUTELY;INTERVAL=15" },
        "th-1",
        null,
      ).ok,
    ).toBe(false);
    expect(
      parseAutomationCall({ mode: "update", id: "hb", kind: "heartbeat", prompt: "a".repeat(3323) }, null, null).ok,
    ).toBe(false);
    // Partial update omitting `kind` does NOT infer heartbeat from `destination: "thread"` (B1).
    const partialCron = parseAutomationCall(
      { mode: "update", id: "cron-job", destination: "thread", prompt: "a".repeat(4_000) },
      null,
      null,
    );
    expect(partialCron.ok).toBe(true);
    if (partialCron.ok && partialCron.op.mode === "update") {
      expect(partialCron.op.body.kind).toBeUndefined();
      expect(partialCron.op.body.destination).toBe("thread");
      expect((partialCron.op.body.prompt as string).length).toBe(4_000);
    }
  });

  it("enforces RFC 5545 ranges, combinations, lowercase rrule: prefix, and nested permission checks (B2/B3)", () => {
    expect(
      parseAutomationCall(
        { mode: "create", name: "Lower prefix", prompt: "ok", rrule: "rrule:FREQ=DAILY;BYHOUR=9;BYMINUTE=0" },
        null,
        "/repo",
      ).ok,
    ).toBe(true);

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
      "FREQ=WEEKLY;BYMONTHDAY=10",
    ]) {
      expect(parseAutomationCall({ mode: "create", name: "Bad", prompt: "x", rrule: bad }, null, "/repo").ok).toBe(false);
    }

    expect(
      parseAutomationCall(
        { mode: "create", name: "Nested", prompt: "x", rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0", extra: { sandbox: "danger-full-access" } },
        null,
        "/repo",
      ).ok,
    ).toBe(false);
  });
});
