import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { needsStepUp, type NodeInfo, type Request, type Result, type StepUpRequired } from "../transport";
import { TargetLine } from "./AskReview";
import { hitTargets, knownControl } from "./ReferenceSearch";
import type {
  AskActionPort, AskAnswerPort, AskContext, AskPair, AskPorts, AskProposal,
  AskReferenceEntry, AskReply, AskRow, AskRowKind, AskTarget, AskTicket, ModelState,
} from "./port";
import { AskSession } from "./session";
import { askText } from "./text";

const NODE_A = "node-1";
const NODE_B = "node-2";
const ROW_KINDS: readonly AskRowKind[] = ["account", "invitation", "group", "removedAccount", "tag", "userKey", "adminKey", "node"];

describe("AskAnswerPort and reply contracts", () => {
  it("passes typed context, row selections, history pairs, and abort signals while settling reply states", async () => {
    const seen: { question: string; context: AskContext; aborted: boolean }[] = [];
    const proposal: AskProposal = {
      action: "node.stop", node: NODE_A, inputs: { drain: true }, review: { id: "rev-1", expiresAt: "2026-12-18T12:00:00Z" },
    };
    const evidence: AskTarget = { area: "jobs", node: NODE_A, control: "node.jobs", observedAt: "2026-12-18T11:00:00Z" };
    const queue: AskReply[] = [
      { kind: "proposal", text: "Prepared stop.", proposal },
      { kind: "answer", text: "Dropped review.", evidence: [evidence], dismiss: true },
      { kind: "throttled", retryAfterMs: 4200 },
      { kind: "destination", text: "Open jobs.", target: { area: "jobs", node: NODE_B } },
      { kind: "question", text: "Which node?", nodes: [NODE_A, NODE_B] },
      { kind: "refusal", text: "Unavailable.", target: { area: "accounts" } },
    ];
    let state: ModelState = "ready";
    const entries: AskReferenceEntry[] = [
      { id: "jobs", page: "jobs", label: "Jobs" },
      { id: "node.logs", page: "jobs", pages: ["jobs", "server"], label: "Read logs", text: "Inspect output" },
      { id: "internal.sync", label: "Background sync" },
    ];
    const answer: AskAnswerPort = {
      status: async () => state,
      reference: async () => entries,
      async ask(question, context, signal) {
        seen.push({ question, context, aborted: signal.aborted });
        return queue.shift() ?? { kind: "down" };
      },
    };
    const ports: AskPorts = { answer };
    for (const next of ["ready", "busy", "down"] as const) {
      state = next;
      expect(await ports.answer.status?.()).toBe(next);
    }
    const ref = await ports.answer.reference!();
    expect(knownControl(ref)("server", "node.logs")).toBe("Read logs");
    expect(knownControl(ref)("jobs", "internal.sync")).toBeUndefined();
    expect(hitTargets(ref, "logs")).toEqual([{ area: "jobs", control: "node.logs" }]);

    const session = new AskSession(ports.answer, () => 1_000);
    const row: AskRow = { kind: ROW_KINDS[2], id: "grp-1", node: NODE_A };
    expect(session.send("Stop the node", { area: "server", node: NODE_A, nodeName: "Alpha", field: "node.stop", row, locale: "en" })).toBe("sent");
    await session.idle();
    expect(seen[0].aborted).toBe(false);
    expect(seen[0].context.row).toEqual({ kind: "group", id: "grp-1", node: NODE_A });
    expect(session.snapshot().turns[0].proposal).toBe("open");

    expect(session.send("Cancel that", { area: "server", node: NODE_A, nodeName: "Alpha", locale: "en" })).toBe("sent");
    await session.idle();
    const expectedHistory: readonly AskPair[] = [{ words: "Stop the node", reply: "Prepared stop." }];
    expect(seen[1].context.history).toEqual(expectedHistory);
    expect(session.snapshot().turns[0].proposal).toBe("discarded");

    expect(session.send("Check status", { area: "server", node: NODE_A, nodeName: "Alpha", locale: "en" })).toBe("sent");
    await session.idle();
    expect(session.snapshot().notice).toEqual({ kind: "throttled", seconds: 5 });

    const extra: AskReply[] = [{ kind: "answer", text: "", withheld: true }, { kind: "busy", retryAfterMs: 1500 }, { kind: "down" }, { kind: "tooLong", limit: 2048 }];
    expect(extra.map(item => item.kind)).toEqual(["answer", "busy", "down", "tooLong"]);
    expect(ROW_KINDS).toHaveLength(8);
  });
});

describe("AskTicket rendered target states and AskActionPort callbacks", () => {
  it("renders node, primary, and frozen fleet targets from AskTicket", () => {
    const { t } = askText("en");
    const node: NodeInfo = { id: NODE_A, name: "Alpha", state: "online" };
    expect(render(h(TargetLine, { node, t }))).toContain('data-scope="node"');

    const primaryTicket: AskTicket = { ticket: "tkt-1", target: { id: NODE_B, name: "Beta", scope: "primary" }, risk: "risky" };
    const primaryHtml = render(h(TargetLine, { ticket: primaryTicket, node, selected: NODE_A, t }));
    expect(primaryHtml).toContain('data-scope="primary"');
    expect(primaryHtml).toContain("<bdi>Beta</bdi>");

    const fleetTicket: AskTicket = {
      ticket: "tkt-2", risk: "danger",
      target: { id: "fleet", name: "Fleet", scope: "fleet", members: [{ id: NODE_A, name: "Alpha" }, { id: NODE_B, name: "Beta" }] },
    };
    const fleetHtml = render(h(TargetLine, { ticket: fleetTicket, node, t }));
    expect(fleetHtml).toContain('data-scope="fleet"');
    expect(fleetHtml).toContain("<li><bdi>Alpha</bdi></li><li><bdi>Beta</bdi></li>");
  });

  it("drives review, step-up execution, confirmation, and ticket cancellation on AskActionPort", async () => {
    const cancelled: string[] = [];
    const actions: AskActionPort = {
      async review(proposal, words) {
        if (!words.trim()) return { refused: "empty_words" };
        return {
          ticket: "tkt-3", target: { id: proposal.node, name: "Alpha", scope: "node" }, risk: "danger", stepUp: true,
          confirm: { kind: "node", phrase: "Alpha" }, pageInputs: ["passphrase"], undo: { action: "node.start", node: proposal.node, inputs: {} },
        };
      },
      async execute(request: Request, ticket: AskTicket, typed: string | undefined, proof?: string): Promise<Result | StepUpRequired> {
        if (typed !== ticket.confirm?.phrase) return { summary: "Mismatch", refused: "confirm_mismatch" };
        return ticket.stepUp && !proof ? { stepUp: "required", risk: "danger" } : { ok: true, summary: `Executed ${request.action} on ${ticket.target.id}` };
      },
      async cancel(ticket) { cancelled.push(ticket.ticket); },
    };
    const ports: AskPorts = { answer: { ask: async () => ({ kind: "down" }) }, actions };
    const proposal: AskProposal = { action: "node.stop", node: NODE_A, inputs: {} };
    expect(await ports.actions!.review(proposal, "   ")).toEqual({ refused: "empty_words" });
    const reviewed = await ports.actions!.review(proposal, "Stop Alpha");
    if ("refused" in reviewed) throw new Error("expected ticket");
    expect(reviewed.undo?.action).toBe("node.start");
    expect(needsStepUp(await ports.actions!.execute({ node: NODE_A, action: "node.stop", inputs: {} }, reviewed, "Alpha"))).toBe(true);
    expect(await ports.actions!.execute({ node: NODE_A, action: "node.stop", inputs: {} }, reviewed, "Alpha", "proof-ok"))
      .toEqual({ ok: true, summary: "Executed node.stop on node-1" });
    await ports.actions!.cancel!(reviewed);
    expect(cancelled).toEqual(["tkt-3"]);
  });
});
