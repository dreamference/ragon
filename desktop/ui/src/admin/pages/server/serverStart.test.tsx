// @vitest-environment happy-dom
// Start, Restart and the retries of a failed start on the real Server page over the app's own transport; only the
// node's answers are stood in for. The web server runs no `server.start` today, so the page gives the command to
// type: those tests press Copy and read the clipboard. The other half lets the web server run it, as the page is
// built to do, and presses the buttons through the confirmation.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SERVER_ROOT_ACTIONS } from "../../nodeCommands";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { fakeNode, PRIMARY } from "../fakeNode.testkit";
import { ServerPage } from "./ServerPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
const job = "a1b2c3d4e5f60718";
/** The switches a start must name, as the app sends them when nobody set them. */
const off = { enableAutoToolChoice: false, noDiffusion: false, noGate: false, tensorize: false };

let host: HTMLDivElement;
let root: Root;
let fake: ReturnType<typeof fakeNode>;
let copied: string[];
let opened: string[];
let status: Record<string, unknown> | undefined;
let logs: Record<string, unknown> | undefined;
let refused: boolean;

const sections = (selector: string) => [...host.querySelectorAll<HTMLElement>(selector)];
const recovery = () => host.querySelector<HTMLElement>('section[aria-label="Retry the failed start"]');
const tail = () => host.querySelector('pre[aria-label="Live server events"]')!.textContent!.trim();
const dialog = () => document.body.querySelector("dialog");
const button = (within: ParentNode, label: string) => {
  const found = [...within.querySelectorAll("button")].filter(item => item.textContent === label);
  expect(found, `button ${label}`).toHaveLength(1);
  return found[0];
};
const press = (within: ParentNode, label: string) => act(async () => button(within, label).click());
const until = (check: () => void) => vi.waitFor(async () => { await act(async () => {}); check(); });
const confirm = async () => {
  const buttons = dialog()!.querySelectorAll<HTMLButtonElement>(".dialog-buttons button");
  await act(async () => buttons[buttons.length - 1].click());
};
/** What each command row shows, in page order. */
const commands = (within: ParentNode) => [...within.querySelectorAll("[data-admin-command] output")].map(row => row.textContent);

async function show(unlisted: string[] = []): Promise<void> {
  fake = fakeNode({
    risks: { status: "read", "server.logs": "read", "server.start": "risky", "server.stop": "risky" },
    read: action => action === "status" ? status : action === "server.logs" ? logs : undefined,
    act: () => ({ summary: "started" }),
  });
  const send: typeof fake.send = async message => {
    // The node refuses a change of an account without the right.
    if (refused && (message as Record<string, unknown>).type === "admin/run") return { status: 403, body: { error: "forbidden" } };
    const answer = await fake.send(message);
    const m = message as Record<string, unknown>;
    // The primary lists what a start may carry, and answers one with the job that runs it.
    if (m.type === "admin/catalogue") {
      const { actions } = answer.body as { actions: Record<string, object> };
      const inputs = Object.fromEntries(["port", "maxContext", "noDraft", "engine", "noGate"].map(name => [name, {}]));
      const listed = { ...actions, "server.start": { ...actions["server.start"], inputs } };
      return { ...answer, body: { actions: Object.fromEntries(Object.entries(listed).filter(([id]) => !unlisted.includes(id))) } };
    }
    return m.type === "admin/run" && m.action === "server.start" ? { status: 200, body: { ok: true, job } } : answer;
  };
  const transport = await connectAdmin(send, true);
  await act(async () => root.render(<ServerPage node={node} session={session} transport={transport} openJob={id => opened.push(id)} />));
  await until(() => expect(sections('[data-admin-state="pending"]')).toHaveLength(0));
}

beforeEach(() => {
  copied = [];
  opened = [];
  refused = false;
  status = { health: "down", port: 8123 };
  logs = { events: ["start", "stop"] };
  vi.spyOn(navigator.clipboard, "writeText").mockImplementation(async text => { copied.push(text); });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  (SERVER_ROOT_ACTIONS as Set<string>).delete("server.start");
  vi.restoreAllMocks();
});

describe("while the web server refuses a start", () => {
  it("copies the Start and the Restart command for the port the server is set to", async () => {
    await show();
    await press(host, "Copy Start server");
    expect(copied).toEqual(["ragon-admin server start --port 8123"]);
    expect(button(host, "Copied Start server")).toBeTruthy();
    expect(host.textContent).toContain("Start server copied to clipboard.");
    await press(host, "Copy Restart server");
    expect(copied[1]).toBe("ragon-admin server stop --port 8123 && ragon-admin server start --port 8123");
    expect(commands(host)).toEqual(copied);
    expect(host.textContent).toContain("Type the command in a terminal on Primary.");
    expect(recovery()).toBeNull();
    expect(fake.received).toEqual([]);
  });

  it("names no port while the node does not say which one it uses, and leaves Stop off", async () => {
    status = undefined;
    await show();
    expect(commands(host)).toEqual(["ragon-admin server start", "ragon-admin server stop && ragon-admin server start"]);
    expect(button(host, "Stop server").disabled).toBe(true);
    expect(host.textContent).toContain("Server lifecycle jobs are unavailable on this node.");

    status = { health: "ok", port: 8124 };
    await press(host.querySelector('[data-admin-check="server-summary"]')!, "Retry");
    await until(() => expect(commands(host)[0]).toBe("ragon-admin server start --port 8124"));
  });

  it.fails("configured_stop_survives_unavailable_health: a status with the port alone keeps Stop and Restart (#6557)", async () => {
    status = { port: 8123 };
    await show();
    expect(button(host, "Stop server").disabled).toBe(false);
    expect(commands(host)[1]).toBe("ragon-admin server stop --port 8123 && ragon-admin server start --port 8123");
    await press(host, "Stop server");
    await confirm();
    await until(() => expect(fake.received).toEqual([{ action: "server.stop", inputs: { port: 8123 } }]));
  });

  it("stops the server on the set port only after the confirmation", async () => {
    await show();
    expect(host.textContent).not.toContain("Server lifecycle jobs are unavailable on this node.");
    await press(host, "Stop server");
    expect(fake.received).toEqual([]);
    await confirm();
    await until(() => expect(fake.received).toEqual([{ action: "server.stop", inputs: { port: 8123 } }]));
  });

  it("opens no job for a stop the node refuses to this account", async () => {
    await show();
    fake.received.length = 0;
    refused = true;
    await press(host, "Stop server");
    await confirm();
    await until(() => expect(host.querySelector('[role="alert"]')?.textContent).toBeTruthy());
    expect(fake.received).toEqual([]);
    expect(opened).toEqual([]);
  });

  it("leaves Stop off on a node that does not list it", async () => {
    await show(["server.stop"]);
    expect(button(host, "Stop server").disabled).toBe(true);
    expect(host.textContent).toContain("Server lifecycle jobs are unavailable on this node.");
  });

  it("copies each retry of a start that ran out of memory, with the failed attempt's own port and settings", async () => {
    logs = { events: ["start", "oom", "die"], failure: "memory", failed_port: 8200, failed_context: 65_536, min_context: 256,
      failed_settings: { engine: "sglang" } };
    await show();
    expect(tail()).toBe("Server started\nServer ran out of memory\nServer exited");
    expect(recovery()!.textContent).toContain("The last start failed: the host is short of memory.");
    await press(recovery()!, "Copy Start with a smaller context (32,768 tokens)");
    await press(recovery()!, "Copy Start without the drafter");
    expect(copied).toEqual(["ragon-admin server start --port 8200 --max-context 32768 --engine sglang",
      "ragon-admin server start --port 8200 --no-draft --engine sglang"]);
  });
});

describe("once the web server runs a start", () => {
  beforeEach(() => { (SERVER_ROOT_ACTIONS as Set<string>).add("server.start"); });
  const forms = () => sections('[data-admin-action="server.start"]');

  it.each([
    ["Start server", 0, "Start the model server on Primary with its configured options."],
    ["Restart server", 1, "Restart the model server on Primary with its configured options. Running sessions will end."],
  ] as const)("sends %s for the set port only after the confirmation, and opens its job", async (label, at, effect) => {
    await show();
    expect(forms()).toHaveLength(2);
    await press(forms()[at], label);
    expect(dialog()!.textContent).toContain(effect);
    await press(dialog()!, "Cancel");
    expect(dialog()).toBeNull();
    expect(fake.received).toEqual([]);

    await press(forms()[at], label);
    await confirm();
    await until(() => expect(opened).toEqual([job]));
    expect(fake.received).toEqual([{ action: "server.start", inputs: { ...off, port: 8123 } }]);
  });

  it("offers neither button while the node does not say which port it uses", async () => {
    status = undefined;
    await show();
    expect(forms()).toHaveLength(0);
    expect(button(host, "Start server").disabled).toBe(true);
    expect(button(host, "Restart server").disabled).toBe(true);
  });

  it("offers the retry of a failed start while the node's status, and so its port, cannot be read", async () => {
    status = undefined;
    logs = { events: ["start", "die"], failure: "port", failed_port: 8200, failed_settings: {} };
    await show();
    expect(recovery()!.textContent).toContain("The last start failed: the port is busy.");
    expect(button(host, "Stop server").disabled).toBe(true);
    await press(recovery()!, "Start on port 8201");
    expect(fake.received).toEqual([]);
    await confirm();
    await until(() => expect(opened).toEqual([job]));
    expect(fake.received).toEqual([{ action: "server.start", inputs: { ...off, port: 8201 } }]);
  });

  it.each([
    ["memory", "the host is short of memory", "Start with a smaller context (32,768 tokens)", { port: 8200, noGate: true, maxContext: 32_768 }],
    ["memory", "the host is short of memory", "Start without the drafter", { port: 8200, noGate: true, noDraft: true }],
    ["gpu", "the GPU is taken", "Start without the drafter", { port: 8200, noGate: true, noDraft: true }],
    ["port", "the port is busy", "Start on port 8201", { port: 8201, noGate: true }],
  ] as const)("after a failure of %s says %s, and %s sends that start", async (failure, cause, label, inputs) => {
    logs = { events: ["start", "die"], failure, failed_port: 8200, failed_context: 65_536, min_context: 256, failed_settings: { noGate: true } };
    await show();
    expect(tail()).toBe("Server started\nServer exited");
    expect(recovery()!.textContent).toContain(`The last start failed: ${cause}.`);
    await press(recovery()!, label);
    expect(dialog()!.textContent).toContain("The model gate will be off.");
    expect(fake.received).toEqual([]);
    await confirm();
    await until(() => expect(opened).toEqual([job]));
    expect(fake.received).toEqual([{ action: "server.start", inputs: { ...off, ...inputs } }]);
  });
});

describe("the server events", () => {
  it("say Unavailable when they cannot be read, and Retry reads them", async () => {
    logs = undefined;
    await show();
    expect(tail()).toBe("Unavailable");
    logs = { events: ["start", "oom", "die"] };
    await press(host.querySelector('[data-admin-check="server-events"]')!, "Retry");
    await until(() => expect(tail()).toBe("Server started\nServer ran out of memory\nServer exited"));
    expect(recovery()).toBeNull();
  });

  it("bring the retry of a failed start once Retry reads them", async () => {
    logs = undefined;
    await show();
    logs = { events: ["start", "die"], failure: "port", failed_port: 8123, failed_settings: {} };
    await press(host.querySelector('[data-admin-check="server-events"]')!, "Retry");
    await until(() => expect(tail()).toBe("Server started\nServer exited"));
    expect(commands(recovery()!)).toEqual(["ragon-admin server start --port 8124"]);
  });
});
