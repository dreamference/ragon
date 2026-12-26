// @vitest-environment happy-dom
// Add again and the pairing queue's buttons on the real Nodes page over the app's own transport; only the
// primary's answers are stood in for, from a queue and a node list that its own changes move.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { fakeNode, PRIMARY } from "../fakeNode.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
const row = (name: string, more: object = {}) => ({ id: `id-${name}`, name, primary: false, state: "ready", reason: "", detail: "",
  drained: false, version: "0.9.12", sessions: 0, seats: 4, cap: null, lastError: null, secretsLeft: false, addCommand: null, ...more });
const first = { id: "0123456789abcdef0123456789abcdef", nodeId: "beta", code: "ABCD-EFGH-JKMN-PQRS" };
const second = { id: "fedcba9876543210fedcba9876543210", nodeId: "gamma", code: "2345-6789-ABCD-EFGH" };
const unread = "The pairing requests could not be read. Refresh requests to try again.";

let host: HTMLDivElement;
let root: Root;
let nodes: object[];
let queue: { status: number; items: object[] };
let approval: { status: number; body: object } | undefined;
/** The pairing messages that reached the primary, and the node to which each went. */
let asked: string[][];
let reads: number;
let changes: ReturnType<typeof fakeNode>["received"];

const pairing = () => host.querySelector<HTMLElement>('section[aria-label="Node pairing requests"]');
const waiting = () => [...pairing()!.querySelectorAll("li")].map(item => item.textContent);
const notice = () => pairing()!.querySelector("[role=status]")!.textContent;
const table = () => [...host.querySelectorAll("tbody th")].map(cell => cell.textContent);
/** The one button a person finds under this name. */
const button = (within: ParentNode, name: string) => {
  const found = [...within.querySelectorAll("button")].filter(item => (item.getAttribute("aria-label") ?? item.textContent) === name);
  expect(found, `button ${name}`).toHaveLength(1);
  return found[0];
};
const press = (within: ParentNode, name: string) => act(async () => button(within, name).click());
const until = (check: () => void) => vi.waitFor(async () => { await act(async () => {}); check(); });

async function show(): Promise<void> {
  const fake = fakeNode({
    risks: { "fleet.nodes": "read" },
    read(action) { if (action === "fleet.nodes") { reads++; return { nodes, userCap: null, userCapDefault: null }; } return undefined; },
    act: () => { throw new Error("nothing here changes a node through an action"); },
  });
  changes = fake.received;
  const send: typeof fake.send = async message => {
    const m = message as Record<string, unknown>;
    if (m.type === "admin/v1/pairingRequests") {
      asked.push(["read", String(m.node)]);
      return { status: queue.status, body: { items: queue.items } };
    }
    if (m.type === "admin/v1/approvePairing") {
      asked.push(["approve", String(m.node), String(m.id)]);
      if (approval) return approval;
      const taken = queue.items.find(item => (item as typeof first).id === m.id) as typeof first;
      queue.items = queue.items.filter(item => item !== taken);
      nodes = [...nodes, row(taken.nodeId)];
      return { status: 200, body: { status: "approved", id: m.id } };
    }
    return fake.send(message);
  };
  const transport = await connectAdmin(send, true);
  await act(async () => root.render(<AdminPage area="nodes" {...{ node, session, transport }} openJob={() => {}} />));
  await until(() => { expect(table()).not.toHaveLength(0); expect(pairing()).not.toBeNull(); });
}

beforeEach(() => {
  nodes = [row("alpha", { primary: true }), row("kappa")];
  queue = { status: 200, items: [first, second] };
  approval = undefined;
  asked = [];
  reads = 0;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

describe("Add again", () => {
  it("gives the primary's own command for that node to copy, and changes nothing itself", async () => {
    const copied: string[] = [];
    vi.spyOn(navigator.clipboard, "writeText").mockImplementation(async text => { copied.push(text); });
    const old = (name: string) => row(name, { state: "old-way", reason: "no-primary-id", addCommand: `ragon-admin node add ${name} --user ana` });
    nodes = [row("alpha", { primary: true }), old("kappa"), old("sigma"), row("tau", { state: "old-way" })];
    await show();
    expect(host.querySelectorAll('[data-admin-control="nodes.add-again"]')).toHaveLength(2); // tau is paired, not added again
    await press(host, "Add sigma again");
    const dialog = host.querySelector("dialog")!;
    expect(dialog.getAttribute("aria-label")).toBe("Add sigma again");
    expect(dialog.textContent).toContain("Run this command in a terminal on alpha. It asks for the password of the account on sigma.");
    await press(dialog, "Copy Command");
    expect(copied).toEqual(["ragon-admin node add sigma --user ana"]);
    expect(dialog.querySelector("output")!.textContent).toBe(copied[0]);
    expect(dialog.textContent).toContain("Command copied to clipboard.");
    await press(dialog, "Close");
    expect(host.querySelector("dialog")).toBeNull();
    expect(changes).toEqual([]);
  });
});

describe("the pairing queue", () => {
  it("reads the primary's queue again on Refresh requests, and says when it could not", async () => {
    queue.items = [];
    await show();
    expect(pairing()!.textContent).toContain("No pending requests.");
    queue.items = [first];
    await press(pairing()!, "Refresh requests");
    expect(waiting()).toEqual(["beta · ABCD-EFGH-JKMN-PQRS Approve"]);
    expect(notice()).toBe("");
    queue.status = 502;
    await press(pairing()!, "Refresh requests");
    expect(notice()).toBe(unread);
    queue = { status: 200, items: [second] };
    await press(pairing()!, "Refresh requests");
    expect(notice()).toBe("");
    expect(waiting()).toEqual(["gamma · 2345-6789-ABCD-EFGH Approve"]);
    expect(asked).toEqual(Array.from({ length: 4 }, () => ["read", PRIMARY]));
  });

  it("approves the request that was pressed, and the table then shows the node", async () => {
    await show();
    expect(table()).toEqual(["alpha (Primary)", "kappa"]);
    const before = reads;
    await press(pairing()!, "Approve gamma");
    expect(asked.at(-1)).toEqual(["approve", PRIMARY, second.id]);
    expect(waiting()).toEqual(["beta · ABCD-EFGH-JKMN-PQRS Approve"]);
    expect(notice()).toBe(`Node approved. Audit receipt ${second.id}.`);
    await until(() => expect(table()).toEqual(["alpha (Primary)", "kappa", "gamma"]));
    expect(reads).toBe(before + 1);
  });

  it.each([
    ["already taken", 404, "approval_refused", "This request expired or was already approved.", ["gamma · 2345-6789-ABCD-EFGH Approve"]],
    ["not allowed", 403, "forbidden", "Your admin session could not approve this request.", []],
    ["not answered", 502, "target_unavailable", "The pairing request could not be updated. Refresh requests to check its status.",
      ["beta · ABCD-EFGH-JKMN-PQRS Approve", "gamma · 2345-6789-ABCD-EFGH Approve"]],
  ] as const)("says why an approval that was %s did not happen, and adds no node", async (_, status, code, words, left) => {
    approval = { status, body: { error: { code } } };
    await show();
    const before = reads;
    await press(pairing()!, "Approve beta");
    expect(notice()).toBe(words);
    expect(waiting()).toEqual(left);
    expect(table()).toEqual(["alpha (Primary)", "kappa"]);
    expect(reads).toBe(before);
  });
});
