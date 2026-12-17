import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { AdminLayout } from "../../AdminShell";
import { connectAdmin, webAdminMessage } from "../../production";
import type { Session } from "../../transport";

const admin: Session = {
  reachable: true,
  accounts: true,
  local: false,
  signedIn: true,
  user: "ana",
  role: "admin",
  apiKey: false,
};

describe("F7 durable jobs view, drawer cancel/retry, and C12b 423 idle-lock dialog", () => {
  it("C12b shows native password unlock dialog on 423 with real account password wording, preserves area and node, and retries after unlock", async () => {
    let locked = true;
    let runCalls = 0;

    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return {
          status: 200,
          body: {
            primary: "primary",
            nodes: [
              { id: "primary", name: "Primary", state: "online" },
              { id: "member", name: "Member", state: "online" },
            ],
          },
        };
      }
      if (message.type === "admin/catalogue") {
        return { status: 200, body: { actions: { "host.check": { risk: "read" } } } };
      }
      if (message.type === "admin/jobs") {
        return { status: 200, body: { jobs: [] } };
      }
      if (message.type === "admin/v1/unlock") {
        if (message.password !== "correct-horse") {
          return { status: 403, body: { error: "The password is wrong." } };
        }
        locked = false;
        return { status: 200, body: { ok: true } };
      }
      if (message.type === "admin/run") {
        runCalls += 1;
        if (locked) {
          return {
            status: 423,
            body: {
              locked: "idle",
              error: "Admin mode locked after 30 minutes without activity. Type your password to continue.",
            },
          };
        }
        return {
          status: 200,
          body: { ok: true, result: { summary: "All host checks passed.", fields: { ok: true, checks: [] } } },
        };
      }
      return { status: 404, body: {} };
    }, true);

    const pendingRun = transport.run({ node: "member", action: "host.check", inputs: {} });
    await new Promise(resolve => setTimeout(resolve, 0));

    expect(transport.idleLock!().locked).toBe(true);
    expect(runCalls).toBe(1);

    const lockedShellHtml = render(
      h(AdminLayout, {
        session: admin,
        transport,
        modes: null,
        phone: false,
        initialArea: "host",
        initialNode: "member",
      }),
    );
    expect(lockedShellHtml).toContain("Host on Member");
    expect(lockedShellHtml).toContain("Your account password");
    expect(lockedShellHtml).not.toContain("Enter a sample password");
    expect(lockedShellHtml).toContain('data-admin-control="idle-unlock-password"');

    expect(await transport.unlock!("wrong-pass")).toBe(false);
    expect(transport.idleLock!().locked).toBe(true);
    expect(transport.idleLock!().error).toBe("The password is wrong.");

    expect(await transport.unlock!("correct-horse")).toBe(true);
    expect(transport.idleLock!().locked).toBe(false);

    const result = await pendingRun;
    expect(result).toEqual({ summary: "All host checks passed.", fields: { ok: true, checks: [] } });
    expect(runCalls).toBe(2);
  });

});

describe("the idle lock's unlock over v1", () => {
  it("posts the password to the session unlock route with the account token and answers its status", async () => {
    const seen: { url: string; method: string; body: string; headers: Record<string, string> }[] = [];
    vi.stubGlobal("localStorage", { getItem: () => "tok" });
    vi.stubGlobal("fetch", async (url: string, init: { method: string; body: string; headers: Record<string, string> }) => {
      seen.push({ url, ...init });
      return { status: 403, headers: { get: () => "application/json" }, json: async () => ({ error: "Wrong password." }) };
    });
    const reply = await webAdminMessage({ type: "admin/v1/unlock", password: "pw" });
    vi.unstubAllGlobals();
    expect(reply).toEqual({ status: 403, body: { error: "Wrong password." } });
    expect(seen[0].url).toBe("/api/admin/v1/session:unlock");
    expect(seen[0].method).toBe("POST");
    expect(JSON.parse(seen[0].body)).toEqual({ password: "pw" });
    expect(seen[0].headers.Authorization).toBe("Bearer tok");
  });
});

const NODES = { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }, { id: "member", name: "Member", state: "online" }] };
const CATALOGUE = { messages: { "admin/v1/operations": {} }, actions: { "dashboard.summary": { risk: "read" }, "diag.bundle": { risk: "read" }, "backup.now": { risk: "change" } } };
const operation = (id: string, node: string, action: string, state: string) =>
  ({ id, node, action, state, cancellable: true, submittedAt: "2026-12-16T09:00:00Z", startedAt: "2026-12-16T09:00:01Z", endedAt: null });

describe("the jobs list and cancel over v1's operations", () => {
  it("lists each node's operations (succeeded is done) and pages them", async () => {
    const asked: string[] = [];
        const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      if (message.type === "admin/v1/operations") {
        asked.push(`${String(message.node)}:${String(message.pageToken ?? "")}`);
        if (message.node === "member") {
          return { status: 200, body: { items: [operation("fedcba9876543210", "member", "backup.now", "succeeded")] } };
        }
        return message.pageToken
          ? { status: 200, body: { items: [operation("0123456789abcdef", "primary", "diag.bundle", "running")] } }
          : { status: 200, body: { items: [], nextPageToken: "more" } };
      }
      return { status: 404, body: {} };
    }, true);
    expect(transport.idleLock!().locked).toBe(false);
    await transport.refreshJobs!();
    expect(asked.slice(1)).toEqual(["primary:", "primary:more", "member:"]);
    expect(transport.jobs("primary")[0].state).toBe("running");
    expect(transport.jobs("member")[0].state).toBe("done");
    expect(transport.jobs("member")[0].label).toBe("Back up now");
  });

  it("opens locked when the load's operations read answers 423", async () => {
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      return message.type === "admin/v1/operations" ? { status: 423, body: { locked: "idle" } } : { status: 404, body: {} };
    }, true);
    expect(transport.idleLock!().locked).toBe(true);
  });

  it("cancels over v1: cancelling on a 202, and the job goes back with the reason on a refusal", async () => {
    let answer: { status: number; body: unknown } = { status: 404, body: { error: { code: "not_found", message: "No such operation." } } };
    const seen: Record<string, unknown>[] = [];
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: NODES };
      if (message.type === "admin/catalogue") return { status: 200, body: CATALOGUE };
      if (message.type === "admin/v1/operations") {
        return { status: 200, body: { items: message.node === "primary" ? [operation("0123456789abcdef", "primary", "diag.bundle", "running")] : [] } };
      }
      if (message.type === "admin/v1/cancel") {
        seen.push(message);
        return answer;
      }
      return { status: 404, body: {} };
    }, true);
    await transport.refreshJobs!();
    await expect(transport.cancelJob!("0123456789abcdef")).rejects.toThrow();
    expect(transport.jobs("primary")[0].state).toBe("running");
    answer = { status: 202, body: { ...operation("0123456789abcdef", "primary", "diag.bundle", "cancelling") } };
    await transport.cancelJob!("0123456789abcdef");
    expect(transport.jobs("primary")[0].state).toBe("cancelling");
    expect(seen.map(message => [message.node, message.job, typeof message.nonce])).toEqual([["primary", "0123456789abcdef", "string"], ["primary", "0123456789abcdef", "string"]]);
  });

  it("posts a cancel to the operation's :cancel route with the request's key", async () => {
    const seen: { url: string; method: string; headers: Record<string, string> }[] = [];
    vi.stubGlobal("localStorage", { getItem: () => null });
    vi.stubGlobal("fetch", async (url: string, init: { method: string; headers: Record<string, string> }) => {
      seen.push({ url, ...init });
      return { status: 202, headers: { get: () => "application/json" }, json: async () => ({}) };
    });
    const node = "3f2b8c1e-4d5a-4b6c-8d7e-9f0a1b2c3d4e";
    await webAdminMessage({ type: "admin/v1/cancel", node, job: "0123456789abcdef", nonce: "8d0f7780-8536-41ef-a2e5-6d8f0c2c1a40" });
    await webAdminMessage({ type: "admin/v1/operations", node });
    vi.unstubAllGlobals();
    expect(seen[0]).toMatchObject({ url: `/api/admin/v1/nodes/${node}/operations/0123456789abcdef:cancel`, method: "POST" });
    expect(seen[0].headers["Idempotency-Key"]).toBe("8d0f7780-8536-41ef-a2e5-6d8f0c2c1a40");
    expect(seen[1]).toMatchObject({ url: `/api/admin/v1/nodes/${node}/operations?pageSize=200`, method: "GET" });
  });
});
