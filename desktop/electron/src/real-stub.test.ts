import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { hasCallOutput, messageItem, shellCallItem, startStub } from "../e2e/real-stub";
import { packagedAppExecutable } from "./real-ragon";

describe("packagedAppExecutable", () => {
  it("resolves RAGON_GATE_APP first and otherwise finds out/Ragon-linux-*/Ragon", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-pkg-test-"));
    try {
      expect(packagedAppExecutable(dir, {})).toBeNull();
      expect(packagedAppExecutable(dir, { RAGON_GATE_APP: "/custom/Ragon" })).toBe("/custom/Ragon");
      const appDir = path.join(dir, "Ragon-linux-arm64");
      fs.mkdirSync(appDir, { recursive: true });
      const exe = path.join(appDir, "Ragon");
      fs.writeFileSync(exe, "");
      expect(packagedAppExecutable(dir, {})).toBe(exe);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("real-stub scripted model server", () => {
  // The app sends nothing until `ragon login status --json` has read a node's info (tracker #4645).
  it("says who it is, as a node without accounts", async () => {
    const stub = await startStub("pong");
    try {
      const answer = await fetch(`${stub.url}/ragon/v1/info`);
      expect(answer.status).toBe(200);
      expect(await answer.json()).toEqual({ node_id: "stub-node", accounts: false });
    } finally {
      await stub.close();
    }
  });

  it("builds a shell function_call item with sandbox_permissions until call_output arrives", () => {
    const req: Record<string, unknown> = {
      tools: [{ name: "exec_command" }],
      input: [{ type: "message", role: "user" }],
    };
    const escalated = shellCallItem(req, {
      command: "printf 'ok' > approved.txt",
      sandboxPermissions: "require_escalated",
      justification: "Write target file",
    });
    expect(escalated).toEqual({
      type: "function_call",
      id: "fc-1",
      call_id: "call-1",
      name: "exec_command",
      arguments: JSON.stringify({
        cmd: "printf 'ok' > approved.txt",
        sandbox_permissions: "require_escalated",
        justification: "Write target file",
      }),
    });

    const afterOutput: Record<string, unknown> = {
      tools: [{ name: "exec_command" }],
      input: [
        { type: "message", role: "user" },
        { type: "function_call_output", call_id: "call-1", output: "done" },
      ],
    };
    expect(hasCallOutput(afterOutput)).toBe(true);
    expect(shellCallItem(afterOutput, { command: "printf 'ok' > approved.txt" })).toBeNull();

    const nextUserTurn: Record<string, unknown> = {
      tools: [{ name: "exec_command" }],
      input: [
        { type: "message", role: "user" },
        { type: "function_call_output", call_id: "call-1", output: "rejected" },
        { type: "message", role: "user" },
      ],
    };
    expect(hasCallOutput(nextUserTurn)).toBe(false);
    expect(shellCallItem(nextUserTurn, { command: "printf 'ok' > approved.txt" })).not.toBeNull();
  });

  it("streams scripted items from a responder function as well as a static string", async () => {
    const stub = await startStub((req) => shellCallItem(req, { command: "echo hi" }) ?? messageItem("finished"));
    try {
      const models = await (await fetch(`${stub.url}/v1/models`)).json();
      expect(models.data[0].id).toBe("stub-model");

      const first = await (
        await fetch(`${stub.url}/v1/responses`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ tools: [{ name: "shell_command" }], input: [] }),
        })
      ).text();
      expect(first).toContain('"type":"function_call"');
      expect(first).toContain('"name":"shell_command"');

      const second = await (
        await fetch(`${stub.url}/v1/responses`, {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({ tools: [{ name: "shell_command" }], input: [{ type: "function_call_output" }] }),
        })
      ).text();
      expect(second).toContain('"text":"finished"');
      expect(stub.requests).toHaveLength(2);
    } finally {
      await stub.close();
    }
  });
});
