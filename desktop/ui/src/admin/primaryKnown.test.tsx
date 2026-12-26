// @vitest-environment happy-dom
// Whether the primary is known is asked of the inventory held at each use, so a connection that began locked, or that
// was locked later, behaves after the unlock as a fresh one with the same inventory. Only the node is stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { AdminLayout, AdminPage } from "./AdminShell";
import { en, type Area } from "./english";
import { backupsText } from "./pages/backups/english";
import { pairingText } from "./pages/nodes/pairing/text";
import { connectAdmin } from "./production";
import type { AdminTransport, Request, Session } from "./transport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Message = Parameters<Parameters<typeof connectAdmin>[0]>[0];
const FIRST = "11111111-1111-4111-8111-111111111111";
const SECOND = "22222222-2222-4222-8222-222222222222";
const pairingId = "a".repeat(32);
const code = "ABCD-EFGH-JKMN-PQRS";
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
const risks = { "dashboard.summary": "read", "alerts.list": "read", "fleet.run": "read", "node.user.list": "read", "node.user.remove": "danger",
  "chat.group.list": "read", "backup.status": "read", "backup.destinations": "read", "backup.now": "change", "update.roll": "risky", "host.check": "read" };
const unknown: [string, unknown][] = [["no primary", null], ["a primary that is not in its list", "gone"]];

/** The node: its lock and its inventory, which the test changes; `sent` is every message after the start. */
function node(start: { locked: boolean; primary: unknown }) {
  const state = { ...start, nodes: [FIRST, SECOND] };
  const sent: Message[] = [];
  const send = async (message: Message): Promise<{ status: number; body: unknown }> => {
    sent.push(message);
    if (message.type === "admin/v1/unlock") { state.locked = false; return { status: 200, body: { ok: true } }; }
    if (state.locked) return { status: 423, body: { locked: "idle" } };
    switch (message.type) {
      case "admin/nodes": return { status: 200, body: { primary: state.primary,
        nodes: state.nodes.map(id => ({ id, name: id === FIRST ? "First" : "Second", state: "online" })) } };
      case "admin/catalogue": return { status: 200, body: { actions: Object.fromEntries(Object.entries(risks).map(([id, risk]) => [id, { risk }])) } };
      case "admin/v1/pairingRequests": return { status: 200, body: { items: [{ id: pairingId, nodeId: "new-node", code }] } };
      case "admin/v1/approvePairing": return { status: 200, body: { id: pairingId, status: "approved" } };
      case "admin/stepUp": return { status: 200, body: { token: "proof" } };
      case "admin/pick": return { status: 200, body: { items: ["ana"] } };
      default: return message.type === "admin/run" && message.action === "backup.status"
        ? { status: 200, body: { ok: true, result: { fields: { destination: "nas", next: "", fingerprint: "", backups: [] } } } }
        : { status: 200, body: { ok: true, result: { summary: "Done.", fields: { items: ["nas"] } } } };
    }
  };
  const of = (...types: string[]) => sent.filter(message => types.includes(message.type));
  return { state, sent, send, of };
}
const pairingMessages = ["admin/v1/pairingRequests", "admin/v1/approvePairing"];
const fleetRun: Request = { action: "fleet.run", node: FIRST, inputs: { action: "status", inputs: {}, nodes: [FIRST] } };
const later = () => new Promise(resolve => setTimeout(resolve, 0));

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
});
const show = (transport: AdminTransport) =>
  act(async () => root.render(<AdminLayout session={session} transport={transport} modes={null} phone={false} />));
const until = (check: () => void) => vi.waitFor(async () => { await act(async () => {}); check(); });

it.each(unknown)("after a locked start, an unlock into an inventory with %s offers no pairing and says why", async (_, primary) => {
  const far = node({ locked: true, primary });
  const transport = await connectAdmin(far.send, true);
  await show(transport);
  expect(transport.idleLock!()).toMatchObject({ locked: true, bootstrap: true });
  // Nothing was read yet: no pairing, and no word about the primary.
  expect(transport.primaryUnknown).toBe(false);
  expect(transport.pairing).toBeUndefined();
  expect(host.textContent).not.toContain(en.primaryUnknown);
  await act(async () => { expect(await transport.unlock!("pw")).toBe(true); });
  await until(() => expect(host.textContent).toContain(en.primaryUnknown));
  expect(transport.pairing).toBeUndefined();
  expect(host.textContent).not.toContain(pairingText.title);
  expect(far.of(...pairingMessages)).toEqual([]);
});

it("after a locked start, an unlock into an inventory with its primary offers pairing on that node", async () => {
  const far = node({ locked: true, primary: SECOND });
  const transport = await connectAdmin(far.send, true);
  await show(transport);
  await act(async () => { expect(await transport.unlock!("pw")).toBe(true); });
  await until(() => expect(host.textContent).toContain(code));
  expect(host.textContent).not.toContain(en.primaryUnknown);
  // One read of the queue, also when the page is drawn again: the connection has one pairing object.
  await show(transport);
  expect(transport.pairing).toBe(transport.pairing);
  expect(far.of(...pairingMessages)).toEqual([{ type: "admin/v1/pairingRequests", node: SECOND }]);
  expect(await transport.pairing!.approve(pairingId)).toEqual({ status: "approved", id: pairingId });
  expect(far.of("admin/v1/approvePairing")).toEqual([{ type: "admin/v1/approvePairing", node: SECOND, id: pairingId }]);
});

/** A connection with its primary, locked while open; the unlock then finds `primary`. */
async function relocked(primary: unknown) {
  const far = node({ locked: false, primary: FIRST });
  const transport = await connectAdmin(far.send, true);
  const held = transport.pairing!;
  far.state.locked = true;
  const unlock = async () => {
    far.state.primary = primary;
    far.sent.length = 0;
    expect(await transport.unlock!("pw")).toBe(true);
  };
  return { far, transport, held, unlock };
}

it.each(unknown)("pairing already on the page sends nothing once an unlock finds %s", async (_, primary) => {
  const { far, transport, held, unlock } = await relocked(primary);
  void transport.run({ action: "host.check", node: FIRST, inputs: {} }).catch(() => {});
  await later();
  await unlock();
  await expect(held.pending()).rejects.toThrow(en.primaryUnknown);
  await expect(held.approve(pairingId)).rejects.toThrow(en.primaryUnknown);
  expect(far.of(...pairingMessages)).toEqual([]);
  expect(transport.pairing).toBeUndefined();
  expect(transport.primaryUnknown).toBe(true);
});

it("follows the primary an unlock finds on another node", async () => {
  const { far, transport, held, unlock } = await relocked(SECOND);
  void transport.run({ action: "host.check", node: FIRST, inputs: {} }).catch(() => {});
  await later();
  await unlock();
  expect(transport.primary).toBe(SECOND);
  await held.pending();
  expect(far.of(...pairingMessages)).toEqual([{ type: "admin/v1/pairingRequests", node: SECOND }]);
  expect(transport.catalogue(SECOND).map(action => action.id)).toContain("fleet.run");
  expect(transport.catalogue(FIRST).map(action => action.id)).not.toContain("fleet.run");
});

it.each([["none", null, en.primaryUnknown], ["another one", SECOND, en.failed]])(
  "a request for the whole fleet that the lock kept is not sent when the primary is %s after it", async (_, primary, said) => {
    const { far, transport, unlock } = await relocked(primary);
    const answer = (sent: Promise<unknown>) => sent.then(() => "sent", (error: Error) => error.message);
    const proof = answer(transport.stepUp({ action: "node.user.remove", node: FIRST, inputs: { name: "ana" } }, "pw"));
    // The lock answers the first; it is kept, and the two after it too.
    await vi.waitFor(() => expect(transport.idleLock!().locked).toBe(true));
    const fleet = answer(transport.run(fleetRun));
    const own = answer(transport.run({ action: "host.check", node: FIRST, inputs: {} }));
    await later();
    await unlock();
    expect(await Promise.all([fleet, proof, own])).toEqual([said, said, "sent"]);
    expect(far.of("admin/stepUp")).toEqual([]);
    expect(far.of("admin/run").map(message => message.action)).toEqual(["host.check"]);
  });

it("a request the lock kept is sent when the primary is the same, and not when its node is gone", async () => {
  const same = await relocked(FIRST);
  const fleet = same.transport.run(fleetRun);
  await vi.waitFor(() => expect(same.far.of("admin/run")).toHaveLength(1));
  await same.unlock();
  expect(await fleet).toMatchObject({ summary: "Done." });

  const gone = await relocked(FIRST);
  const own = gone.transport.run({ action: "host.check", node: SECOND, inputs: {} }).then(() => "sent", (error: Error) => error.message);
  await vi.waitFor(() => expect(gone.far.of("admin/run")).toHaveLength(1));
  gone.far.state.nodes = [FIRST];
  await gone.unlock();
  expect(await own).toBe(en.failed);
});

it("with no primary, no password and no list is asked for an action of the whole fleet", async () => {
  const far = node({ locked: false, primary: null });
  const transport = await connectAdmin(far.send, true);
  far.sent.length = 0;
  await expect(transport.stepUp({ action: "node.user.remove", node: FIRST, inputs: { name: "ana" } }, "pw")).rejects.toThrow(en.primaryUnknown);
  await expect(transport.fetchPicks!(FIRST, "node.user.devices")).rejects.toThrow(en.primaryUnknown);
  expect(far.sent).toEqual([]);
});

it("with no primary, a backup or an update goes to the node itself and not to all nodes", async () => {
  const far = node({ locked: false, primary: null });
  const transport = await connectAdmin(far.send, true);
  far.sent.length = 0;
  const all: Request[] = [{ node: FIRST, action: "backup.now", inputs: {} },
    { node: FIRST, action: "backup.now", inputs: { nodes: [FIRST, SECOND] } }, { node: FIRST, action: "update.roll", inputs: {} }];
  for (const request of all) {
    await expect(transport.run(request)).rejects.toThrow(en.primaryUnknown);
  }
  expect(far.sent).toEqual([]);
  expect(await transport.run({ node: FIRST, action: "backup.now", inputs: { nodes: [FIRST] } })).toMatchObject({ summary: "Done." });
  expect(far.of("admin/run")).toHaveLength(1);
});

it("with no primary, no move's job is read from the first node", async () => {
  const far = node({ locked: false, primary: null });
  const transport = await connectAdmin(far.send, true);
  far.sent.length = 0;
  await expect(transport.moveJob!(FIRST, "0123456789abcdef")).rejects.toThrow(en.failed);
  expect(far.sent).toEqual([]);
});

const page = async (area: Area, primary: unknown) => {
  const transport = await connectAdmin(node({ locked: false, primary }).send, true);
  await act(async () => root.render(<AdminPage {...{ area, node: transport.nodes[0], session, transport }} openJob={() => {}} />));
};

it.each([["offers", FIRST, true], ["does not offer", null, false]])(
  "the Backups page %s the backup of all nodes when the primary is %s", async (_, primary, offered) => {
    await page("backups", primary);
    await until(() => expect(host.textContent).toContain(backupsText.backUpNode));
    expect(host.querySelector('[data-admin-control="backup-fleet"]') !== null).toBe(offered);
    expect(host.textContent!.includes(en.primaryUnknown)).toBe(!offered);
  });

it.each<Area>(["dashboard", "nodes", "accounts", "keys", "backups", "updates"])("the %s page says that no primary is known", async area => {
  await page(area, null);
  expect(host.textContent).toContain(en.primaryUnknown);
});
