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
