import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { connectAdmin, webAdminMessage } from "../../production";
import type { AdminTransport } from "../../transport";
import contract from "../contract.fixture.json";
import { move, transportNight, WINDOW, type NightStatus } from "./api";
import { NightController } from "./controller";
import { NightView, type NightHandlers } from "./NightPage";

type Run = AdminTransport["run"];
type Answer = Awaited<ReturnType<Run>>;

const valid: NightStatus = { enabled: true, window: "22:00-06:00", queue: [{ id: "a", text: "one", status: "queued" }], finished: [], reports: ["r.md"] };

const noopHandlers: NightHandlers = {
  moveTask() {},
  saveOrder() {},
  setWindow() {},
  togglePause() {},
  readReport() {},
  decide() {},
};

function stubContractWebFetch(overrideRunBody?: unknown) {
  const web = contract.web;
  const nodeId = contract.node.id;
  const reply = (status: number, body: unknown) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  const fetchSpy = vi.fn(async (input: string | URL | Request, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.pathname + input.search : input.url;
    if (url === "/api/admin/nodes") return reply(200, web["admin/nodes"]);
    if (url === "/api/admin/catalogue") return reply(200, web["admin/catalogue"]);
    if (url.startsWith(`/api/admin/v1/nodes/${nodeId}/operations`)) return reply(200, web["admin/v1/operations"]);
    if (url === "/api/admin/run") {
      const req = JSON.parse(String(init?.body ?? "{}")) as { node?: string; action?: string };
      expect(req.node).toBe(nodeId);
      if (req.action === "night.status") {
        return reply(200, overrideRunBody ?? web["run/night.status"]);
      }
    }
    return reply(404, { error: "not_found" });
  });
  vi.stubGlobal("localStorage", { getItem: (key: string) => (key === "ragon.account.token" ? "contract-bearer" : null) });
  vi.stubGlobal("fetch", fetchSpy);
  return fetchSpy;
}

function fake(opts: { read?: unknown; ids?: string[]; answer?: unknown } = {}) {
  const runs: { action: string; inputs?: Record<string, string> }[] = [];
  const transport = {
    catalogue: () => (opts.ids ?? ["night.enable", "night.pause", "night.resume"]).map(id => ({ id })),
    read: async () => ("read" in opts ? opts.read : valid),
    run: async (request: { action: string; inputs?: Record<string, string> }) => {
      runs.push(request);
      return (opts.answer ?? { ok: true }) as Answer;
    },
  } as unknown as AdminTransport;
  return { api: transportNight(transport, "n1"), runs };
}

describe("night api", () => {
  it("returns a valid status and rejects malformed ones", async () => {
    expect(await fake().api.status()).toEqual(valid);
    for (const bad of [null, { ...valid, enabled: "yes" }, { ...valid, window: 3 }, { ...valid, queue: [{ id: 1 }] },
      { ...valid, finished: "x" }, { ...valid, reports: [1] }]) {
      await expect(fake({ read: bad }).api.status()).rejects.toThrow();
    }
  });

  it("runs the published actions with their inputs", async () => {
    const { api, runs } = fake();
    await api.setWindow("20:00-08:00");
    await api.pause("2h");
    await api.resume();
    expect(runs.map(r => r.action)).toEqual(["night.enable", "night.pause", "night.resume"]);
    expect(runs[0].inputs).toEqual({ window: "20:00-08:00" });
    expect(runs[1].inputs).toEqual({ for: "2h" });
    expect(fake().api.reorder).toBeUndefined();
  });

  it("fails when the action is missing, step-up is needed or the answer is not ok", async () => {
    await expect(fake({ ids: [] }).api.resume()).rejects.toThrow();
    await expect(fake({ answer: { stepUp: "required", risk: "risky" } }).api.resume()).rejects.toThrow();
    await expect(fake({ answer: { ok: false } }).api.resume()).rejects.toThrow();
    await expect(fake({ answer: { ok: true, greyed: true } }).api.resume()).rejects.toThrow();
  });

  it("matches only well-formed windows", () => {
    expect(WINDOW.test("00:00-23:59")).toBe(true);
    for (const bad of ["24:00-06:00", "22:60-06:00", "22:00", "2200-0600"]) expect(WINDOW.test(bad)).toBe(false);
  });

  it("moves one entry and leaves the ends alone", () => {
    const ids = ["a", "b", "c"];
    expect(move(ids, 0, 1)).toEqual(["b", "a", "c"]);
    expect(move(ids, 2, -1)).toEqual(["a", "c", "b"]);
    expect(move(ids, 0, -1)).toBe(ids);
    expect(move(ids, 2, 1)).toBe(ids);
    expect(move(ids, 5, -1)).toBe(ids);
    expect(ids).toEqual(["a", "b", "c"]);
  });

  it("reads the real AdminRunner night.status answer through ragon web and renders NightView", async () => {
    const fetchSpy = stubContractWebFetch();
    try {
      const transport = await connectAdmin(webAdminMessage, true);
      expect(transport.primary).toBe(contract.node.id);
      const api = transportNight(transport, contract.node.id);
      const controller = new NightController(api, contract.node.id);
      await controller.load();
      const status = controller.state.status!;
      expect(status.enabled).toBe(true);
      expect(status.window).toBe("22:00-06:00");
      expect(status.pausedUntil).toBe("2100-01-01T00:00:00+00:00");
      expect(status.queue).toEqual([
        { id: "t1", status: "queued", text: "Check the build" },
        { id: "t2", status: "interrupted", text: "Rerun the slow suite" },
      ]);
      expect(status.finished).toEqual([{ id: "t0", status: "done", text: "Earlier job", decision: "taken" }]);
      expect(status.reports).toEqual(["2026-12-01.md"]);

      const html = render(
        h(NightView, {
          status,
          order: controller.state.order,
          node: contract.node.name,
          handlers: noopHandlers,
        }),
      );
      expect(html).toContain("Night Shift is on. Paused until 2100-01-01T00:00:00+00:00.");
      expect(html).toContain("Resume");
      expect(html).toContain("Check the build (queued)");
      expect(html).toContain("Rerun the slow suite (interrupted)");
      expect(html).toContain("2026-12-01.md");
      expect(html).toContain("Earlier job (done) · taken");
      expect(fetchSpy.mock.calls.some(call => call[0] === "/api/admin/run")).toBe(true);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("rejects night.status through ragon web when a Python runner field is renamed", async () => {
    const baseEnvelope = contract.web["run/night.status"];
    const baseFields = baseEnvelope.result.fields;
    const renamedCases: Record<string, unknown>[] = [
      { ...baseFields, active: baseFields.enabled, enabled: undefined },
      { ...baseFields, hours: baseFields.window, window: undefined },
      { ...baseFields, paused_until: baseFields.pausedUntil, pausedUntil: undefined },
      {
        ...baseFields,
        queue: baseFields.queue.map(({ text, ...rest }) => ({ ...rest, task: text })),
      },
      {
        ...baseFields,
        finished: baseFields.finished.map(({ text, ...rest }) => ({ ...rest, task: text })),
      },
      { ...baseFields, reportFiles: baseFields.reports, reports: undefined },
    ];

    for (const [index, mutatedFields] of renamedCases.entries()) {
      const mutatedEnvelope = {
        ...baseEnvelope,
        result: { ...baseEnvelope.result, fields: mutatedFields },
      };
      stubContractWebFetch(mutatedEnvelope);
      try {
        const transport = await connectAdmin(webAdminMessage, true);
        const api = transportNight(transport, contract.node.id);
        if (index === 2) {
          // Renaming pausedUntil -> paused_until loses the pause banner and Resume button in NightView.
          const status = await api.status();
          const html = render(
            h(NightView, {
              status,
              order: status.queue.map(task => task.id),
              node: contract.node.name,
              handlers: noopHandlers,
            }),
          );
          expect(status.pausedUntil).toBeUndefined();
          expect(html).not.toContain("Paused until");
        } else {
          await expect(api.status()).rejects.toThrow();
        }
      } finally {
        vi.unstubAllGlobals();
      }
    }
  });
});
