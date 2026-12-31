import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { NodeInfo } from "../../../transport";
import { MoveBody } from "./MovePage";
import { BACKOFF_MAX_MS, FOLLOW_MS, RECONNECT_MS, choose, confirm, ended, follow, followDelay, mockMove, readMoveJob, start, type MoveResult } from "./moveFlow";
import { AdminPage } from "../../../AdminShell";
import { mockPrimary } from "../../../transport";

const nodes: NodeInfo[] = [
  { id: "n-old", name: "old", state: "online" },
  { id: "n-new", name: "new", state: "online" },
  { id: "n-member", name: "member", state: "online" },
];
const steps = [{ step: "check", ok: true, summary: "Done." }, { step: "members", ok: false, summary: "member did not answer" }];
const noop = () => {};
const page = (state: Parameters<typeof MoveBody>[0]["state"]) =>
  render(h(MoveBody, { state, primary: "n-old", onPick: noop, onStart: noop, onBack: noop, onProof: noop }));

describe("A30 move primary", () => {
  it("offers every secondary and blocks the move while a node is offline", () => {
    expect(choose(nodes, "n-old")).toEqual({ phase: "choose", candidates: ["n-new", "n-member"], blocked: null });
    const down = choose([...nodes.slice(0, 2), { ...nodes[2], state: "offline" }], "n-old");
    expect(down).toMatchObject({ blocked: "member is offline. Every node must be online before the move." });
    expect(page(down)).toContain("disabled");
    expect(choose(nodes.slice(0, 1), "n-old")).toMatchObject({ blocked: "There is no other node to move the primary to." });
  });

  it("confirms with the exact text: what moves, who follows, roll back and the dropped connection", () => {
    const state = confirm(nodes, "n-old", "n-new");
    const html = page(state);
    expect(html).toContain("Move the primary from old to new?");
    expect(html).toContain("The accounts, the keys, the phone bridges and Admin mode move to new.");
    expect(html).toContain("old stays in the group as a secondary.");
    expect(html).toContain("every change is rolled back");
    expect(html).toContain("Your connection to old will drop.");
  });

  it("starts node.primary on the primary only after the password, as a job", async () => {
    const t = mockMove({ stepUp: true });
    expect(await start(t, "n-old", "n-new")).toEqual({ phase: "step-up", target: "n-new" });
    expect(await start(t, "n-old", "n-new", "token")).toEqual({ phase: "running", target: "n-new", job: "job1" });
    expect(t.calls).toEqual([
      { node: "n-old", action: "node.primary", inputs: { primaryId: "n-new" } },
      { node: "n-old", action: "node.primary", inputs: { primaryId: "n-new" } },
    ]);
    expect(await start(mockMove({ reject: true }), "n-old", "n-new")).toMatchObject({ phase: "failed" });
  });

  it("shows when the move carried over company sign-in setup", () => {
    const move = { ok: true, primary: "n-new", steps: [], manual: [], companySignInCarried: true };
    const job = readMoveJob({
      id: "job1", node: "n-old", action: "node.primary", state: "succeeded", result: { move },
    }, "n-old", "job1");
    const html = page(ended(job.result, "n-old", "n-new"));
    expect(html).toContain("Company sign-in setup was carried over.");
  });

  it("ends on moved, rolled back or the manual steps from the job's answer", async () => {
    const moved: MoveResult = { ok: true, summary: "", primary: "n-new", steps: [], manual: [] };
    const back: MoveResult = { ok: false, summary: "", primary: "n-old", steps, manual: [] };
    const left: MoveResult = { ...back, manual: ["On n-member: ragon-admin node primary n-old"] };
    const running = { phase: "running" as const, target: "n-new", job: "job1" };
    expect(await follow(mockMove(), "n-old", running)).toBe(running);
    expect(await follow(mockMove({ result: moved }), "n-old", running)).toMatchObject({ phase: "moved" });
    const rolled = ended(back, "n-old", "n-new");
    expect(rolled).toMatchObject({ phase: "rolled-back", line: "The move failed and was rolled back. n-old is still the primary." });
    expect(page(rolled)).toContain("✗ The other nodes follow it: member did not answer");
    const manual = ended(left, "n-old", "n-new");
    expect(manual.phase).toBe("manual");
    expect(page(manual)).toContain("<code>On n-member: ragon-admin node primary n-old</code>");
    expect(page(ended(moved, "n-old", "n-new"))).toContain("n-new is the primary now. Open Admin mode on n-new to continue.");
    expect(ended(undefined, "n-old", "n-new")).toMatchObject({ phase: "failed" });
  });

  it("backs off while the primary does not answer, then shows the last known state after five minutes (spec 4.6)", async () => {
    const running = { phase: "running" as const, target: "n-new", job: "job1" };
    const down = mockMove({ down: true });
    expect(followDelay(running)).toBe(FOLLOW_MS);
    let state = await follow(down, "n-old", running, 1000);
    expect(state).toMatchObject({ phase: "running", misses: 1, since: 1000 });
    const delays: number[] = [];
    for (let i = 0; i < 6; i++) {
      if (state.phase !== "running") throw new Error(state.phase);
      delays.push(followDelay(state));
      state = await follow(down, "n-old", state, 2000 + i);
    }
    expect(delays).toEqual([3000, 6000, 12000, 24000, BACKOFF_MAX_MS, BACKOFF_MAX_MS]);
    if (state.phase !== "running") throw new Error(state.phase);
    expect(await follow(mockMove(), "n-old", state, 5000)).toEqual(running);
    const lost = await follow(down, "n-old", state, 1000 + RECONNECT_MS);
    expect(lost).toMatchObject({ phase: "lost", target: "n-new" });
    expect(page(lost)).toContain("n-old has not answered for five minutes; the move was still running when it last answered. Open Admin mode on n-new");
  });

  it("names a lost seal: the new node is the primary and nothing was rolled back", () => {
    const unsealed: MoveResult = { ok: false, summary: "", primary: "n-new", steps, manual: ["On n-new: rm ~/.config/dreamference/primary-jwt.pub.pem"] };
    const state = ended(unsealed, "n-old", "n-new");
    expect(state.phase).toBe("manual");
    const html = page(state);
    expect(html).toContain("n-new is the primary now and every node follows it, but n-new did not confirm its last step. Nothing was rolled back.");
    expect(html).not.toContain("could not be set back");
    expect(html).toContain("<code>On n-new: rm ~/.config/dreamference/primary-jwt.pub.pem</code>");
  });
});

it("mounts both fleet workflows from the primary catalogue and checks move job identity", async () => {
  const { readMoveJob } = await import("./moveFlow");
  const transport = mockPrimary();
  const base = transport.catalogue(transport.primary)[0];
  const scoped = { ...transport, catalogue: (id: string) => (id === transport.primary ? ["node.primary", "placement.show"] : []).map(id => ({ ...base, id, area: "nodes" as const })),
    moveJob: async () => ({ state: "running" as const }) };
  const page = render(h(AdminPage, { area: "nodes", node: { ...transport.nodes[1], state: "offline" }, session: { signedIn: true, role: "admin", accounts: true,
    local: false, reachable: true, user: "sample", apiKey: false }, transport: scoped, openJob() {} }));
  expect(page).toContain("Fleet placement");
  expect(page).toContain("Move the primary");
  const record = { id: "job", node: "p", action: "node.primary", state: "queued" };
  expect(readMoveJob(record, "p", "job")).toEqual({ state: "running" });
  expect(readMoveJob({ ...record, state: "succeeded" }, "p", "job")).toEqual({ state: "done" });
  expect(readMoveJob({ ...record, state: "failed" }, "p", "job")).toEqual({ state: "failed" });
  expect(() => readMoveJob({ ...record, state: "done" }, "p", "job")).toThrow();
  expect(() => readMoveJob(record, "other", "job")).toThrow();
});

it("reads the move's own answer from a finished v1 operation: moved, rolled back, manual", async () => {
  const { readMoveJob, ended } = await import("./moveFlow");
  const record = { id: "job", node: "p", action: "node.primary", state: "succeeded" };
  const moved = { ok: true, primary: "t", steps: [{ step: "seal", ok: true, summary: "" }], manual: [] };
  const back = { ok: false, primary: "p", steps: [{ step: "seal", ok: false, summary: "no" }], manual: [] };
  const hands = { ok: false, primary: "p", steps: [], manual: ["On n3: ragon-admin node primary p"] };
  const read = (move: unknown, state = "succeeded") => readMoveJob({ ...record, state, result: { summary: "x", changed: true, move } }, "p", "job");
  expect(ended(read(moved).result, "p", "t").phase).toBe("moved");
  // A rolled-back or manual move finishes as failed on the board.
  expect(read(back, "failed")).toMatchObject({ state: "failed", result: { summary: "x" } });
  expect(ended(read(back, "failed").result, "p", "t").phase).toBe("rolled-back");
  expect(ended(read(hands, "failed").result, "p", "t").phase).toBe("manual");
  expect(readMoveJob({ ...record, state: "failed", result: null }, "p", "job")).toEqual({ state: "failed" });
  expect(readMoveJob({ ...record, result: { summary: "x", changed: true } }, "p", "job")).toEqual({ state: "done" });
});

describe("move page shows node names, never the ids", () => {
  const name = (id: string) => nodes.find(n => n.id === id)?.name ?? id;
  const running = { phase: "running" as const, target: "n-new", job: "job1" };

  it("names the nodes in the picker and while it runs", () => {
    const picker = render(h(MoveBody, { state: choose(nodes, "n-old"), primary: "old", name, onPick: noop, onStart: noop, onBack: noop, onProof: noop }));
    expect(picker).toContain(">new</option>");
    expect(picker).not.toContain(">n-new</option>");
    const wait = render(h(MoveBody, { state: running, primary: "old", name, onPick: noop, onStart: noop, onBack: noop, onProof: noop }));
    expect(wait).toContain("Moving the primary to new…");
  });

  it("names the nodes in the end lines", async () => {
    const moved: MoveResult = { ok: true, summary: "", primary: "n-new", steps: [], manual: [] };
    const back: MoveResult = { ok: false, summary: "", primary: "n-old", steps, manual: [] };
    expect(ended(moved, "n-old", "n-new", name)).toMatchObject({ line: "new is the primary now. Open Admin mode on new to continue." });
    expect(ended(back, "n-old", "n-new", name)).toMatchObject({ line: "The move failed and was rolled back. old is still the primary." });
    const lost = await follow(mockMove({ down: true }), "n-old", { ...running, since: 0, misses: 3 }, RECONNECT_MS, name);
    expect(lost).toMatchObject({ phase: "lost", line: expect.stringContaining("old has not answered") });
    expect((lost as { line: string }).line).not.toContain("n-");
  });

  it("offers Back after a refused request, so a wrong password does not end the page", () => {
    const html = render(h(MoveBody, { state: { phase: "failed", line: "The primary did not accept the request." }, primary: "old", onPick: noop, onStart: noop, onBack: noop, onProof: noop }));
    expect(html).toContain("The primary did not accept the request.");
    expect(html).toContain(">Back</button>");
  });
});
