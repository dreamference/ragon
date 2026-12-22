import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { mockPrimary, type AdminTransport, type Request, type Result, type Session } from "../../transport";
import { currentFailure, serverLogsOf } from "./ServerPage";
import { StartRecovery } from "./StartRecovery";
import { otherPort, remedies, smallerContext, startFailureOf } from "./startFailure";

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

describe("R3 start-failure recovery", () => {
  it("reads only the three cause names from server.logs", () => {
    expect(startFailureOf({ events: [], failure: "memory" })).toBe("memory");
    expect(startFailureOf({ failure: "port" })).toBe("port");
    expect(startFailureOf({ failure: "gpu" })).toBe("gpu");
    for (const bad of [{ failure: "disk" }, { failure: 3 }, {}, null, "memory", undefined]) expect(startFailureOf(bad)).toBeUndefined();
  });

  it("keeps a named failure when the node cannot read its events, and fails the read when it has neither", () => {
    expect(serverLogsOf({ failure: "memory", failed_context: 8192, failed_port: 8001, failed_settings: {}, min_context: 256 }))
      .toEqual({ events: undefined, failure: "memory", attempt: { failedContext: 8192, failedPort: 8001, failedSettings: {}, minContext: 256 } });
    expect(serverLogsOf({ events: ["start", "unknown"] })).toEqual({ events: ["start"], failure: undefined, attempt: {} });
    expect(() => serverLogsOf({})).toThrow();
    expect(() => serverLogsOf({ failure: "disk" })).toThrow();
  });

  it("offers no retry from an old reply once a later read has failed", () => {
    const value = serverLogsOf({ events: ["oom"], failure: "memory", failed_context: 8192 });
    expect(currentFailure({ phase: "complete", value })).toMatchObject({ failure: "memory", attempt: { failedContext: 8192 } });
    expect(currentFailure({ phase: "failed", value }).failure).toBeUndefined();
    expect(currentFailure({ phase: "pending" }).failure).toBeUndefined();
    // Retrying a failed read is pending again with the old reply still cached.
    expect(currentFailure({ phase: "pending", value }).failure).toBeUndefined();
  });

  const at = (failedPort: unknown, failedContext?: unknown, failedSettings: unknown = {}, minContext: unknown = 256) =>
    ({ failedPort, failedContext, failedSettings, minContext });
  const inputsOf = (...args: Parameters<typeof remedies>) => remedies(...args).map(item => item.inputs);

  it("maps each cause to its retry as typed server.start inputs", () => {
    expect(inputsOf("memory", at(8000, 65_536))).toEqual([{ maxContext: 32_768, port: 8000 }, { noDraft: true, port: 8000 }]);
    expect(inputsOf("port", at(8000))).toEqual([{ port: 8001 }]);
    expect(inputsOf("gpu", at(8000))).toEqual([{ noDraft: true, port: 8000 }]);
    expect(inputsOf(undefined, at(8000))).toEqual([]);
  });

  it("repeats the failed attempt's settings in every retry", () => {
    const settings = { engine: "sglang", maxContext: 65_536, noGate: true };
    expect(inputsOf("memory", at(8000, 65_536, settings))).toEqual([
      { ...settings, maxContext: 32_768, port: 8000 }, { ...settings, noDraft: true, port: 8000 }]);
    expect(inputsOf("gpu", at(8000, 65_536, settings))).toEqual([{ ...settings, noDraft: true, port: 8000 }]);
    expect(inputsOf("port", at(8000, 65_536, settings))).toEqual([{ ...settings, port: 8001 }]);
    expect(inputsOf("gpu", at(8000, undefined, { noDraft: true }))).toEqual([]);
    expect(inputsOf("memory", at(8000, 65_536, { noDraft: true }))).toEqual([{ noDraft: true, maxContext: 32_768, port: 8000 }]);
  });

  it("offers no retry for an attempt it cannot repeat", () => {
    for (const settings of [undefined, null, "x", [], { model: "other" }, { engine: "vllm" }, { maxContext: 1 }, { noGate: "yes" }]) {
      for (const cause of ["memory", "gpu", "port"] as const) {
        expect(remedies(cause, { failedPort: 8000, failedContext: 65_536, failedSettings: settings, minContext: 256 })).toEqual([]);
      }
    }
  });

  it("offers no context below the platform's smallest", () => {
    expect(smallerContext(32_768, 32_768)).toBeUndefined();
    expect(smallerContext(40_000, 32_768)).toBe(32_768);
    expect(smallerContext(262_144, 32_768)).toBe(131_072);
    expect(remedies("memory", at(8000, 32_768, {}, 32_768)).map(r => r.key)).toEqual(["no-drafter"]);
    expect(remedies("memory", at(8000, 65_536, {}, undefined)).map(r => r.key)).toEqual(["smaller-context", "no-drafter"]);
  });

  it("falls back safely when the status names no context or port", () => {
    for (const bound of [undefined, 256, 200, 1.5, 4_194_305, "8192"]) {
      expect(smallerContext(bound)).toBeUndefined();
      expect(remedies("memory", at(8000, bound)).map(r => r.key)).toEqual(["no-drafter"]);
    }
    expect(smallerContext(257)).toBe(256);
    expect(smallerContext(8192)).toBe(4096);
    expect(otherPort(undefined)).toBeUndefined();
    expect(otherPort(80)).toBeUndefined();
    expect(otherPort(65_535)).toBe(65_534);
    expect(remedies("port", at(undefined))).toEqual([]);
  });

  it("offers no retry for any cause without a valid failed port", () => {
    for (const cause of ["memory", "gpu", "port"] as const) {
      for (const port of [undefined, null, true, "8000", 8000.5, 0, 80, 65_536]) {
        expect(remedies(cause, at(port, 65_536))).toEqual([]);
      }
    }
  });

  it("moves past the port the failed attempt used, not the configured one", () => {
    expect(inputsOf("port", at(8001))).toEqual([{ port: 8002 }]);
  });

  it("offers the buttons only after a failure and only when the node can start", () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const start = transport.catalogue(node.id).find(action => action.id === "server.start");
    const show = (failure: "memory" | "port" | "gpu" | undefined, action: typeof start | null = start) => render(h(StartRecovery, {
      failure, attempt: at(8000, 8192), start: action ?? undefined, node, session: admin, transport, openJob: () => {},
    }));
    expect(show(undefined)).toBe("");
    expect(show("memory", null)).toBe("");
    const memory = show("memory");
    expect(memory).toContain("the host is short of memory");
    expect(memory).toContain("Start with a smaller context (4,096 tokens)");
    expect(memory).toContain("Start without the drafter");
    expect(show("port")).toContain("Start on port 8001");
    expect(show("gpu")).toContain("the GPU is taken");
  });

  it("shows and sends the whole retry at confirmation, step-up and run", async () => {
    const seen: Request[] = [];
    const base = mockPrimary();
    const record = async (request: Request): Promise<Result> => { seen.push(request); return { summary: "ok" }; };
    const transport: AdminTransport = { ...base, run: record,
      stepUp: async (request: Request) => { seen.push(request); return "token"; } };
    const node = base.nodes[0];
    const start = base.catalogue(node.id).find(action => action.id === "server.start")!;
    const element = StartRecovery({ failure: "memory", attempt: at(8001, 65_536, { engine: "sglang", noGate: true }), start,
      node, session: admin, transport, openJob: () => {} }) as { props: { children: unknown[] } };
    const forms = (element.props.children as unknown[]).flat().filter(Boolean) as Array<{ props: { transport?: AdminTransport; action?: typeof start } }>;
    const retry = forms.find(child => child.props.action?.label.startsWith("Start with a smaller"))!;
    expect(retry.props.action!.command({})).toBe("ragon-admin server start --port 8001 --max-context 32768 --engine sglang --no-gate");
    const request = { node: node.id, action: "server.start", inputs: { port: 8000 } };
    await retry.props.transport!.stepUp(request, "proof");
    await retry.props.transport!.run(request);
    const inputs = { engine: "sglang", noGate: true, port: 8001, maxContext: 32_768 };
    expect(seen).toEqual([{ ...request, inputs }, { ...request, inputs }]);
  });
});
