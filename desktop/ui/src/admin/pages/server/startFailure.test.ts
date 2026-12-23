// @vitest-environment happy-dom
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { SERVER_ROOT_ACTIONS } from "../../nodeCommands";
import { mockPrimary, type AdminTransport, type Request, type Session } from "../../transport";
import { currentFailure, serverLogsOf } from "./ServerPage";
import { StartRecovery } from "./StartRecovery";
import { otherPort, remedies as offered, smallerContext, startFailureOf } from "./startFailure";

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// What a primary of this release lists for `server.start`, as far as a retry goes; an older one lacks the last two.
const olderPrimary = ["port", "engine", "noGate"];
const thisPrimary = [...olderPrimary, "maxContext", "noDraft"];
const remedies = (...[failure, attempt, accepts = thisPrimary]: Parameters<typeof offered>) => offered(failure, attempt, accepts);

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

  it("offers only retries the connected primary accepts whole", () => {
    expect(inputsOf("memory", at(8000, 65_536), olderPrimary)).toEqual([]);
    expect(inputsOf("gpu", at(8000), olderPrimary)).toEqual([]);
    expect(inputsOf("port", at(8000), olderPrimary)).toEqual([{ port: 8001 }]);
    expect(inputsOf("port", at(8000, 65_536, { engine: "sglang", noGate: true }), olderPrimary)).toEqual([{ engine: "sglang", noGate: true, port: 8001 }]);
    // The changed input is known, a repeated one is not.
    expect(inputsOf("port", at(8000, 65_536, { maxContext: 65_536 }), olderPrimary)).toEqual([]);
    expect(inputsOf("memory", at(8000, 65_536), [...olderPrimary, "maxContext"])).toEqual([{ maxContext: 32_768, port: 8000 }]);
    expect(offered("port", at(8000))).toEqual([]);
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
    const { attempt, failure } = serverLogsOf({ failure: "memory", failed_port: 8000, failed_context: 32_768,
      failed_settings: {}, min_context: 32_768 });
    expect(remedies(failure, attempt).map(r => r.key)).toEqual(["no-drafter"]);
    expect(remedies("memory", { failedPort: 8000, failedContext: 32_768, failedSettings: {} }).map(r => r.key)).toEqual(["no-drafter"]);
  });

  it("falls back safely when the status names no context or port", () => {
    for (const bound of [undefined, 256, 200, 1.5, 4_194_305, "8192"]) {
      expect(smallerContext(bound, 256)).toBeUndefined();
      expect(remedies("memory", at(8000, bound)).map(r => r.key)).toEqual(["no-drafter"]);
    }
    expect(smallerContext(257, 256)).toBe(256);
    expect(smallerContext(8192, 256)).toBe(4096);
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
    const start = { ...transport.catalogue(node.id).find(action => action.id === "server.start")!, accepts: thisPrimary };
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
    expect(show("memory", { ...start, accepts: olderPrimary })).toBe("");
  });

  it("shows a failure without the platform's smallest context, and no context retry", () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const start = { ...transport.catalogue(node.id).find(action => action.id === "server.start")!, accepts: thisPrimary };
    const show = (failure: string, failed_settings: Record<string, unknown> = {}) => {
      const logs = serverLogsOf({ events: ["die"], failure, failed_port: 8000, failed_context: 65_536, failed_settings });
      expect(logs.events).toEqual(["die"]);
      return render(h(StartRecovery, {
        ...currentFailure({ phase: "complete", value: logs }), start, node, session: admin, transport, openJob: () => {},
      }));
    };
    const port = show("port");
    expect(port).toContain("the port is busy");
    expect(port).toContain("Start on port 8001");
    const memory = show("memory");
    expect(memory).toContain("the host is short of memory");
    expect(memory).toContain("Start without the drafter");
    expect(memory).not.toContain("smaller context");
    // Without a drafter to leave out there is no retry at all; the cause is still named.
    expect(show("memory", { noDraft: true })).toBe('<p role="status">The last start failed: the host is short of memory.</p>');
  });

  it("shows each retry as the whole command to type, with its effect and no button, while the web server refuses a start", () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const start = { ...transport.catalogue(node.id).find(action => action.id === "server.start")!, accepts: thisPrimary };
    const settings = { engine: "sglang", noGate: true };
    const html = render(h(StartRecovery, {
      failure: "memory", attempt: at(8001, 65_536, settings), start, node, session: admin, transport, openJob: () => {},
    }));
    expect(html).toContain("<output>ragon-admin server start --port 8001 --max-context 32768 --engine sglang --no-gate</output>");
    expect(html).toContain("<output>ragon-admin server start --port 8001 --no-draft --engine sglang --no-gate</output>");
    expect(html.match(/The model gate will be off\./g)).toHaveLength(2);
    expect(html).toContain('data-admin-command="server.start"');
    expect(html).not.toContain("data-admin-action");
    expect(html).not.toContain("<form");
  });

  it("confirms, once the web server runs a start, the exact port retry, including replayed settings, after a changed attempt", async () => {
    const runs: { request: Request; token?: string }[] = [];
    const proofs: Request[] = [];
    const base = mockPrimary();
    const transport: AdminTransport = { ...base,
      run: async (request, token) => {
        runs.push({ request, token });
        return token ? { summary: "ok" } : { stepUp: "required", risk: "danger" };
      },
      stepUp: async request => { proofs.push(request); return "confirmed"; },
    };
    const node = base.nodes[0];
    const start = { ...base.catalogue(node.id).find(action => action.id === "server.start")!, accepts: thisPrimary };
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const show = (attempt: Parameters<typeof StartRecovery>[0]["attempt"]) => act(() => root.render(h(StartRecovery, {
      failure: "port", attempt, start, node, session: admin, transport, openJob: () => {},
    })));
    const dialog = () => host.querySelector("dialog");
    const served = SERVER_ROOT_ACTIONS as Set<string>;
    served.add("server.start");
    const open = () => act(() => host.querySelector<HTMLButtonElement>(".admin-action form button")!.click());
    const confirmButton = () => dialog()!.querySelector<HTMLButtonElement>(".dialog-buttons button:last-child")!;
    try {
      show(at(8000, 8192, { engine: "ragon", maxContext: 8192 }));
      open();
      expect(dialog()?.querySelector("code")?.textContent).toBe("ragon-admin server start --port 8001 --max-context 8192 --engine ragon");

      const settings = { engine: "sglang", maxContext: 32_768, noDraft: true, noGate: true };
      show(at(9000, 32_768, settings));
      expect(dialog()).toBeNull();
      expect(runs).toEqual([]);
      open();
      const command = "ragon-admin server start --port 9001 --max-context 32768 --no-draft --engine sglang --no-gate";
      expect(dialog()?.querySelector("code")?.textContent).toBe(command);
      expect(dialog()?.textContent).toContain("The model gate will be off.");
      show(at(9000, 32_768, { ...settings }));
      expect(dialog()?.querySelector("code")?.textContent).toBe(command);

      await act(async () => { confirmButton().click(); });
      expect(dialog()?.querySelector("code")?.textContent).toBe(command);
      const input = dialog()!.querySelector<HTMLInputElement>('input[type="password"]')!;
      act(() => {
        Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")!.set!.call(input, "sample-proof");
        input.dispatchEvent(new window.Event("input", { bubbles: true }));
      });
      expect(confirmButton().disabled).toBe(false);
      await act(async () => { confirmButton().click(); });
      const request = { node: node.id, action: "server.start", inputs: { ...settings, port: 9001 } };
      expect(proofs).toEqual([request]);
      expect(runs).toEqual([{ request, token: undefined }, { request, token: "confirmed" }]);
    } finally {
      served.delete("server.start");
      act(() => root.unmount());
      host.remove();
    }
  });
});
