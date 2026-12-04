import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { automationsRequest, localAutomationsRequest, patchTomlPreservingFormat } from "./automations";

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
});
