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
          return { status: 403, body: { error: { code: "policy_refused", message: "The password is wrong.", requestId: "r1" } } };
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
      return { status: 403, headers: { get: () => "application/json" }, json: async () => ({ error: { code: "policy_refused", message: "Wrong password.", requestId: "r1" } }) };
    });
    const reply = await webAdminMessage({ type: "admin/v1/unlock", password: "pw" });
    vi.unstubAllGlobals();
    expect(reply).toEqual({ status: 403, body: { error: { code: "policy_refused", message: "Wrong password.", requestId: "r1" } } });
    expect(seen[0].url).toBe("/api/admin/v1/session:unlock");
    expect(seen[0].method).toBe("POST");
    expect(JSON.parse(seen[0].body)).toEqual({ password: "pw" });
    expect(seen[0].headers.Authorization).toBe("Bearer tok");
  });
});

// The bootstrap reads and the run that meets the idle lock; `answer` takes every other message.
const boot = (answer: (message: { type: string; [key: string]: unknown }) => { status: number; body: unknown }) =>
  connectAdmin(async message => {
    if (message.type === "admin/nodes") {
      return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } };
    }
    if (message.type === "admin/catalogue") return { status: 200, body: { actions: { "host.check": { risk: "read" } } } };
    return answer(message);
  }, true);

describe("a v1 refusal of the unlock is shown in the server's own words", () => {
  it.each([
    [429, "step_up_locked", "Too many wrong passwords. Try again in 15 minutes."],
    [403, "no_password", "This account has no password. Set one first."],
  ])("%i %s", async (status, code, said) => {
    const transport = await boot(message =>
      message.type === "admin/v1/unlock"
        ? { status, body: { error: { code, message: said, requestId: "r1" } } }
        : { status: 423, body: { locked: "idle", error: "Admin mode locked." } });
    void transport.run({ node: "primary", action: "host.check", inputs: {} });
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(await transport.unlock!("pw")).toBe(false);
    expect(transport.idleLock!().error).toBe(said);
    expect(transport.idleLock!().locked).toBe(true);
  });
});

describe("a job read over v1", () => {
  const id = "0123456789abcdef";
  const operation = (state: string, extra: object = {}) => ({
    id, node: "primary", action: "host.check", state, submittedAt: "2026-01-01T00:00:00Z", ...extra,
  });

  it.each([
    ["succeeded", {}, "done", undefined],
    ["failed", { error: { code: "action_failed", message: "The check failed." } }, "failed", "The check failed."],
  ])("reads a %s operation", async (state, extra, shown, error) => {
    const transport = await boot(message =>
      message.type === "admin/v1/operation" && message.node === "primary" && message.job === id
        ? { status: 200, body: operation(state, extra) }
        : { status: 404, body: {} });
    const job = await transport.readJob!(id);
    expect([job?.state, job?.error]).toEqual([shown, error]);
    expect(transport.jobs("primary").map(entry => entry.id)).toEqual([id]);
  });

  it("rejects a hidden or missing operation and lists no job for it", async () => {
    const transport = await boot(() => ({ status: 404, body: { error: { code: "not_found", message: "No such operation." } } }));
    await expect(transport.readJob!(id)).rejects.toThrow();
    expect(transport.jobs("primary")).toEqual([]);
  });
});

describe("a box that is locked when the page loads", () => {
  it("shows the lock, then loads the nodes once the password is accepted", async () => {
    let locked = true;
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/v1/unlock") {
        locked = false;
        return { status: 200, body: { ok: true } };
      }
      if (locked) return { status: 423, body: { locked: "idle" } };
      return message.type === "admin/nodes"
        ? { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online" }] } }
        : { status: 200, body: { actions: {} } };
    }, true);
    expect(transport.idleLock!()).toMatchObject({ locked: true, bootstrap: true });
    expect(await transport.unlock!("pw")).toBe(true);
    expect(transport.idleLock!().locked).toBe(false);
    expect(transport.nodes.map(node => node.id)).toEqual(["primary"]);
  });
});
