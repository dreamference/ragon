// @vitest-environment happy-dom
// The Dashboard's fleet run and its Stop server repair over the app's own transport; only the node is stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { vetAdminInputs } from "../../../../../shared/policy";
import { AdminPage } from "../../AdminShell";
import { commandsFor } from "../../palette/commands";
import { en } from "../../english";
import { connectAdmin } from "../../production";
import type { AdminTransport, NodeInfo, Request, Session } from "../../transport";
import { fakeNode, PRIMARY, type Risk } from "../fakeNode.testkit";
import { fleetRunAction } from "./tagActions";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false };
const job = "a1b2c3d4e5f60718";
const offered: Record<string, Risk> = { "dashboard.summary": "read", "alerts.list": "read", "metrics.history": "read",
  "fleet.nodes": "read", "fleet.run": "read", "server.stop": "risky" };

let host: HTMLDivElement;
let root: Root;
let fake: ReturnType<typeof fakeNode>;
let sent: { action: unknown; inputs: unknown }[];
let opened: string[];
let refuse: boolean;
/** The `primary` of the node's inventory: the one node, unless a test says otherwise. */
let named: unknown;
let transport: AdminTransport;

const button = (label: string, within: ParentNode = host) =>
  [...within.querySelectorAll("button")].find(item => item.textContent === label);
const press = (label: string, within?: ParentNode) => act(async () => { button(label, within)!.click(); });
const until = (check: () => void) => vi.waitFor(async () => { await act(async () => {}); check(); });
const confirm = () => act(async () => { host.querySelector<HTMLButtonElement>("dialog.admin-dialog .primary")!.click(); });

async function show(risks = offered, area: "dashboard" | "nodes" = "dashboard"): Promise<void> {
  fake = fakeNode({
    risks,
    read: action => action === "alerts.list"
      ? { alerts: [{ kind: "memory-pressure", node: PRIMARY, message: "Primary is short of memory.", detail: "PSI high" }] }
      : action === "dashboard.summary" ? { version: "0.9.12", disk: { freeGb: 500, totalGb: 1000 }, serverUp: true } : undefined,
    act: () => ({ summary: "" }),
  });
  const send: typeof fake.send = async message => {
    const m = message as Record<string, unknown>;
    if (m.type === "admin/nodes") {
      return { status: 200, body: { primary: named, nodes: [{ id: PRIMARY, name: "Primary", state: "online" }] } };
    }
    if (m.type !== "admin/run" || (m.action !== "fleet.run" && m.action !== "server.stop")) return fake.send(message);
    vetAdminInputs(m.action, m.inputs, { "node.list": [PRIMARY] });
    sent.push({ action: m.action, inputs: m.inputs });
    return refuse ? { status: 403, body: { error: "Only an admin may do that." } } : { status: 200, body: { ok: true, job } };
  };
  transport = await connectAdmin(send, true);
  await act(async () => root.render(<AdminPage {...{ area, node, session, transport }} openJob={id => { opened.push(id); }} />));
}

beforeEach(() => {
  sent = [];
  opened = [];
  refuse = false;
  named = PRIMARY;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});

async function tickPrimary() {
  await until(() => expect(button("Table")).toBeTruthy());
  await press("Table");
  await act(async () => { host.querySelector<HTMLInputElement>(`tr[data-node="${PRIMARY}"] input[type="checkbox"]`)!.click(); });
}

it("runs an action on the ticked nodes after the confirmation, and opens its job", async () => {
  await show();
  await tickPrimary();
  await press("Run on 1 selected node");
  expect(sent).toEqual([]);
  await confirm();
  await until(() => expect(opened).toEqual([job]));
  expect(sent).toEqual([{ action: "fleet.run", inputs: { action: "status", inputs: {}, nodes: [PRIMARY] } }]);
});

it("opens no job when the node refuses the run to this account", async () => {
  refuse = true;
  await show();
  await tickPrimary();
  await press("Run on 1 selected node");
  await confirm();
  await until(() => expect(sent).toHaveLength(1));
  await until(() => expect(host.textContent).toContain("The action could not be completed."));
  expect(opened).toEqual([]);
});

it("offers no run on a node that does not list it", async () => {
  const { "fleet.run": _, ...older } = offered;
  await show(older);
  await until(() => expect(button("Table")).toBeTruthy());
  await press("Table");
  expect(host.querySelector(`tr[data-node="${PRIMARY}"]`)).toBeTruthy();
  expect(host.querySelector(`tr[data-node="${PRIMARY}"] input[type="checkbox"]`)).toBeNull();
});

const fleetIds = ["fleet.run", "fleet.nodes", "fleet.tag.set", "node.user.list", "node.primary"];

it.each([["no primary", null], ["a primary that is not in its list", "gone"]])(
  "offers no action of the whole fleet when the node names %s, and says why", async (_, primary) => {
    named = primary;
    await show({ ...offered, "fleet.tag.set": "change", "node.user.list": "read", "node.primary": "danger" });
    await until(() => expect(button("Table")).toBeTruthy());
    await press("Table");
    expect(host.querySelector(`tr[data-node="${PRIMARY}"]`)).toBeTruthy();
    expect(host.querySelector(`tr[data-node="${PRIMARY}"] input[type="checkbox"]`)).toBeNull();
    expect(host.textContent).toContain("This node does not say which node is the primary");
    expect(transport.catalogue(PRIMARY).map(action => action.id).filter(id => fleetIds.includes(id))).toEqual([]);
    expect(transport.pairing).toBeUndefined();
    const request: Request = { action: fleetRunAction.id, node: PRIMARY, inputs: { action: "status", inputs: {}, nodes: [PRIMARY] } };
    await expect(transport.run(request)).rejects.toThrow(en.primaryUnknown);
    expect(sent).toEqual([]);
    // What concerns this node alone stays.
    expect(button("Stop server")).toBeTruthy();
  });

it("stops the server from the memory warning after the confirmation", async () => {
  await show();
  await until(() => expect(button("Stop server")).toBeTruthy());
  await press("Stop server");
  expect(host.querySelector("dialog.admin-dialog")!.textContent).toContain("Stop the model server on Primary. Running sessions will end.");
  expect(sent).toEqual([]);
  await confirm();
  await until(() => expect(opened).toEqual([job]));
  expect(sent).toEqual([{ action: "server.stop", inputs: {} }]);
});

it("has no second form for the fleet run, and the command palette opens the Dashboard for it", async () => {
  for (const area of ["nodes", "dashboard"] as const) {
    await show(offered, area);
    await until(() => expect(host.textContent).toContain("Primary"));
    expect(host.querySelector('[data-admin-action="fleet.run"]')).toBeNull();
    expect(button("Run on fleet")).toBeUndefined();
  }
  expect(commandsFor(transport.catalogue(PRIMARY)).find(command => command.action === "fleet.run")!.area).toBe("dashboard");
});

it("says that memory is unavailable on a running node that could not measure it (tracker #6462)", async () => {
  await show();
  await until(() => expect([...host.querySelectorAll("dt")].some(item => item.textContent === "Memory")).toBe(true));
  const memory = [...host.querySelectorAll("dt")].find(item => item.textContent === "Memory")!.nextElementSibling!;
  expect(memory.textContent).toBe("Unavailable");
});

it("bug #4231: a card read from the node is not labelled primary when none is named", async () => {
  named = null;
  await show();
  await until(() => expect(host.textContent).toContain("0.9.12"));
  expect(host.innerHTML).not.toContain("<span>Primary ·");
});
