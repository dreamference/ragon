import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { PowerBody } from "./PowerPage";
import { mockPower, powerRefusal, requestPower, restartService } from "./powerFlow";

const running = [{ id: "j1", node: "n1", label: "x", state: "running" as const, log: [] }];
const cancelled = [{ id: "j0", node: "n1", label: "x", state: "cancelled" as const, log: [] }];

describe("A45 power", () => {
  it("is refused while a mocked job runs and sends nothing", async () => {
    const t = mockPower({ jobs: running });
    const state = await requestPower(t, "n1", "reboot");
    expect(state).toMatchObject({ phase: "refused", running: ["j1"] });
    expect(t.calls).toEqual([]);
  });
  it("is allowed with force, and force reaches the action", async () => {
    const t = mockPower({ jobs: running });
    expect((await requestPower(t, "n1", "shutdown", true)).phase).toBe("sent");
    expect(t.calls).toEqual([{ node: "n1", action: "node.shutdown", inputs: { name: "n1", force: true } }]);
  });
  it("runs unforced when no job runs, with force false", async () => {
    const t = mockPower({ jobs: cancelled });
    expect((await requestPower(t, "n1", "reboot")).phase).toBe("sent");
    expect(t.calls[0]).toMatchObject({ action: "node.reboot", inputs: { force: false } });
  });
  it("an unreadable job list refuses unless forced", async () => {
    const t = { ...mockPower(), jobs: async () => { throw new Error("x"); } };
    expect((await requestPower(t, "n1", "reboot")).phase).toBe("refused");
    expect((await requestPower(t, "n1", "reboot", true)).phase).toBe("sent");
  });
  it("a failing call is a failure line, a step-up is passed on", async () => {
    expect((await requestPower(mockPower({ reject: true }), "n1", "reboot")).phase).toBe("failed");
    const t = { ...mockPower(), call: async () => ({ stepUp: "required" as const, risk: "danger" as const }) };
    expect(await requestPower(t, "n1", "reboot")).toEqual({ phase: "step-up", risk: "danger" });
  });
  it("restarts only a service from the node's list", async () => {
    const t = mockPower();
    expect((await restartService(t, "n1", "web")).phase).toBe("sent");
    expect(t.calls[0]).toMatchObject({ action: "services.restart", inputs: { node: "n1", service: "web" } });
    expect((await restartService(t, "n1", "sshd")).phase).toBe("failed");
    expect(t.calls).toHaveLength(1);
  });
  it("renders the refusal and the force note", async () => {
    const state = await requestPower(mockPower({ jobs: running }), "n1", "reboot");
    const noop = () => {};
    const html = render(h(PowerBody, { node: "n1", state, force: true, onForce: noop, onReboot: noop, onShutdown: noop }));
    expect(html).toContain("1 job is running on n1");
    expect(html).toContain("Forcing ends the running jobs");
    expect(html).toContain("Shut down");
  });
});

it("checks for running work before opening the power confirmation", async () => {
  const transport = mockPower({ jobs: running });
  expect(await powerRefusal(transport.jobs, "n1", false)).toMatchObject({ phase: "refused", running: ["j1"] });
  expect(transport.calls).toEqual([]);
  expect(await powerRefusal(transport.jobs, "n1", true)).toBeNull();
});

describe("the running-jobs read of the power page", () => {
  it("lists the node's running operations over v1, with the session's token", async () => {
    const seen: { url: string; headers: Record<string, string> }[] = [];
    vi.stubGlobal("localStorage", { getItem: () => "tok" });
    vi.stubGlobal("fetch", async (url: string, init: { headers: Record<string, string> }) => {
      seen.push({ url, headers: init.headers });
      return { status: 200, headers: { get: () => "application/json" }, json: async () => ({ items: [] }) };
    });
    const { webAdminMessage } = await import("../../production");
    const node = "3f2b8c1e-4d5a-4b6c-8d7e-9f0a1b2c3d4e";
    const reply = await webAdminMessage({ type: "admin/v1/operations", node, state: "running" });
    vi.unstubAllGlobals();
    expect(reply).toEqual({ status: 200, body: { items: [] } });
    expect(seen[0].url).toBe(`/api/admin/v1/nodes/${node}/operations?pageSize=200&state=running`);
    expect(seen[0].headers.Authorization).toBe("Bearer tok");
  });
});

describe("work that blocks an unforced power cut", () => {
  // The server's list: a state it is asked for is matched exactly.
  const connect = async (state: string) => {
    const { connectAdmin } = await import("../../production");
    return connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: "n1", nodes: [{ id: "n1", name: "n1", state: "online" }] } };
      if (message.type === "admin/v1/operations") {
        const items = [{ id: "j1", node: "n1", action: "host.update", state }];
        return { status: 200, body: { items: items.filter(item => message.state === undefined || item.state === message.state) } };
      }
      return { status: 200, body: { actions: {} } };
    }, true);
  };

  it.each(["queued", "running", "cancelling"])("a %s operation refuses a reboot and a shutdown", async state => {
    const transport = await connect(state);
    for (const verb of ["reboot", "shutdown"] as const) {
      const t = { ...mockPower(), jobs: (node: string) => transport.runningJobs!(node) };
      expect(await requestPower(t, "n1", verb)).toMatchObject({ phase: "refused", running: ["j1"] });
      expect(t.calls).toEqual([]);
    }
  });

  it.each(["succeeded", "failed", "cancelled", "interrupted"])("a %s operation does not", async state => {
    const transport = await connect(state);
    expect(await transport.runningJobs!("n1")).toEqual([]);
  });
});
