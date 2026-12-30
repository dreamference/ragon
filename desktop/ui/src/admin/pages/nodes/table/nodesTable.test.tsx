// @vitest-environment happy-dom
// Admin's Nodes page over the answer the server's test holds itself to (contracts/admin-api/nodes-page.json):
// one row for each state, driven through the whole page, with only the primary's transport stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import contract from "../../../../../../../contracts/admin-api/nodes-page.json";
import { AdminPage } from "../../../AdminShell";
import { connectAdmin } from "../../../production";
import { mockPrimary, type Action, type AdminTransport, type NodeInfo, type Session } from "../../../transport";
import { pairingText } from "../pairing/text";
import { capValue, nodeStates, readNodes, seatsInUse } from "./nodeRows";
import { placementText } from "../../placement/text";
import { REFRESH_MS } from "./NodesTable";
import { tableText as text } from "./text";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "admin1", role: "admin", apiKey: false };
const nodes: NodeInfo[] = contract.answer.nodes.filter(row => row.state !== "unpaired").map(({ id, name }) => ({ id, name, state: "online" }));
const everything = ["fleet.nodes", "fleet.cap.set", "fleet.user-cap.set", "node.drain", "node.undrain", "node.upgrade"];
const answer = () => structuredClone(contract.answer);

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.useRealTimers();
});

function primary(offered = everything, extra: Partial<AdminTransport> = {}) {
  const mock = mockPrimary();
  const base: Action = mock.catalogue(mock.primary)[0];
  const run = vi.fn<AdminTransport["run"]>(async () => ({ summary: "", ok: true }));
  const read = vi.fn<AdminTransport["read"]>(async () => answer());
  const transport: AdminTransport = {
    ...mock, nodes, primary: "node-a", run, read,
    catalogue: node => node === "node-a" ? offered.map(id => ({ ...base, id, area: "nodes" as const, inputs: {} })) : [],
    ...extra,
  };
  return { transport, run, read };
}

async function open(transport: AdminTransport, session = admin, openJob = (_id: string) => {}) {
  await act(async () => root.render(<AdminPage area="nodes" node={nodes[0]} session={session} transport={transport} openJob={openJob} />));
}
const row = (name: string) => [...host.querySelectorAll("tbody tr")].find(each => each.querySelector("th")?.textContent?.startsWith(name))!;
const button = (label: string, within: Element = host) => [...within.querySelectorAll("button")].find(each =>
  (each.getAttribute("aria-label") ?? each.textContent) === label)!;
const click = async (target: Element) => act(async () => { (target as HTMLElement).click(); });
async function save(label: string, value: string, submit: string) {
  const field = host.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click(button(submit));
}

describe("the table", () => {
  it("has one row for each node with its state, version, sessions and last error", async () => {
    await open(primary().transport);
    expect(host.querySelectorAll("tbody tr")).toHaveLength(contract.answer.nodes.length);
    for (const each of contract.answer.nodes) {
      const shown = row(each.name);
      expect(shown.querySelector("[data-node-state]")?.textContent).toContain(text.states[each.state as keyof typeof text.states]);
      expect(shown.textContent).toContain(each.version ?? text.unknown);
      if (each.detail) expect(shown.textContent).toContain(each.detail);
      if (each.lastError) expect(shown.textContent).toContain(each.lastError.text);
      else expect(shown.textContent).toContain(text.noError);
    }
    expect(row("alpha").textContent).toContain(text.primary);
    expect(row("beta").textContent).toContain("8 / 8");
    expect(row("epsilon").textContent).toContain("2 / 12");
    expect(row("beta").querySelector("time")?.textContent).toContain("UTC");
  });

  it("says that a node of another version is held out until it is updated", async () => {
    await open(primary().transport);
    expect(row("delta").textContent).toContain(text.reasonVersion);
  });

  it("says why a certificate is not accepted", async () => {
    await open(primary().transport);
    expect(row("eta").textContent).toContain(text.reasonNodeExpired);
    // The primary's own sentence is not said a second time; a reason without words is named as it is.
    for (const [reason, detail, said] of [
      ["node-expired", "The node's certificate has expired.", text.reasonNodeExpired],
      ["node-revoked", "", text.reasonNodeRevoked], ["primary-expired", "", "primary-expired"],
      ["refused", "One side refuses the other.", "One side refuses the other."],
    ]) {
      const other = answer();
      Object.assign(other.nodes.find(each => each.id === "node-g")!, { reason, detail });
      await open(primary(everything, { read: async () => other }).transport);
      expect([...row("eta").querySelectorAll("[data-node-state] p")].map(each => each.textContent)).toEqual([said]);
    }
  });

  it("counts against the seats that are in use: a saved cap above the measured seats adds none", () => {
    const seats = (cap: number | null, measured: number | null) => seatsInUse({ ...readNodes(answer()).nodes[0], cap, seats: measured });
    expect([seats(8, 4), seats(3, 4), seats(null, 4), seats(8, null), seats(null, null)]).toEqual([4, 3, 4, 8, null]);
  });

  it("says that a removed node has not confirmed that it deleted the cluster's secrets", async () => {
    await open(primary().transport);
    const notices = [...host.querySelectorAll("[data-node-secrets]")];
    expect(notices.map(each => each.textContent)).toEqual([text.secretsLeft("theta")]);
    // Its answer may have been lost after it deleted them (#1833): nobody knows that they are still there.
    expect(notices[0].textContent).toContain("theta was removed, but has not confirmed that it deleted the cluster's secrets.");
    expect(row("theta").querySelector("button, input")).toBeNull();
  });

  it("knows every state of the contract", () => {
    expect([...nodeStates]).toEqual(contract.states);
    expect(new Set(Object.keys(text.states))).toEqual(new Set(contract.states));
  });

  it("refuses an answer of another shape instead of drawing half of it", () => {
    expect(readNodes(answer()).nodes).toHaveLength(contract.answer.nodes.length);
    for (const change of [{ state: "well" }, { sessions: "3" }, { drained: undefined }, { lastError: { text: "x", when: "soon" } }, { id: "" }]) {
      const broken = answer();
      Object.assign(broken.nodes[0], change);
      expect(() => readNodes(broken)).toThrow();
    }
    expect(() => readNodes({ nodes: [] })).toThrow();
    expect(() => readNodes(null)).toThrow();
  });
});

describe("reading again", () => {
  it("reads by itself, and keeps the last rows with a notice when that fails", async () => {
    vi.useFakeTimers();
    const { transport, read } = primary();
    await open(transport);
    expect(read).toHaveBeenCalledTimes(1);
    read.mockRejectedValueOnce(new Error("gone"));
    await act(async () => { await vi.advanceTimersByTimeAsync(REFRESH_MS); });
    expect(host.textContent).toContain(text.failed);
    expect(row("alpha")).toBeTruthy();
    await act(async () => { await vi.advanceTimersByTimeAsync(REFRESH_MS); });
    expect(host.textContent).not.toContain(text.failed);
  });

  it("does not let an answer from before a drain undo it", async () => {
    const { transport, read } = primary();
    await open(transport);
    let late!: (value: Record<string, unknown>) => void;
    read.mockImplementationOnce(() => new Promise(resolve => { late = resolve; }));
    await click(button(text.refresh));
    const drained = answer();
    Object.assign(drained.nodes[1], { drained: true, state: "draining", reason: "admin" });
    read.mockImplementation(async () => drained);
    await click(button(text.drainNode("beta")));
    await click(button(text.confirm));
    await act(async () => late(answer()));
    expect(button(text.undrainNode("beta"))).toBeTruthy();
  });

  it("says so when the first read fails", async () => {
    await open(primary(everything, { read: async () => { throw new Error("gone"); } }).transport);
    expect(host.querySelector("[role=alert]")?.textContent).toBe(text.failed);
    expect(host.querySelector("table")).toBeNull();
  });
});

describe("drain", () => {
  it("drains a node after a confirmation, and ends a drain", async () => {
    const { transport, run } = primary();
    await open(transport);
    await click(button(text.drainNode("beta")));
    expect(run).not.toHaveBeenCalled();
    await click(button(text.cancel));
    expect(run).not.toHaveBeenCalled();
    await click(button(text.drainNode("beta")));
    await click(button(text.confirm));
    expect(run).toHaveBeenLastCalledWith({ primary: "node-a", node: "node-a", action: "node.drain", inputs: { name: "node-b" } });
    expect(host.textContent).toContain(text.saved);
    await click(button(text.undrainNode("epsilon")));
    await click(button(text.confirm));
    expect(run).toHaveBeenLastCalledWith({ primary: "node-a", node: "node-a", action: "node.undrain", inputs: { name: "node-e" } });
  });

  // bug #6147
  it.fails("opens the queued drain on the Nodes table without reporting it saved", async () => {
    const { transport, read, run } = primary();
    run.mockResolvedValueOnce({ summary: "Queued", ok: true, job: "drain-job" });
    const openJob = vi.fn();
    await open(transport, admin, openJob);
    await click(button(text.drainNode("beta")));
    await click(button(text.confirm));

    expect(openJob).toHaveBeenCalledWith("drain-job");
    expect(host.textContent).not.toContain(text.saved);
    expect(read).toHaveBeenCalledTimes(1);
  });

  // bug #6147
  it.fails("opens the queued undrain from Placement", async () => {
    const t = placementText;
    const { transport, run } = primary(["placement.show", "node.undrain"], {
      read: async () => ({ nodes: [{ node: "beta", drained: true, accepts: true, reservedFor: null }], recent: [] }),
    });
    run.mockResolvedValueOnce({ summary: "Queued", ok: true, job: "undrain-job" });
    const openJob = vi.fn();
    await open(transport, admin, openJob);
    await click(button(t["admin.placement.undrain"]));
    await click(button(t["admin.placement.confirm"]));

    expect(run).toHaveBeenCalledWith(expect.objectContaining({ action: "node.undrain" }));
    expect(openJob).toHaveBeenCalledWith("undrain-job");
  });

  it("offers no drain for the primary itself", async () => {
    await open(primary().transport);
    expect(button(text.drainNode("alpha"))).toBeUndefined();
  });

  it("says that nothing was done when the primary refuses", async () => {
    const { transport, run } = primary();
    run.mockResolvedValueOnce({ summary: "no", ok: false });
    await open(transport);
    await click(button(text.drainNode("beta")));
    await click(button(text.confirm));
    expect([...host.querySelectorAll("[role=alert]")].map(each => each.textContent)).toContain(text.notSaved);
    expect(host.textContent).not.toContain(text.saved);
  });

  it("follows the primary's own word on whether it can drain, whatever this page was built with", async () => {
    const offers = async (planned: object) => {
      const risky = { risk: "risky", inputs: { name: "pick:node.list" }, ...planned };
      const actions = { "fleet.nodes": { risk: "read", inputs: {} }, "node.drain": risky, "node.undrain": risky };
      const transport = await connectAdmin(async message => {
        if (message.type === "admin/nodes") return { status: 200, body: { primary: "node-a", nodes } };
        if (message.type === "admin/catalogue") return { status: 200, body: { actions } };
        return { status: 503, body: {} };
      }, true);
      return transport.catalogue("node-a").map(action => action.id).filter(id => id.includes("drain")).sort();
    };
    expect(await offers({})).toEqual(["node.drain", "node.undrain"]);
    expect(await offers({ planned: "SINGLE_ENDPOINT" })).toEqual([]);
  });

  it("is off where the primary does not offer it", async () => {
    await open(primary(["fleet.nodes"]).transport);
    expect(host.textContent).toContain(text.drainUnavailable);
    expect([...host.querySelectorAll<HTMLButtonElement>("tbody button")].every(each => each.disabled)).toBe(true);
  });
});

describe("caps", () => {
  it("saves a lowered cap and takes it away again", async () => {
    const { transport, run } = primary();
    await open(transport);
    await save(text.capNode("epsilon"), "5", text.capSaveNode("epsilon"));
    expect(run).toHaveBeenLastCalledWith({ primary: "node-a", node: "node-a", action: "fleet.cap.set", inputs: { node: "node-e", cap: 5 } });
    expect(host.textContent).toContain(text.saved);
    await save(text.capNode("beta"), "", text.capSaveNode("beta"));
    expect(run).toHaveBeenLastCalledWith({ primary: "node-a", node: "node-a", action: "fleet.cap.set", inputs: { node: "node-b" } });
  });

  it("does not send a cap above the node's seats", async () => {
    const { transport, run } = primary();
    await open(transport);
    await save(text.capNode("epsilon"), "13", text.capSaveNode("epsilon"));
    expect(run).not.toHaveBeenCalled();
    expect(row("epsilon").textContent).toContain(text.capRange("12"));
    expect(["0", "-1", "1.5", "x", "13"].map(typed => capValue(typed, 12))).toEqual(Array(5).fill(undefined));
    expect([capValue(" 12 ", 12), capValue("", 12), capValue("40", null)]).toEqual([12, null, 40]);
  });

  it("saves the sessions per user", async () => {
    const { transport, run } = primary();
    await open(transport);
    expect(host.querySelector<HTMLInputElement>(`input[aria-label="${text.userCap}"]`)!.value).toBe("4");
    await save(text.userCap, "6", text.capSave);
    expect(run).toHaveBeenLastCalledWith({ primary: "node-a", node: "node-a", action: "fleet.user-cap.set", inputs: { cap: 6 } });
    await save(text.userCap, "", text.capSave);
    expect(run).toHaveBeenLastCalledWith({ primary: "node-a", node: "node-a", action: "fleet.user-cap.set", inputs: {} });
    await save(text.userCap, "1025", text.capSave);
    expect(run).toHaveBeenCalledTimes(2);
    expect(host.textContent).toContain(text.capRange("1024"));
  });
});

describe("a node that an older release paired", () => {
  it("is not paired yet, and one click pairs it", async () => {
    const { transport, run, read } = primary();
    run.mockResolvedValueOnce({ summary: "", job: "job-1" });
    const openJob = vi.fn();
    await open(transport, admin, openJob);
    expect(row("kappa").querySelector("[data-node-state]")?.textContent).toBe(text.states["old-way"] + text.oldWay);
    expect(row("kappa").querySelectorAll("input")).toHaveLength(0);
    expect(row("kappa").querySelectorAll("button")).toHaveLength(1);
    const before = read.mock.calls.length;
    await click(button(text.pairNode("kappa")));
    expect(run).toHaveBeenCalledExactlyOnceWith({ primary: "node-a", node: "node-a", action: "node.upgrade", inputs: { name: "node-j" } });
    expect(openJob).toHaveBeenCalledExactlyOnceWith("job-1");
    expect(host.textContent).toContain(text.pairStarted("kappa"));
    expect(read.mock.calls.length).toBe(before + 1);
  });

  it("is the only one with that button, which is off where the primary does not offer it", async () => {
    await open(primary().transport);
    expect(host.querySelectorAll("[data-admin-control='nodes.pair']")).toHaveLength(1);
    await open(primary(everything.filter(id => id !== "node.upgrade")).transport);
    expect((button(text.pairNode("kappa")) as HTMLButtonElement).disabled).toBe(true);
  });

  it("is added again, not paired, when its pairing does not name the primary", async () => {
    const command = "ragon-admin node add kappa --user ana";
    const nodes = answer().nodes.map(each =>
      each.name === "kappa" ? { ...each, reason: "no-primary-id", detail: "In English.", addCommand: command } : each);
    const { transport, run } = primary(everything, { read: async () => ({ ...answer(), nodes }) });
    await open(transport);
    expect(host.querySelectorAll("[data-admin-control='nodes.pair']")).toHaveLength(0);
    expect(row("kappa").querySelector("[data-node-state]")?.textContent).toBe(text.states["old-way"] + text.oldWayAgain);
    expect(row("kappa").querySelectorAll("button")).toHaveLength(1);
    await click(button(text.addAgainNode("kappa")));
    const dialog = host.querySelector("dialog")!;
    expect(dialog.querySelector("output")?.textContent).toBe(command);
    expect(dialog.textContent).toContain(text.addAgainHow("kappa", "alpha"));
    await click(dialog.querySelector("[data-admin-control='nodes.add-again-close']")!);
    expect(host.querySelector("dialog")).toBeNull();
    expect(run).not.toHaveBeenCalled();
  });

  it("says that nothing was done when the primary refuses", async () => {
    const { transport, run } = primary();
    run.mockResolvedValueOnce({ summary: "no", ok: false });
    const openJob = vi.fn();
    await open(transport, admin, openJob);
    await click(button(text.pairNode("kappa")));
    expect([...host.querySelectorAll("[role=alert]")].map(each => each.textContent)).toContain(text.notSaved);
    expect(openJob).not.toHaveBeenCalled();
  });
});

describe("a primary without nodes", () => {
  it("says that an empty field means no cap on a user's sessions, also while a cap is saved", async () => {
    let saved: number | null = null;
    const { transport, run } = primary(everything, {
      read: async () => ({ ...answer(), userCap: saved, userCapDefault: null, nodes: answer().nodes.slice(0, 1) }),
    });
    run.mockImplementation(async ({ inputs }) => { saved = (inputs.cap as number | undefined) ?? null; return { summary: "", ok: true }; });
    const field = () => host.querySelector<HTMLInputElement>(`input[aria-label="${text.userCap}"]`)!;
    const says = (value: string) => {
      expect(field().value).toBe(value);
      expect(field().title).toBe(text.userCapNone);
      expect(host.textContent).toContain(text.userCapNone);
      expect(host.textContent).not.toContain(text.userCapHint("4"));
    };
    await open(transport);
    says("");
    await save(text.userCap, "2", text.capSave);
    says("2");
    await save(text.userCap, "", text.capSave);
    expect(run).toHaveBeenLastCalledWith({ primary: "node-a", node: "node-a", action: "fleet.user-cap.set", inputs: {} });
    says("");
    await open(primary().transport);
    expect(host.textContent).not.toContain(text.userCapNone);
    expect(host.textContent).toContain(text.userCapHint("4"));
  });
});

describe("pairing", () => {
  const request = { id: "0".repeat(32), nodeId: "node-new", code: "ABCD-EFGH-JKMN-PQRS" };

  it("pairs a box with one click and reads the table again", async () => {
    const approve = vi.fn(async (id: string) => ({ status: "approved" as const, id }));
    const { transport, read } = primary(everything, { pairing: { pending: async () => [request], approve } });
    await open(transport);
    const before = read.mock.calls.length;
    await click(button(pairingText.approveNode("node-new")));
    expect(approve).toHaveBeenCalledExactlyOnceWith(request.id);
    expect(read.mock.calls.length).toBe(before + 1);
    expect(host.textContent).toContain(pairingText.approved(request.id));
  });

  it("is not there for a user who is no admin", async () => {
    const { transport } = primary(everything, { pairing: { pending: async () => [request], approve: async id => ({ status: "approved", id }) } });
    await open(transport, { ...admin, role: "user" });
    expect(button(pairingText.approveNode("node-new"))).toBeUndefined();
  });
});

describe("an older primary without the table", () => {
  it("keeps the drain buttons of the placement rules, and has only one set of them with the table", async () => {
    const placement = { recent: [], nodes: [{ node: "beta", accepts: true, reservedFor: null, drained: false }] };
    const read = async (_node: string, action: string) => action === "placement.show" ? placement : answer();
    await open(primary(["placement.show", "node.drain", "node.undrain"], { read }).transport);
    expect(host.querySelectorAll("[data-admin-control='placement.drain']")).toHaveLength(1);
    expect(host.querySelector("[data-node-state]")).toBeNull();
    await open(primary([...everything, "placement.show"], { read }).transport);
    expect(host.querySelectorAll("[data-admin-control='placement.drain']")).toHaveLength(0);
    expect(host.querySelectorAll("[data-admin-control='nodes.drain']").length).toBeGreaterThan(0);
  });
});
