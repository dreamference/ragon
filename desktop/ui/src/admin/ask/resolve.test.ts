import { describe, expect, it } from "vitest";
import type { Area } from "../english";
import type { Action, AdminTransport, Inputs, NodeInfo } from "../transport";
import type { AskProposal, AskTarget } from "./port";
import { pageFields, resolveProposal, resolveTarget, reviewRows, type KnownControl } from "./resolve";

const primaryNode: NodeInfo = { id: "node-primary", name: "Primary Node", state: "online" };
const workerNode: NodeInfo = { id: "node-worker", name: "Worker Node", state: "online" };
const offlineNode: NodeInfo = { id: "node-offline", name: "Offline Node", state: "offline" };

function makeAction(spec: Pick<Action, "id" | "area" | "label" | "risk" | "inputs"> & Pick<Action, "when">): Action {
  return {
    ...spec,
    effect: (node, inputs) => `${spec.id}@${node}:${Object.keys(inputs).join(",")}`,
    command: inputs => `${spec.id} ${Object.keys(inputs).length}`,
  };
}

const readStatus = makeAction({ id: "status", area: "dashboard", label: "Summary", risk: "read", inputs: {} });
const stopServer = makeAction({
  id: "server.stop", area: "server", label: "Stop server", risk: "risky",
  inputs: {
    port: { label: "Port", kind: "port?" }, force: { label: "Force stop", kind: "bool" },
    quiet: { label: "Quiet mode", kind: "bool?" }, grace: { label: "Grace seconds", kind: "int:-5..10?" },
    note: { label: "Reason", kind: "text?" },
  },
});
const inviteAccount = makeAction({
  id: "account.invite", area: "accounts", label: "Invite account", risk: "change",
  when: inputs => (inputs.role === "admin" ? "danger" : undefined),
  inputs: {
    account: { label: "Account", kind: "pick:accounts.list" }, role: { label: "Role", kind: ["member", "admin"] },
    secretToken: { label: "Invite secret", kind: "secret" }, bundle: { label: "Key bundle", kind: "upload:tar?" },
  },
});

function makeTransport(
  catalogues: Record<string, Action[]>,
  options?: { nodes?: NodeInfo[]; primary?: string; picks?: (node: string, list: string) => string[] },
): AdminTransport {
  return {
    nodes: options?.nodes ?? [primaryNode, workerNode, offlineNode],
    primary: options?.primary ?? primaryNode.id,
    catalogue: node => catalogues[node] ?? [],
    picks: (node, list) => options?.picks?.(node, list) ?? [],
    stepUp: async () => "step-token", run: async () => ({ summary: "ok" }),
    jobs: () => [], cancel: () => undefined, read: async () => ({}),
  };
}

describe("Ask trusted resolution (resolve.ts)", () => {
  it("resolves page, catalogue action, field, and KnownControl destinations while failing closed", () => {
    const seenKnown: [Area, string][] = [];
    const known: KnownControl = (area, control) => {
      seenKnown.push([area, control]);
      return area === "server" && control === "server.reference" ? "Reference setting" : undefined;
    };
    const transport = makeTransport({ [primaryNode.id]: [readStatus, stopServer] });
    expect(resolveTarget(transport, { area: "server" }, workerNode)).toEqual({ area: "server", node: workerNode, place: "Server" });
    expect(resolveTarget(transport, { area: "server", node: primaryNode.id, control: "server.stop" }, workerNode))
      .toEqual({ area: "server", node: primaryNode, control: "server.stop", place: "Server → Stop server" });
    expect(resolveTarget(transport, { area: "server", node: primaryNode.id, control: "server.stop.port" }, workerNode))
      .toEqual({ area: "server", node: primaryNode, control: "server.stop.port", place: "Server → Port" });
    expect(resolveTarget(transport, { area: "server", node: primaryNode.id, control: "server.reference" }, workerNode, known))
      .toEqual({ area: "server", node: primaryNode, control: "server.reference", place: "Server → Reference setting" });
    expect(seenKnown).toEqual([["server", "server.reference"]]);

    const invalid: AskTarget[] = [
      { area: "unknown" as Area }, { area: "__proto__" as Area }, { area: "server", node: "node-missing" },
      { area: "dashboard", node: primaryNode.id, control: "server.stop" }, { area: "server", node: primaryNode.id, control: "server.stop.toString" },
      { area: "server", node: primaryNode.id, control: "server.absent" }, { area: "server", node: primaryNode.id, control: "" },
      { area: "server", node: primaryNode.id, control: ".dot" }, { area: "server", node: primaryNode.id, control: "bad/slash" },
      { area: "server", node: primaryNode.id, control: "x".repeat(129) },
    ];
    for (const target of invalid) expect(resolveTarget(transport, target, primaryNode, known)).toBeNull();
  });

  it("validates proposals, never fills in a required boolean left out, redirects account actions to primary, and computes risk", () => {
    const pickCalls: [string, string][] = [];
    const transport = makeTransport({ [primaryNode.id]: [stopServer, inviteAccount], [workerNode.id]: [] }, {
      picks: (node, list) => { pickCalls.push([node, list]); return node === primaryNode.id && list === "accounts.list" ? ["acct-alpha"] : []; },
    });
    expect(resolveProposal(transport, { node: workerNode.id, action: "account.invite", inputs: { account: "acct-alpha", role: "admin" } }))
      .toEqual({ ok: true, action: inviteAccount, node: primaryNode, inputs: { account: "acct-alpha", role: "admin" }, risk: "danger" });
    expect(pickCalls).toEqual([[primaryNode.id, "accounts.list"]]);
    expect(resolveProposal(transport, { node: primaryNode.id, action: "account.invite", inputs: { account: "acct-alpha", role: "member" } }))
      .toMatchObject({ ok: true, risk: "change" });
    const note = "é".repeat(512);
    expect(resolveProposal(transport, { node: primaryNode.id, action: "server.stop", inputs: { port: 1024, grace: -5, note, force: false } }))
      .toEqual({ ok: true, action: stopServer, node: primaryNode, inputs: { port: 1024, grace: -5, note, force: false }, risk: "risky" });
    // Left out, a required switch is no card: the node's answer names every switch it binds.
    expect(resolveProposal(transport, { node: primaryNode.id, action: "server.stop", inputs: { port: 1024, grace: -5, note } }))
      .toEqual({ ok: false, reason: "inputs", node: primaryNode, action: stopServer });
    expect(resolveProposal(transport, { node: workerNode.id, action: "server.stop", inputs: {} })).toEqual({ ok: false, reason: "action", node: workerNode });
    const offlinePrimary = makeTransport({ [offlineNode.id]: [inviteAccount], [workerNode.id]: [] }, { primary: offlineNode.id });
    expect(resolveProposal(offlinePrimary, { node: workerNode.id, action: "account.invite", inputs: { account: "acct-alpha", role: "member" } }))
      .toEqual({ ok: false, reason: "action", node: workerNode });
  });

  it("refuses offline or missing nodes, read actions, chat secrets or uploads, and invalid inputs", () => {
    const transport = makeTransport({ [primaryNode.id]: [readStatus, stopServer, inviteAccount] }, { picks: () => ["acct-alpha"] });
    expect(resolveProposal(transport, { node: "node-missing", action: "server.stop", inputs: {} })).toEqual({ ok: false, reason: "node" });
    expect(resolveProposal(transport, { node: offlineNode.id, action: "server.stop", inputs: {} })).toEqual({ ok: false, reason: "node" });
    expect(resolveProposal(transport, { node: primaryNode.id, action: "status", inputs: {} })).toEqual({ ok: false, reason: "read", node: primaryNode, action: readStatus });
    expect(resolveProposal(transport, { node: primaryNode.id, action: "account.invite", inputs: { account: "acct-alpha", role: "member", secretToken: "s" } })).toMatchObject({ ok: false, reason: "secret" });
    expect(resolveProposal(transport, { node: primaryNode.id, action: "account.invite", inputs: { account: "acct-alpha", role: "member", bundle: "b.tar" } })).toMatchObject({ ok: false, reason: "secret" });
    const bad: AskProposal[] = [
      { node: primaryNode.id, action: "account.invite", inputs: { role: "member" } },
      { node: primaryNode.id, action: "account.invite", inputs: { account: "acct-other", role: "member" } },
      { node: primaryNode.id, action: "account.invite", inputs: { account: "acct-alpha", role: "guest" } },
      { node: primaryNode.id, action: "server.stop", inputs: { unknownKey: "x" } },
      { node: primaryNode.id, action: "server.stop", inputs: { port: 1023 } }, { node: primaryNode.id, action: "server.stop", inputs: { port: 8080.5 } },
      { node: primaryNode.id, action: "server.stop", inputs: { grace: 11 } }, { node: primaryNode.id, action: "server.stop", inputs: { note: "" } },
      { node: primaryNode.id, action: "server.stop", inputs: { note: "é".repeat(513) } }, { node: primaryNode.id, action: "server.stop", inputs: { note: "line\nbreak" } },
    ];
    for (const proposal of bad) expect(resolveProposal(transport, proposal)).toMatchObject({ ok: false, reason: "inputs" });
  });

  it("lists secret and upload pageFields and formats reviewRows with catalogue labels", () => {
    expect(pageFields(inviteAccount)).toEqual(["secretToken", "bundle"]);
    expect(pageFields(stopServer)).toEqual([]);
    const values: Inputs = { account: "acct-alpha", force: false, port: 8443, tags: ["edge", "gpu"] };
    expect(reviewRows(inviteAccount, values)).toEqual([["Account", "acct-alpha"], ["force", "false"], ["port", "8443"], ["tags", "edge, gpu"]]);
  });

  it("takes the values that clear a group's fields and shows each as none (bug #6377)", () => {
    const setGroup: Action = { ...stopServer, id: "node.group.set", area: "accounts", risk: "change", inputs: {
      group: { label: "Group name", kind: "name" }, members: { label: "Group members", kind: "list:pick:node.user.list?" },
      sessions: { label: "Group max sessions", kind: "int:0..64?" }, tokensPerDay: { label: "Group max tokens", kind: "int:0..100000000?" } } };
    const transport = makeTransport({ [primaryNode.id]: [setGroup, stopServer] });
    const inputs: Inputs = { group: "crew", members: [], sessions: 4, tokensPerDay: null };
    expect(resolveProposal(transport, { node: primaryNode.id, action: "node.group.set", inputs })).toMatchObject({ ok: true, inputs });
    expect(reviewRows(setGroup, inputs)).toEqual([["Group name", "crew"], ["Group members", "None"], ["Group max sessions", "4"], ["Group max tokens", "None"]]);
    expect(resolveProposal(transport, { node: primaryNode.id, action: "node.group.set", inputs: { group: null } })).toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(transport, { node: primaryNode.id, action: "server.stop", inputs: { grace: null, force: false } })).toMatchObject({ ok: false, reason: "inputs" });
  });

  it("takes a part-said pick name for the one listed name it ends (r7 row 65: the group Beta is askconf-Beta)", () => {
    const groups = ["askconf-team", "askconf-Beta", "askconf-Gamma"];
    const transport = makeTransport({ [primaryNode.id]: [inviteAccount] }, { picks: () => groups });
    const say = (account: string) => resolveProposal(transport,
      { action: "account.invite", node: primaryNode.id, inputs: { account, role: "admin" } });
    const calls: string[] = [];
    const counting = { ...transport, picks: (node: string, list: string) => { calls.push(list); return transport.picks(node, list); } };
    resolveProposal(counting, { action: "account.invite", node: primaryNode.id, inputs: { account: "Beta", role: "admin" } });
    expect(calls).toEqual(["accounts.list"]);
    const beta = say("Beta");
    expect(beta.ok && beta.inputs.account).toBe("askconf-Beta");
    const listed = say("askconf-team");
    expect(listed.ok && listed.inputs.account).toBe("askconf-team");
    expect(say("nobody")).toMatchObject({ ok: false, reason: "inputs" });
    const twice = makeTransport({ [primaryNode.id]: [inviteAccount] }, { picks: () => ["a-Beta", "b-Beta"] });
    expect(resolveProposal(twice, { action: "account.invite", node: primaryNode.id, inputs: { account: "Beta", role: "admin" } }))
      .toMatchObject({ ok: false, reason: "inputs" });
  });
  it("refuses a proposed value outside a one:a|b choice or past a text:N length, as the form would", () => {
    const tune = makeAction({
      id: "model.tune", area: "server", label: "Tune", risk: "change",
      inputs: { mode: { label: "Mode", kind: "one:default|nonthinking" }, tag: { label: "Tag", kind: "text:8?" } },
    });
    const transport = makeTransport({ [primaryNode.id]: [tune] });
    const ask = (inputs: Inputs): AskProposal => ({ action: "model.tune", node: primaryNode.id, inputs });
    expect(resolveProposal(transport, ask({ mode: "default" })).ok).toBe(true);
    expect(resolveProposal(transport, ask({ mode: "bogus" }))).toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(transport, ask({ mode: "default", tag: "x".repeat(9) }))).toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(transport, ask({ mode: "default", tag: "x".repeat(8) })).ok).toBe(true);
    // The node refuses text that starts with "-" (policy.rs `text:` rule), so no card is offered for it.
    expect(resolveProposal(transport, ask({ mode: "default", tag: "-rf" }))).toMatchObject({ ok: false, reason: "inputs" });
  });

  it("takes a fleet node's name or id for a node.list pick, as the server proposes it (r8 rows 49 69 70 75 88)", () => {
    const removeNode = makeAction({
      id: "node.remove", area: "nodes", label: "Remove node", risk: "danger",
      inputs: { name: { label: "Node", kind: "pick:node.list" }, wipe: { label: "Wipe", kind: "bool" } },
    });
    // The node's picker lists fleet ids; the page in view may never have read it (an empty cache).
    for (const picks of [() => [], () => [primaryNode.id, workerNode.id, offlineNode.id]]) {
      const transport = makeTransport({ [primaryNode.id]: [removeNode] }, { picks });
      for (const name of [workerNode.name, workerNode.id, offlineNode.name]) {
        expect(resolveProposal(transport, { action: "node.remove", node: primaryNode.id, inputs: { name, wipe: true } }))
          .toMatchObject({ ok: true, node: primaryNode, inputs: { name, wipe: true } });
      }
      expect(resolveProposal(transport, { action: "node.remove", node: primaryNode.id, inputs: { name: "Elsewhere", wipe: true } }))
        .toMatchObject({ ok: false, reason: "inputs" });
    }
    // Two nodes with one name: the name tells neither apart, the id still does.
    const twin: NodeInfo = { id: "node-twin", name: workerNode.name, state: "online" };
    const twins = makeTransport({ [primaryNode.id]: [removeNode] }, { nodes: [primaryNode, workerNode, twin] });
    expect(resolveProposal(twins, { action: "node.remove", node: primaryNode.id, inputs: { name: workerNode.name, wipe: true } }))
      .toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(twins, { action: "node.remove", node: primaryNode.id, inputs: { name: twin.id, wipe: false } }))
      .toMatchObject({ ok: true, inputs: { name: twin.id, wipe: false } });
  });
});
