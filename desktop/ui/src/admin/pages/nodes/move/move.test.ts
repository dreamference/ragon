import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { NodeInfo } from "../../../transport";
import { MoveBody } from "./MovePage";
import { choose, confirm, ended, follow, mockMove, start, type MoveResult } from "./moveFlow";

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
});
