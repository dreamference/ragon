// @vitest-environment happy-dom
// What depends on the primary carries the primary it was made for. When the node list held names another one, or none
// that can be trusted, it is refused unsent: staged, kept by the lock, asked with a password or read from a cache.
// The web page and the desktop app share the transport and enter it by their own sends; the table goes through both.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AdminLayout } from "./AdminShell";
import { en, type Area } from "./english";
import { dashboardFor } from "./pages/dashboard/dashboardController";
import { moveText } from "./pages/nodes/move/text";
import { connectAdmin, webAdminMessage } from "./production";
import { madeForPrimary, type AdminTransport, type Request, type Session } from "./transport";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Message = Parameters<Parameters<typeof connectAdmin>[0]>[0];
type Reply = { status: number; body: unknown };
const FIRST = "11111111-1111-4111-8111-111111111111";
const SECOND = "22222222-2222-4222-8222-222222222222";
const pairingId = "a".repeat(32);
const code = "ABCD-EFGH-JKMN-PQRS";
const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false };
const risks = { "dashboard.summary": "read", "alerts.list": "read", "fleet.run": "read", "fleet.nodes": "read", "placement.show": "read",
  "placement.set": "change", "node.drain": "risky", "node.undrain": "risky", "node.primary": "danger", "node.user.list": "read",
  "node.user.remove": "danger", "admin.key.revoke": "danger", "backup.now": "change", "backup.status": "read",
  "backup.destinations": "read", "update.roll": "risky", "host.check": "read",
  "fleet.tag.set": "change", "status": "read", "server.logs": "read", "server.stop": "risky" };
const names: Record<string, string> = { [FIRST]: "First", [SECOND]: "Second" };
const both = [FIRST, SECOND];

/** The fleet as its node tells it; the test changes it. `sent` is every message but the reads of the inventory. */
function fleet() {
  const state = { locked: false, primary: FIRST as unknown, nodes: both, inventory: "ok" as "ok" | "refused" | "no answer" };
  const sent: Message[] = [];
  const held: { type: string; release: Promise<void> }[] = [];
  const fields = (action: unknown): unknown => action === "fleet.nodes"
    ? { userCap: null, userCapDefault: null, nodes: both.map(id => ({ id, name: names[id], primary: id === state.primary, state: "ready", reason: "",
      detail: "", drained: false, version: null, sessions: null, seats: null, cap: null, lastError: null, secretsLeft: false, addCommand: null })) }
    : action === "status" ? { health: "ok", port: 8123 } : action === "server.logs" ? { events: [] }
    : action === "placement.show" ? { recent: [], nodes: both.map(id => ({ node: names[id], accepts: true, reservedFor: null, drained: false })) }
    : action === "backup.status" ? { destination: "nas", next: "", fingerprint: "", backups: [] } : { items: ["nas"] };
  const answer = (message: Message): Reply => {
    if (message.type === "admin/v1/unlock") { state.locked = false; return { status: 200, body: { ok: true } }; }
    if (message.type !== "admin/nodes" && message.type !== "admin/catalogue") sent.push(message);
    if (state.locked) return { status: 423, body: { locked: "idle" } };
    if (message.action === "fleet.tag.set" && !message.stepUp) return { status: 428, body: { stepUp: "required", risk: "danger" } };
    switch (message.type) {
      case "admin/nodes":
        if (state.inventory === "no answer") throw new Error("no answer");
        return state.inventory === "refused" ? { status: 502, body: null }
          : { status: 200, body: { primary: state.primary, nodes: state.nodes.map(id => ({ id, name: names[id], state: "online" })) } };
      case "admin/catalogue": return { status: 200, body: { actions: Object.fromEntries(Object.entries(risks).map(([id, risk]) => [id, { risk }])) } };
      case "admin/v1/pairingRequests": return { status: 200, body: { items: [{ id: pairingId, nodeId: "new-node", code }] } };
      case "admin/v1/approvePairing": return { status: 200, body: { id: pairingId, status: "approved" } };
      case "admin/stepUp": return { status: 200, body: { token: "proof" } };
      case "admin/pick": return { status: 200, body: { items: message.list === "node.list" ? both : [`from ${names[String(message.node)]}`] } };
      default: return { status: 200, body: { ok: true, result: { summary: "Done.", fields: fields(message.action) } } };
    }
  };
  const send = async (message: Message): Promise<Reply> => {
    const reply = answer(message);
    const index = held.findIndex(item => item.type === message.type);
    if (index >= 0) await held.splice(index, 1)[0].release;
    return reply;
  };
  /** The next answer of this kind is given now and arrives when the returned function is called. */
  const delay = (type: string) => {
    let arrive!: () => void;
    held.push({ type, release: new Promise<void>(resolve => { arrive = resolve; }) });
    return arrive;
  };
  return { state, sent, send, delay, runs: () => sent.filter(message => message.type === "admin/run").map(message => [message.action, message.node]) };
}
type Fleet = ReturnType<typeof fleet>;

/** The web page's own send, over a fetch that hands each request to the same fleet; `sent` is then what was fetched. */
function overFetch(far: Fleet): typeof webAdminMessage {
  vi.stubGlobal("localStorage", { getItem: () => "fixture-session", setItem() {}, removeItem() {} });
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const type = /^\/api\/admin\/(nodes|catalogue)$/.exec(url) ? url.slice("/api/".length)
      : url.endsWith("unlock") ? "admin/v1/unlock" : `${init?.method ?? "GET"} ${url}`;
    const reply = await far.send({ type });
    return new Response(JSON.stringify(type === "admin/v1/unlock" ? { ok: true } : reply.body), {
      status: reply.status, headers: { "Content-Type": "application/json" } });
  });
  return webAdminMessage;
}
const entries = ["the desktop app", "the web page"] as const;
const connect = (far: Fleet, entry: typeof entries[number] = "the desktop app") =>
  connectAdmin(entry === "the web page" ? overFetch(far) : far.send, true);

const changes: [string, Partial<Fleet["state"]>, string][] = [
  ["another primary, the old node still listed", { primary: SECOND }, en.failed],
  ["another primary, the old node gone", { primary: SECOND, nodes: [SECOND] }, en.failed],
  ["no primary", { primary: null }, en.primaryUnknown],
  ["no nodes", { nodes: [] }, en.primaryUnknown],
  ["a refused read", { inventory: "refused" }, en.primaryUnknown],
  ["a read without an answer", { inventory: "no answer" }, en.primaryUnknown],
];
const table = entries.flatMap(entry => changes.map(([name, change, said]) => ({ entry, name, change, said })));

const requests: Request[] = [
  { node: FIRST, action: "fleet.run", inputs: { action: "status", inputs: {}, nodes: both } },
  { node: FIRST, action: "node.user.remove", inputs: { name: "ana" } },
  { node: FIRST, action: "node.drain", inputs: { name: SECOND } },
  { node: FIRST, action: "admin.key.revoke", inputs: { key: "k1" } },
  { node: FIRST, action: "update.roll", inputs: { nodes: both } },
  { node: FIRST, action: "backup.now", inputs: {} },
];
const lists = ["node.user.list", "node.group.list", "admin.keys"];
const said = (sent: Promise<unknown>) => sent.then(() => "sent", (error: Error) => error.message);
const later = () => new Promise(resolve => setTimeout(resolve, 0));

afterEach(() => vi.unstubAllGlobals());

describe("made for one primary, used when the inventory has", () => {
  it.each(table)("$name, on $entry: a staged request and its step-up send nothing", async ({ entry, change, said: text }) => {
    const far = fleet();
    const transport = await connect(far, entry);
    Object.assign(far.state, change);
    await transport.refreshAskMode!();
    far.sent.length = 0;
    const answers: string[] = [];
    for (const request of requests) {
      const staged = { ...request, primary: FIRST };
      answers.push(await said(transport.run(staged)), await said(transport.stepUp(staged, "pw")));
    }
    expect(far.sent).toEqual([]);
    expect(new Set(answers)).toEqual(new Set([text]));
  });

  it.each(table)("$name, on $entry: what the lock kept is not sent", async ({ entry, change, said: text }) => {
    const far = fleet();
    const transport = await connect(far, entry);
    far.state.locked = true;
    const kept = [...requests.flatMap(request => [said(transport.run(request)), said(transport.stepUp(request, "pw"))]),
      ...lists.map(list => said(transport.fetchPicks!(FIRST, list)))];
    await vi.waitFor(() => expect(transport.idleLock!().locked).toBe(true));
    await later();
    Object.assign(far.state, change);
    far.sent.length = 0;
    expect(await transport.unlock!("pw")).toBe(true);
    expect(new Set(await Promise.all(kept))).toEqual(new Set([text]));
    expect(far.sent).toEqual([]);
  });

  it.each(changes)("%s: a list already read is dropped, and one that arrives late is not kept", async (_, change) => {
    const far = fleet();
    const transport = await connect(far);
    for (const list of [...lists, "node.list"]) await transport.fetchPicks!(FIRST, list);
    expect(transport.picks(FIRST, "node.user.list")).toEqual(["from First"]);
    const arrive = far.delay("admin/pick");
    const late = said(transport.fetchPicks!(FIRST, "node.user.list"));
    Object.assign(far.state, change);
    await transport.refreshAskMode!();
    for (const list of [...lists, "node.list"]) expect(transport.picks(FIRST, list)).toEqual([]);
    arrive();
    expect(await late).not.toBe("sent");
    expect(transport.picks(FIRST, "node.user.list")).toEqual([]);
  });
});

it.each(entries)("the first primary back again: what was made for it is sent, on %s", async entry => {
  const far = fleet();
  const transport = await connect(far, entry);
  far.state.primary = SECOND;
  await transport.refreshAskMode!();
  far.state.primary = FIRST;
  await transport.refreshAskMode!();
  far.sent.length = 0;
  for (const request of requests) {
    expect(await said(transport.stepUp({ ...request, primary: FIRST }, "pw"))).not.toBe(en.primaryUnknown);
    void said(transport.run({ ...request, primary: FIRST }));
  }
  await vi.waitFor(() => expect(far.sent).toHaveLength(2 * requests.length));
});

it("a request made just before another primary is known is not sent to the new one", async () => {
  const far = fleet();
  const transport = await connect(far);
  far.state.primary = SECOND;
  const read = transport.refreshAskMode!();
  far.sent.length = 0;
  // The digest of the inputs is worked out first; the inventory arrives in between.
  const request: Request = { node: FIRST, action: "node.user.remove", inputs: { name: "ana" } };
  const answer = said(transport.stepUp(request, "pw"));
  await read;
  expect(await answer).toBe(en.failed);
  expect(far.sent).toEqual([]);
});

it("what a page sends carries the primary it was drawn for, however late it is sent", async () => {
  const far = fleet();
  const transport = await connect(far);
  const drawn = madeForPrimary(transport);
  const ticked = dashboardFor(transport);
  expect(madeForPrimary(transport)).toBe(drawn);
  expect(madeForPrimary(drawn)).toBe(drawn);
  expect(dashboardFor(transport)).toBe(ticked);
  const roll: Request = { node: FIRST, action: "update.roll", inputs: { nodes: both } };
  expect(await said(drawn.run(roll, "proof"))).toBe("sent");
  Object.assign(far.state, { primary: SECOND });
  await transport.refreshAskMode!();
  far.sent.length = 0;
  expect(await said(drawn.run(roll, "proof"))).toBe(en.failed);
  expect(await said(drawn.stepUp(roll, "pw"))).toBe(en.failed);
  expect(far.sent).toEqual([]);
  expect(madeForPrimary(transport)).not.toBe(drawn);
  expect(dashboardFor(transport)).not.toBe(ticked);
});

it("what concerns one node is sent from a page drawn for another primary, or for none", async () => {
  const far = fleet();
  const transport = await connect(far);
  const check: Request = { node: SECOND, action: "host.check", inputs: {} };
  const first = madeForPrimary(transport);
  Object.assign(far.state, { inventory: "refused" });
  await transport.refreshAskMode!();
  const none = madeForPrimary(transport);
  expect([await said(first.run(check)), await said(none.run(check))]).toEqual(["sent", "sent"]);
  Object.assign(far.state, { inventory: "ok", primary: SECOND });
  await transport.refreshAskMode!();
  expect([await said(first.run(check)), await said(none.run(check))]).toEqual(["sent", "sent"]);
});

it("a page that spreads its transport keeps all of it, with the primary on what it sends", async () => {
  const far = fleet();
  const transport = await connect(far);
  // As the Server page and the Forge page do for their forms.
  const spread: AdminTransport = { ...madeForPrimary(transport) };
  expect(Object.keys(spread).sort()).toEqual(Object.keys(transport).sort());
  expect(spread.picks(FIRST, "node.list")).toEqual(transport.picks(FIRST, "node.list"));
  Object.assign(far.state, { primary: SECOND });
  await transport.refreshAskMode!();
  far.sent.length = 0;
  expect(await said(spread.run({ node: FIRST, action: "backup.now", inputs: {} }))).toBe(en.failed);
  expect(far.sent).toEqual([]);
});

it("an action only the primary has is not sent to another node", async () => {
  const far = fleet();
  const transport = await connect(far);
  far.sent.length = 0;
  for (const action of ["fleet.run", "node.drain", "placement.set"]) {
    expect(await said(transport.run({ node: SECOND, action, inputs: { name: FIRST } }))).toBe(en.failed);
  }
  expect(far.sent).toEqual([]);
});

it("the list of nodes is still read while no primary is known, and what concerns one node is still sent", async () => {
  const far = fleet();
  const transport = await connect(far);
  far.state.primary = null;
  await transport.refreshAskMode!();
  expect(await transport.fetchPicks!(FIRST, "node.list")).toEqual(both);
  expect(transport.picks(FIRST, "node.list")).toEqual(both);
  expect(await said(transport.run({ node: FIRST, action: "backup.now", inputs: { nodes: [FIRST] } }))).toBe("sent");
});

it("an approval goes only to the primary whose queue showed the request", async () => {
  const far = fleet();
  const transport = await connect(far);
  const pairing = transport.pairing!;
  await pairing.pending();
  const arrive = far.delay("admin/v1/pairingRequests");
  const late = said(pairing.pending());
  far.state.primary = SECOND;
  await transport.refreshAskMode!();
  arrive();
  expect(await late).toBe(en.failed);
  far.sent.length = 0;
  expect(await said(pairing.approve(pairingId))).toBe(en.failed);
  expect(far.sent).toEqual([]);
  // Read again, it is the new primary's.
  await pairing.pending();
  expect(await pairing.approve(pairingId)).toEqual({ status: "approved", id: pairingId });
  expect(far.sent.map(message => message.node)).toEqual([SECOND, SECOND]);
});

it("an older answer about the nodes never replaces a newer one", async () => {
  const far = fleet();
  const transport = await connect(far);
  const arrive = far.delay("admin/nodes");
  const older = transport.refreshAskMode!();
  far.state.primary = SECOND;
  await transport.refreshAskMode!();
  arrive();
  await older;
  expect(transport.primary).toBe(SECOND);

  const again = far.delay("admin/nodes");
  const before = transport.refreshAskMode!();
  far.state.inventory = "refused";
  await transport.refreshAskMode!();
  again();
  await before;
  expect(transport.primaryUnknown).toBe(true);
});

describe("on the pages", () => {
  let host: HTMLDivElement;
  let root: Root;
  let far: Fleet;
  let transport: AdminTransport;
  beforeEach(async () => {
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
    far = fleet();
    transport = await connect(far);
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    host.remove();
  });
  const until = (check: () => void) => vi.waitFor(async () => { await act(async () => {}); check(); });
  const show = (area: Area) => act(async () => root.render(
    <AdminLayout session={session} transport={transport} modes={null} phone={false} initialArea={area} initialNode={FIRST} />));
  const buttons = (label: string) => [...host.querySelectorAll("button")].filter(item => item.textContent === label);
  const press = async (label: string) => {
    await until(() => expect(buttons(label).length).toBeGreaterThan(0));
    await act(async () => { buttons(label)[0].click(); });
  };
  const control = (id: string) => host.querySelector<HTMLElement>(`[data-admin-control="${id}"]`);
  const change = async (next: Partial<Fleet["state"]>) => {
    Object.assign(far.state, next);
    await act(async () => { await transport.refreshAskMode!(); });
  };
  /** Presses the button of the open confirmation, when the page still has one. */
  const confirm = () => act(async () => {
    host.querySelector<HTMLElement>("dialog .primary, [data-admin-control='nodes.drain-confirm'], [data-admin-control='placement.confirm']")?.click();
  });
  const changesSent = () => far.runs().filter(([action]) => ["fleet.run", "node.drain", "node.primary", "backup.now"].includes(String(action)));

  const tick = async () => {
    await press("Table");
    await act(async () => { host.querySelector<HTMLInputElement>(`tr[data-node="${SECOND}"] input[type="checkbox"]`)!.click(); });
    await press("Run on 1 selected node");
  };

  it.each(changes)("Dashboard, %s: the staged run is gone, and only a fresh selection is sent", async (_, next) => {
    await show("dashboard");
    await tick();
    expect(host.querySelector("dialog")).toBeTruthy();
    await change(next);
    expect(host.querySelector("dialog")).toBeNull();
    await confirm();
    await act(later);
    expect(changesSent()).toEqual([]);
    expect(host.querySelector("tr[data-node] input[type='checkbox']:checked")).toBeNull();
    if (next.primary !== SECOND || next.nodes) return;
    await tick();
    await confirm();
    await until(() => expect(changesSent()).toEqual([["fleet.run", SECOND]]));
  });

  it.each(changes)("Dashboard, %s: a tag typed for the old primary, its password asked, is gone", async (_, next) => {
    await show("dashboard");
    const field = () => host.querySelector<HTMLInputElement>(".admin-node-tags input")!;
    const type = (value: string) => act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field(), value);
      field().dispatchEvent(new Event("input", { bubbles: true }));
    });
    await until(() => expect(field()).toBeTruthy());
    await type("gpu");
    await act(async () => { field().form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    // The node asks for the password of the one who sets it.
    await act(async () => { host.querySelector<HTMLElement>("dialog .primary")!.click(); });
    await until(() => expect(host.querySelector("dialog input[type='password']")).toBeTruthy());
    far.sent.length = 0;
    await type("left over");
    await change(next);
    expect(host.querySelector("dialog")).toBeNull();
    expect(field()?.value ?? "").toBe("");
    await act(later);
    expect(far.sent.filter(message => message.type === "admin/stepUp" || message.action === "fleet.tag.set")).toEqual([]);
  });

  it("Server: Stop is still sent from its page in the shell", async () => {
    await show("server");
    await press("Stop server");
    await act(async () => { [...host.querySelectorAll<HTMLElement>("dialog .dialog-buttons button")].pop()!.click(); });
    await until(() => expect(far.runs().filter(([action]) => action === "server.stop")).toEqual([["server.stop", FIRST]]));
  });

  it("Dashboard: a confirmation that comes before the page is drawn again sends nothing", async () => {
    const controller = dashboardFor(transport);
    await controller.load();
    expect(controller.requestFleetRun({ nodes: [SECOND] })).toBe(true);
    await change({ primary: SECOND });
    far.sent.length = 0;
    await controller.confirmPending();
    expect(changesSent()).toEqual([]);
    expect(controller.snapshot().status).toMatchObject({ kind: "error", text: en.failed });
  });

  it.each([["Nodes table", "nodes.drain"], ["Placement", "placement.drain"]])("%s: a drain confirmed for the old primary is not sent to the new one", async (page, button) => {
    if (page === "Placement") {
      const { catalogue } = transport;
      transport.catalogue = node => catalogue(node).filter(action => action.id !== "fleet.nodes");
    }
    await show("nodes");
    await until(() => expect(control(button)).toBeTruthy());
    const drains = [...host.querySelectorAll<HTMLElement>(`[data-admin-control="${button}"]`)];
    await act(async () => { drains[drains.length - 1].click(); });
    expect(host.querySelector("dialog")).toBeTruthy();
    await change({ primary: SECOND });
    expect(host.querySelector("dialog")).toBeNull();
    await confirm();
    await act(later);
    expect(changesSent()).toEqual([]);
  });

  it("Move wizard: a move confirmed for the old primary asks no password of the new one", async () => {
    await show("nodes");
    await until(() => expect(control("nodes.move-target")).toBeTruthy());
    const select = control("nodes.move-target") as HTMLSelectElement;
    await act(async () => { select.value = SECOND; select.dispatchEvent(new Event("change", { bubbles: true })); });
    await act(async () => { control("nodes.move-start")!.click(); });
    await change({ primary: SECOND });
    far.sent.length = 0;
    const password = host.querySelector<HTMLInputElement>(".admin-move input[name='password']")!;
    password.value = "pw";
    await act(async () => { password.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    await until(() => expect(host.textContent).toContain(moveText.failed));
    expect(far.sent.filter(message => message.type === "admin/stepUp" || message.action === "node.primary")).toEqual([]);
  });

  it("after a failed read the page says so, and Retry brings the pairing queue back", async () => {
    await show("dashboard");
    await until(() => expect(host.textContent).toContain(code));
    await change({ inventory: "refused" });
    expect(host.textContent).toContain(en.primaryUnknown);
    expect(host.textContent).not.toContain(code);
    expect(transport.pairing).toBeUndefined();
    far.state.inventory = "ok";
    await act(async () => { control("primary-unknown-retry")!.click(); });
    await until(() => expect(host.textContent).toContain(code));
    expect(host.textContent).not.toContain(en.primaryUnknown);
  });

  it("a form drawn for the old primary reads its lists again for the new one", async () => {
    await show("updates");
    const read = () => far.sent.filter(message => message.type === "admin/pick" && message.list === "node.list").length;
    await until(() => expect(read()).toBe(1));
    await change({ primary: SECOND });
    await until(() => expect(read()).toBe(2));
    expect(transport.picks(FIRST, "node.list")).toEqual(both);
  });
});
