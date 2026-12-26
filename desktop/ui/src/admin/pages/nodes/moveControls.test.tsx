// @vitest-environment happy-dom
// The Move primary form and the certificate card on the real Nodes page over the app's own transport; only the
// primary is stood in for: its nodes, the job a move runs as, and its certificate.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { fakeNode, PRIMARY, typeInto } from "../fakeNode.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const KAPPA = "22222222-2222-4222-8222-222222222222";
const OMEGA = "33333333-3333-4333-8333-333333333333";
const JOB = "0123456789abcdef";
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;
/** The certificate the primary hands out; its DER bytes are "ragon". */
const PEM = "-----BEGIN CERTIFICATE-----\ncmFnb24=\n-----END CERTIFICATE-----\n";

let host: HTMLDivElement;
let root: Root;
let nodes: NodeInfo[];
let accounts: boolean;
let fake: ReturnType<typeof fakeNode>;
/** What the primary says of the move's job, when it answers at all. */
let job: { state: string; result?: object } | undefined;
let jobReads: string[];
/** The password proofs asked for, each with the request it was asked for. */
let proofs: Record<string, unknown>[];
/** The actions that reached the primary with no proof. */
let unproven: unknown[];
let authority: { status: number; body: object };
let saved: [string, Blob | undefined][];
let blobs: Map<string, Blob>;
/** The files the browser was given: each name with its text. */
const downloads = () => Promise.all(saved.map(async ([name, blob]) => [name, await blob?.text()]));
let clipboard: string[];

const card = (title: string) => {
  const found = [...host.querySelectorAll<HTMLElement>("section")].find(each => each.querySelector("h2")?.textContent === title);
  if (!found) throw new Error(`no part ${title}`);
  return found;
};
const move = () => card("Move the primary");
const certificate = () => card("Certificate of the primary");
const button = (within: ParentNode, name: string) => {
  const found = [...within.querySelectorAll("button")].filter(each => (each.getAttribute("aria-label") ?? each.textContent) === name);
  expect(found, `button ${name}`).toHaveLength(1);
  return found[0];
};
const press = (within: ParentNode, name: string) => act(async () => button(within, name).click());
const lines = (within: ParentNode) => [...within.querySelectorAll("h3, p")].map(each => each.textContent);

async function show(): Promise<void> {
  fake = fakeNode({
    risks: { "node.primary": "danger" },
    read: () => undefined,
    act: () => ({ summary: "" }),
  });
  const send: typeof fake.send = async message => {
    const m = message as Record<string, unknown>;
    if (m.type === "admin/nodes") return { status: 200, body: { primary: PRIMARY, nodes } };
    if (m.type === "admin/stepUp") proofs.push(m);
    if (m.type === "admin/run" && !m.stepUp) unproven.push(m.action);
    if (m.type === "admin/public/authority") return authority;
    if (m.type === "admin/v1/operation") {
      jobReads.push(`${String(m.node)} ${String(m.job)}`);
      return job ? { status: 200, body: { id: JOB, node: PRIMARY, action: "node.primary", ...job } } : { status: 502, body: {} };
    }
    const reply = await fake.send(message);
    // A move runs as a job: the web server answers with its id in place of a result.
    return m.type === "admin/run" && reply.status === 200 ? { status: 200, body: { ok: true, job: JOB } } : reply;
  };
  const transport = await connectAdmin(send, accounts);
  await act(async () => root.render(
    <AdminPage area="nodes" node={nodes[0]} session={{ ...session, accounts }} transport={transport} openJob={() => {}} />,
  ));
  await act(async () => { await vi.advanceTimersByTimeAsync(0); });
}
/** Lets the page wait `ms` and read what the wait led to. */
const wait = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
/** Waits for what does not hang on the clock (a digest) until `check` holds; the page's own timers stand still. */
async function until(check: () => void): Promise<void> {
  for (let turn = 0; ; turn++) {
    await act(async () => { await new Promise(resolve => setImmediate(resolve)); });
    try { return check(); } catch (error) { if (turn === 500) throw error; }
  }
}
const running = () => until(() => expect(lines(move())).toEqual(["Moving the primary to kappa…"]));
const choose = (id: string) => act(async () => {
  const select = move().querySelector("select")!;
  select.value = id;
  select.dispatchEvent(new Event("change", { bubbles: true }));
});
/** Goes through the form to the running move, with the password typed. */
async function start(proof = "pw"): Promise<void> {
  await choose(KAPPA);
  await press(move(), "Move the primary");
  await typeInto(move().querySelector<HTMLInputElement>('input[name="password"]')!, proof);
  await press(move(), "Move the primary");
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
  nodes = [{ id: PRIMARY, name: "alpha", state: "online" }, { id: KAPPA, name: "kappa", state: "online" }, { id: OMEGA, name: "omega", state: "online" }];
  accounts = true;
  job = { state: "running" };
  jobReads = [];
  proofs = [];
  unproven = [];
  authority = { status: 200, body: { ok: true, pem: PEM, web: "https://alpha.local:8443" } };
  saved = [];
  clipboard = [];
  // The browser's end of a download: a link to a blob that is still held when the link is pressed.
  blobs = new Map();
  vi.spyOn(URL, "createObjectURL").mockImplementation(blob => { const url = `blob:test/${blobs.size}`; blobs.set(url, blob as Blob); return url; });
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(url => { blobs.delete(url); });
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) { saved.push([this.download, blobs.get(this.href)]); });
  vi.stubGlobal("navigator", { ...navigator, clipboard: { writeText: async (text: string) => { clipboard.push(text); } } });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("the Move primary form (#3567)", () => {
  it("offers every other node by name, says what the move does, and Back returns to the choice", async () => {
    await show();
    expect([...move().querySelectorAll("option")].slice(1).map(each => each.textContent)).toEqual(["kappa", "omega"]);
    expect(lines(move())).toEqual(["alpha is the primary. Choose the node that takes its place."]);
    await choose(OMEGA);
    expect(lines(move())).toEqual([
      "Move the primary from alpha to omega?",
      "The accounts, the keys, the phone bridges and Admin mode move to omega.",
      "Every other node then follows omega, and its root helper trusts omega's ticket key.",
      "alpha stays in the group as a secondary.",
      "If any step fails, every change is rolled back and nothing moves.",
      "Your connection to alpha will drop. The page reconnects when it is back, or open Admin mode on omega.",
    ]);
    await press(move(), "Back");
    expect(move().querySelector("select")!.value).toBe("");
    expect(fake.received).toEqual([]);
  });

  it("starts the move only with the password, follows its job, and names the new primary", async () => {
    await show();
    await choose(KAPPA);
    await press(move(), "Move the primary");
    expect(move().querySelector<HTMLInputElement>("input")!.type).toBe("password");
    await press(move(), "Move the primary");
    expect([proofs, unproven]).toEqual([[], []]);
    await typeInto(move().querySelector<HTMLInputElement>('input[name="password"]')!, "pw");
    await press(move(), "Move the primary");
    await running();

    // The proof holds for this move alone: it is bound to the sha256 of {"primaryId":"2222…","self":false}.
    expect(proofs).toMatchObject([{ node: PRIMARY, action: "node.primary", password: "pw", inputsHash: "d17f46af7d0ad3149303fe4f636c95dfa496a57464e6fa1a4580d68357302012" }]);
    expect(fake.received).toEqual([{ action: "node.primary", inputs: { primaryId: KAPPA, self: false }, stepUp: "proof-pw" }]);
    expect(lines(move())).toEqual(["Moving the primary to kappa…"]);

    await wait(3000);
    await wait(3000);
    expect(jobReads).toEqual([`${PRIMARY} ${JOB}`, `${PRIMARY} ${JOB}`]);
    expect(lines(move())).toEqual(["Moving the primary to kappa…"]);
    job = { state: "succeeded", result: { summary: "moved", move: { ok: true, primary: KAPPA, steps: [], manual: [] } } };
    await wait(3000);
    expect(lines(move())).toEqual(["kappa is the primary now. Open Admin mode on kappa to continue."]);
    await wait(60_000);
    expect(jobReads).toHaveLength(3);
  });

  it("asks for the primary's name where there are no accounts, and takes no other", async () => {
    accounts = false;
    await show();
    await start("kappa");
    expect(fake.received).toEqual([]);
    expect(move().querySelector("form label")!.textContent).toBe("Type alpha to confirm the move. ");
    await typeInto(move().querySelector<HTMLInputElement>('input[name="password"]')!, "alpha");
    await press(move(), "Move the primary");
    await running();
    expect(fake.received).toEqual([{ action: "node.primary", inputs: { primaryId: KAPPA, self: false }, stepUp: "alpha" }]);
  });

  it("is blocked while a node is offline, and names it", async () => {
    nodes[2] = { ...nodes[2], state: "offline" };
    await show();
    expect(move().querySelector('[role="alert"]')?.textContent).toBe("omega is offline. Every node must be online before the move.");
    expect(move().querySelector("select")!.disabled).toBe(true);
  });

  it("says which step failed when the move was rolled back", async () => {
    await show();
    await start();
    await running();
    job = { state: "failed", result: { summary: "", move: { ok: false, primary: PRIMARY, manual: [],
      steps: [{ step: "accounts", ok: true, summary: "" }, { step: "bridges", ok: false, summary: "no answer" }] } } };
    await wait(3000);
    expect(move().querySelector('[role="alert"]')?.textContent).toBe("The move failed and was rolled back. alpha is still the primary.");
    expect([...move().querySelectorAll("li")].map(each => each.textContent)).toEqual(["✓ Accounts", "✗ Phone bridges: no answer"]);
  });

  it("does not take another node's job for the move's", async () => {
    await show();
    await start();
    await running();
    job = { state: "succeeded", node: OMEGA, result: { summary: "", move: { ok: true, primary: KAPPA, steps: [], manual: [] } } } as typeof job;
    await wait(3000);
    expect(jobReads).toHaveLength(1);
    expect(lines(move())).toEqual(["Moving the primary to kappa…"]);
  });

  it("goes back to the choice after a job that ended without an answer", async () => {
    await show();
    await start();
    await running();
    job = { state: "cancelled" };
    await wait(3000);
    expect(move().querySelector('[role="alert"]')?.textContent).toBe("The move's job ended (cancelled) without an answer.");
    await press(move(), "Back");
    expect(move().querySelector("select")).not.toBeNull();
  });
});

describe("the certificate card (#3559)", () => {
  it("saves the certificate the primary handed out, under the name its lines use", async () => {
    await show();
    await until(() => expect(certificate().getAttribute("data-state")).toBe("ready"));
    // sha256 of the five bytes "ragon", from sha256sum.
    expect(certificate().querySelector(".admin-authority-print")!.textContent).toBe("A2:EE:E9:51:18:F1:02:E2:E8:F3:F1:63:EC:B9:C7:E5:1C:D8:A9:9F:9B:ED:D6:17:15:22:AE:88:1D:AE:A0:40");
    expect(await downloads()).toEqual([]);
    await press(certificate(), "Download the certificate");
    expect(await downloads()).toEqual([["ragon-ca.pem", PEM]]);
  });

  it("offers neither a key nor a page in the certificate's place, and Try again reads it anew", async () => {
    authority = { status: 200, body: { ok: true, pem: "-----BEGIN PRIVATE KEY-----\ncmFnb24=\n-----END PRIVATE KEY-----\n", web: null } };
    await show();
    await until(() => expect(certificate().getAttribute("data-state")).toBe("failed"));
    expect(certificate().querySelector('[role="alert"]')?.textContent).toBe("The certificate could not be read.");

    authority = { status: 503, body: {} };
    await press(certificate(), "Try again");
    await until(() => expect(certificate().getAttribute("data-state")).toBe("failed"));

    authority = { status: 200, body: { ok: true, pem: PEM, web: null } };
    await press(certificate(), "Try again");
    await until(() => expect(certificate().getAttribute("data-state")).toBe("ready"));
    expect(certificate().querySelector('[role="alert"]')).toBeNull();
    await press(certificate(), "Download the certificate");
    expect(await downloads()).toEqual([["ragon-ca.pem", PEM]]);
  });
});

describe("the Copy buttons of the Nodes page (#3564)", () => {
  it("copy the line of the tool they stand beside, with the primary's own address", async () => {
    await show();
    await until(() => expect(certificate().getAttribute("data-state")).toBe("ready"));
    await press(certificate(), "Copy the line for curl");
    expect(clipboard).toEqual(["curl --cacert ragon-ca.pem https://alpha.local:8443/ragon/v1/ca.pem"]);
    expect([...certificate().querySelectorAll('[role="status"]')].map(each => each.textContent)).toEqual(["curl line copied to clipboard."]);
    await press(certificate(), "Copy the line for git");
    expect(clipboard[1]).toBe('git config --global http.https://alpha.local:8443/.sslCAInfo "$PWD/ragon-ca.pem"');
    expect([...certificate().querySelectorAll('[role="status"]')].map(each => each.textContent)).toEqual(["git line copied to clipboard."]);
  });

  it("copy the command of a move's step to do by hand", async () => {
    await show();
    await start();
    await running();
    job = { state: "failed", result: { summary: "", move: { ok: false, primary: PRIMARY, steps: [], manual: ["ragon-admin node repair kappa", "ragon-admin node repair omega"] } } };
    await wait(3000);
    expect(move().querySelector('[role="alert"]')?.textContent).toBe("The move failed and some nodes could not be set back. Run these at each node:");
    const rows = [...move().querySelectorAll("li")];
    expect(rows.map(each => each.querySelector("code")?.textContent)).toEqual(["ragon-admin node repair kappa", "ragon-admin node repair omega"]);
    await press(rows[1], "Copy");
    expect(clipboard).toEqual(["ragon-admin node repair omega"]);
  });
});
