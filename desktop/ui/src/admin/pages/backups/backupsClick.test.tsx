// @vitest-environment happy-dom
// The Backups page, driven the way a person drives it: click "Back up all N nodes" and read what the page then says.
// The page, its request builder and the confirmation are real; only the node's answers are a stand-in transport.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { mockPrimary, type Action, type AdminTransport, type Request, type Result, type StepUpRequired } from "../../transport";
import { BackupsPage } from "./BackupsPage";
import { backupsText } from "./english";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const nodes = [
  { id: "primary", name: "attic", state: "online" as const },
  { id: "member", name: "cellar", state: "online" as const },
];
const session = { signedIn: true, role: "admin", accounts: true, local: false, reachable: true, user: "sample", apiKey: false };
const backupNow: Action = {
  id: "backup.now", area: "backups", label: "Back up now", risk: "change", inputs: {},
  effect: (node, inputs) => `backup.now ${node} ${JSON.stringify(inputs)}`, command: () => "ragon-admin backup now",
};

function fakeNode() {
  const runs: Request[] = [];
  let last: unknown = null;
  const transport: AdminTransport = {
    ...mockPrimary(),
    nodes, primary: "primary",
    catalogue: () => [backupNow],
    async run(request): Promise<Result | StepUpRequired> {
      runs.push(request);
      if (request.action === "backup.status") {
        return { summary: "", fields: { destination: "nas", fingerprint: "abcd1234abcd1234", timezone: "UTC", next: "", schedule: null, last, backups: [] } } as Result;
      }
      if (request.action === "backup.destinations") return { summary: "", fields: { node: request.node, items: ["nas"] } } as Result;
      if (request.action === "backup.now") {
        last = { at: "2026-12-04T10:00:00+00:00", ok: true, message: "Backed up 2 nodes." };
        return { summary: "Backed up 2 nodes." };
      }
      throw new Error("refused");
    },
  };
  return { transport, runs };
}

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); document.body.innerHTML = ""; });

const settle = async () => { await act(async () => { await new Promise(done => setTimeout(done, 0)); }); };
const control = (name: string) => document.querySelector<HTMLButtonElement>(`[data-admin-control="${name}"]`)!;

describe("the Backups page buttons (tracker #3478)", () => {
  it("shows why native backups are unavailable without offering changes or showing an error", async () => {
    const { transport } = fakeNode();
    const reason = "Backups from this page require a Linux node in this version.";
    transport.catalogue = () => ["backup.now", "backup.set", "backup.destination", "backup.restore"].map(id => ({ ...backupNow, id }));
    transport.run = async request => {
      if (request.action !== "backup.status") throw new Error("unexpected request");
      return { summary: "", fields: { destination: "", next: "", fingerprint: "", backups: [], unavailableReason: reason } };
    };
    await act(async () => { root.render(<BackupsPage node={nodes[0]} session={session} transport={transport} />); });
    await settle();
    expect(host.textContent).toContain(reason);
    expect(host.textContent).not.toContain(backupsText.unreadable);
    expect(host.querySelector('[role="alert"]')).toBeNull();
    expect(host.querySelector('form, [data-admin-control], [role="dialog"]')).toBeNull();
  });

  it("Back up all nodes asks the primary for the whole fleet and shows its answer", async () => {
    const { transport, runs } = fakeNode();
    await act(async () => { root.render(<BackupsPage node={{ ...nodes[0], hasSource: false }} session={session} transport={transport} />); });
    await settle();
    const button = control("backup-fleet");
    expect(button.textContent).toBe(backupsText.backUpAll(2));
    const before = runs.length;
    await act(async () => { button.click(); });
    await settle();
    const sent = runs.slice(before).filter(request => request.action === "backup.now");
    expect(sent).toEqual([{ node: "primary", action: "backup.now", inputs: {} }]);
    expect([...document.querySelectorAll('[role="status"]')].map(element => element.textContent)).toContain("Backed up 2 nodes.");
    // The page re-reads the status afterwards and shows the new last result.
    expect(document.body.textContent).toContain(`${backupsText.lastOk}: Backed up 2 nodes.`);
  });

  it("Back up this node names only this node", async () => {
    const { transport, runs } = fakeNode();
    await act(async () => { root.render(<BackupsPage node={nodes[1]} session={session} transport={transport} />); });
    await settle();
    await act(async () => { control("backup-node").click(); });
    await settle();
    expect(runs.filter(request => request.action === "backup.now")).toEqual([{ node: "member", action: "backup.now", inputs: { nodes: ["member"] } }]);
  });

  it.fails("a started backup opens its job and reads the status again when the job ends", async () => {
    const { transport, runs } = fakeNode();
    const answer = transport.run;
    transport.run = async request => request.action === "backup.now"
      ? (runs.push(request), { summary: "Started.", job: "j1" })
      : answer(request);
    let state = "running";
    transport.readJob = async id => ({ id, state, summary: "" }) as Awaited<ReturnType<NonNullable<AdminTransport["readJob"]>>>;
    const opened: string[] = [];
    await act(async () => { root.render(<BackupsPage node={nodes[1]} session={session} transport={transport} openJob={id => opened.push(id)} />); });
    await settle();
    await act(async () => { control("backup-node").click(); });
    await settle();
    expect(opened).toEqual(["j1"]);
    // While it runs the status is not read again and the button stays off.
    const reads = () => runs.filter(request => request.action === "backup.status").length;
    const before = reads();
    expect(control("backup-node").disabled).toBe(true);
    state = "failed";
    await act(async () => { await new Promise(done => setTimeout(done, 1200)); });
    expect(reads()).toBe(before + 1);
    expect(control("backup-node").disabled).toBe(false);
  });
});
