import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { automationsRequest, localAutomationsRequest, patchTomlPreservingFormat, validateRrule } from "./automations";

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

describe("desktop automations bridge", () => {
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
    const { home, codexHome, cleanup } = tempHome();
    try {
      const created = localAutomationsRequest(
        codexHome,
        home,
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
      const patched = localAutomationsRequest(
        codexHome,
        home,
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
        localAutomationsRequest(codexHome, home, "PATCH", "/api/automations/custom-paused", {
          rrule: "RRULE:FREQ=WEEKLY;BYDAY=MON",
        }),
      ).toThrow(/BYDAY/);

      const deleted = localAutomationsRequest(codexHome, home, "DELETE", "/api/automations/custom-paused", undefined, 1_780_000_010_000);
      expect(deleted).toEqual({ deleted: "custom-paused" });
      const listed = localAutomationsRequest(codexHome, home, "GET", "/api/automations") as { automations: unknown[] };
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
          res.writeHead(302, { "Set-Cookie": "ragon_session=testcookie; HttpOnly" });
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
      const result = await automationsRequest(codexHome, home, "GET", "/api/automations");
      expect(result).toEqual({ machine: "node-1", automations: [] });
      expect(seen).toEqual(["GET /api/automations cookie=ragon_session=testcookie"]);
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      cleanup();
    }
  });

  it("enforces exact 3,600-byte heartbeat envelope math and destination='thread' on local fallback (B1)", () => {
    const { home, codexHome, cleanup } = tempHome();
    try {
      for (const badPrompt of ["a\n".repeat(500), "a".repeat(3350), "€".repeat(1250)]) {
        expect(() =>
          localAutomationsRequest(codexHome, home, "POST", "/api/automations", {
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
        localAutomationsRequest(codexHome, home, "POST", "/api/automations", {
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
      const created = localAutomationsRequest(
        codexHome,
        home,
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
          localAutomationsRequest(codexHome, home, "PATCH", "/api/automations/safe-post", {
            sidecar: badSidecar,
          }),
        ).toThrow(/sidecar/);
      }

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
      await automationsRequest(codexHome, home, "GET", "/api/automations");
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

    const { home, codexHome, cleanup } = tempHome();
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
      const patchedUnprefixed = localAutomationsRequest(codexHome, home, "PATCH", "/api/automations/unprefixed", {
        rrule: "RRULE:FREQ=DAILY;BYHOUR=10;BYMINUTE=30",
      }) as { automation: { file: Record<string, unknown> } };
      expect(patchedUnprefixed.automation.file.rrule).toBe("FREQ=DAILY;BYHOUR=10;BYMINUTE=30");
    } finally {
      cleanup();
    }
  });
});
