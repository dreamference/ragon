// The trusted page's half of the Ask box's actions (ADMIN_UI §18.2): the review drawn from the primary's
// answer (including frozen fleet members), the exact typed phrase, page-only secrets and policy-validated
// file uploads, step-up, receipt-reconciled cancellation, nothing one-time handed back to the box, and the
// `AskActionPort` adapter (`createAskActionPort`) for the Ask box panel.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { vetAdminMessage } from "../../../../shared/policy";
import { connectAdmin, webAdminMessage } from "../production";
import type {
  Action,
  AdminTransport,
  AskCancelResult,
  AskReview,
  AskReviewRequest,
  Job,
  Request,
  Result,
  StepUpRequired,
} from "../transport";

// The acting paths stay covered: these tests run with the app's Ask action switch on (askSwitch.test.ts has it off).
vi.mock("../askSwitch", () => ({ ASK_ACTIONS_IN_APP: true, ASK_IN_APP: true }));
import { AskConfirm } from "./AskConfirm";
import {
  askReady,
  askRequest,
  cancelAsked,
  confirmAsked,
  createAskActionPort,
  createAskConfirmFlow,
  reconcileAskedReceipt,
  validUploadFile,
  type AskConfirmPhase,
  type AskOutcome,
} from "./askActions";

const NODE = "11111111-1111-4111-8111-111111111111";
const NODE2 = "22222222-2222-4222-8222-222222222222";
const TICKET = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

function deferred<T>() {
  let resolve!: (value: T | PromiseLike<T>) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

const review = (patch: Partial<AskReview> = {}): AskReview => ({
  ticket: TICKET, action: "node.user.remove", node: NODE,
  target: { id: NODE, name: "studio", scope: "primary" },
  inputs: { name: "ana" }, pageInputs: [], risk: "danger", cuts: false, long: false,
  stepUp: true, stepUpKind: "password", confirm: { kind: "object", phrase: "ana" },
  undo: { action: "node.user.restore", inputs: { name: "ana" } }, expiresIn: 300, ...patch,
});
const proposal: AskReviewRequest = { node: NODE, action: "node.user.remove", inputs: { name: "ana" }, words: "Remove the user ana." };

/** A primary that records each run and answers from a script. */
function primary(answers: (Result | StepUpRequired)[]) {
  const sent: { request: Request; token?: string }[] = [];
  const transport = {
    nodes: [{ id: NODE, name: "studio", state: "online" }], primary: NODE,
    catalogue: () => [], picks: () => [], jobs: () => [], cancel: () => {}, read: async () => ({}),
    async stepUp(_request: Request, proof: string) { return `token-for-${proof.length}`; },
    async run(request: Request, token?: string) { sent.push({ request, token }); return answers.shift()!; },
  } as unknown as AdminTransport;
  return { sent, transport };
}

describe("the Ask box's confirmation on the trusted page", () => {
  it("is ready only with the exact phrase, valid required page inputs and the asked proof", () => {
    expect(askReady(review(), "", {}, "pw")).toBe(false);
    expect(askReady(review(), "Ana", {}, "pw")).toBe(false);
    expect(askReady(review(), "studio", {}, "pw")).toBe(false);
    expect(askReady(review(), " ana ", {}, "pw")).toBe(true);
    expect(askReady(review(), "ana", {}, "")).toBe(false);
    expect(askReady(review({ confirm: null, risk: "read", stepUp: false }), "", {})).toBe(true);
    const page = review({ pageInputs: [{ field: "passphrase", required: true }], confirm: { kind: "node", phrase: "studio" } });
    expect(askReady(page, "studio", {}, "pw")).toBe(false);
    expect(askReady(page, "studio", { passphrase: "x" }, "pw")).toBe(true);
    const uploadSpec = { file: { label: "Archive", kind: "upload:json:16" } };
    const uploadReview = review({ action: "node.user.import", inputs: {}, pageInputs: [{ field: "file", required: true }], confirm: { kind: "node", phrase: "studio" } });
    const goodFile = new File(["{}"], "users.json", { type: "application/json" });
    const hugeFile = new File(["0123456789abcdef0"], "users.json", { type: "application/json" });
    const badNameFile = new File(["{}"], "../users.json", { type: "application/json" });
    expect(validUploadFile("upload:json:16", goodFile)).toBe(true);
    expect(validUploadFile("upload:json:16", hugeFile)).toBe(false);
    expect(validUploadFile("upload:json:16", badNameFile)).toBe(false);
    expect(askReady(uploadReview, "studio", { file: goodFile }, "pw", uploadSpec)).toBe(true);
    expect(askReady(uploadReview, "studio", { file: hugeFile }, "pw", uploadSpec)).toBe(false);
    expect(askReady(uploadReview, "studio", { file: badNameFile }, "pw", uploadSpec)).toBe(false);
  });

  it("sends exactly the server-reviewed inputs, adding only page-only fields, with the ticket and the typed phrase", () => {
    const page = review({
      action: "backup.destination",
      inputs: { destination: "nas" },
      pageInputs: [{ field: "passphrase", required: true }],
      confirm: { kind: "node", phrase: "studio" },
    });
    const asked = { ...proposal, action: "backup.destination", inputs: { destination: "tampered-in-proposal" } };
    expect(askRequest(asked, page, " studio ", { passphrase: "page-only", destination: "elsewhere" })).toEqual({
      node: NODE, action: "backup.destination", inputs: { destination: "nas", passphrase: "page-only" }, ask: { ticket: TICKET, confirm: "studio", confirmTarget: "nas" },
    });
    expect(askRequest(proposal, review({ confirm: null }), "ignored", {}).ask).toEqual({ ticket: TICKET, confirmTarget: "ana" });
    // The values that clear a group's fields reach the request as reviewed (bug #6377).
    const clears = { group: "crew", members: [], tokensPerDay: null };
    expect(askRequest(proposal, review({ action: "node.group.set", risk: "change", confirm: null, inputs: clears }), "", {}).inputs).toEqual(clears);
  });

  it("asks for step-up in place, keeps one-time results on the page and offers the undo as a new proposal", async () => {
    const { sent, transport } = primary([
      { stepUp: "required", risk: "danger" },
      { summary: "removed", once: { code: "fixture-once-value" } },
    ]);
    expect(await confirmAsked(transport, proposal, review(), "ana", {}, undefined, "Undo: Remove")).toEqual({ stepUp: true });
    const done = await confirmAsked(transport, proposal, review(), "ana", {}, "pw", "Undo: Remove");
    expect(sent.map(each => [each.request.ask?.ticket, each.request.ask?.confirm, each.token])).toEqual([
      [TICKET, "ana", undefined],
      [TICKET, "ana", "token-for-2"],
    ]);
    expect((sent[0].request.ask as { idempotencyKey?: string } | undefined)?.idempotencyKey).toMatch(/^[0-9a-f-]{36}$/);
    expect((sent[1].request.ask as { idempotencyKey?: string } | undefined)?.idempotencyKey)
      .toBe((sent[0].request.ask as { idempotencyKey?: string } | undefined)?.idempotencyKey);
    expect(done).toEqual({
      outcome: { ok: true, summary: "removed", undo: { node: NODE, action: "node.user.restore", inputs: { name: "ana" }, words: "Undo: Remove", undo: TICKET } },
      once: { code: "fixture-once-value" },
    });
    expect(JSON.stringify("outcome" in done && done.outcome)).not.toContain("fixture-once-value");
  });

  it("passes the primary's refusal back without an undo", async () => {
    const { transport } = primary([{ ok: false, refused: "ask_stale", summary: "That review is no longer valid." }]);
    expect(await confirmAsked(transport, proposal, review(), "ana", {}, "pw", "Undo")).toEqual({ outcome: { ok: false, refused: "ask_stale", summary: "That review is no longer valid." } });
  });

  it("draws the target, the phrase to type, the page-only field and a disabled confirm button", () => {
    const action = { id: "backup.destination", area: "backups", label: "Set backup destination", risk: "danger", inputs: { destination: { label: "Destination", kind: "pick:backup.destinations" }, passphrase: { label: "Passphrase", kind: "secret" } }, effect: (node: string) => `Back up ${node} to the share.` } as unknown as Action;
    const page = review({ action: action.id, inputs: { destination: "nas" }, pageInputs: [{ field: "passphrase", required: true }], confirm: { kind: "node", phrase: "studio" } });
    const { transport } = primary([]);
    const markup = render(h(AskConfirm, { proposal: { ...proposal, action: action.id, inputs: { destination: "nas" } }, review: page, action, accounts: true, transport, openJob: () => {}, done: () => {} }));
    expect(markup).toContain("Back up studio to the share.");
    expect(markup).toContain("On the primary, studio.");
    expect(markup).toContain("Type the node name studio to confirm.");
    expect(markup).toContain("Passphrase (entered here only, never in the box)");
    expect(markup.match(/type="password"/g)).toHaveLength(2);
    expect(markup).toMatch(/<button disabled="">/);
  });

  it("X1 (5): exercises both delayed response orders, prevents dismissal while submitting, keeps cancel pending until acknowledged, and reconciles completed receipts", async () => {
    // Order 1: Confirm is in flight -> Cancel / Escape dismissal is blocked -> Confirm completes once, never reported cancelled.
    const runGate = deferred<Result>();
    let cancelCalls = 0;
    const order1Outcomes: AskOutcome[] = [];
    const phases1: AskConfirmPhase[] = [];
    const transport1 = {
      nodes: [{ id: NODE, name: "studio", state: "online" }], primary: NODE,
      catalogue: () => [], picks: () => [], jobs: () => [], cancel: () => {}, read: async () => ({}),
      stepUp: async () => "step-tok",
      run: () => runGate.promise,
      askCancel: async () => { cancelCalls += 1; return { cancelled: true, state: "cancelled" as const }; },
    } as unknown as AdminTransport;
    const flow1 = createAskConfirmFlow({
      transport: transport1, proposal, review: review(), actionLabel: "Remove user",
      openJob: () => {}, done: outcome => order1Outcomes.push(outcome), onPhase: phase => phases1.push(phase),
    });
    const confirming = flow1.confirm("ana", {}, "pw");
    expect(flow1.phase).toBe("submitting");
    expect(await flow1.cancel()).toBe(false);
    expect(cancelCalls).toBe(0);
    expect(order1Outcomes).toEqual([]);
    runGate.resolve({ summary: "User ana removed." });
    await confirming;
    expect(flow1.phase).toBe("done");
    expect(cancelCalls).toBe(0);
    expect(order1Outcomes).toEqual([{
      ok: true, summary: "User ana removed.",
      undo: { node: NODE, action: "node.user.restore", inputs: { name: "ana" }, words: "Undo: Remove user", undo: TICKET },
    }]);

    // Order 2a: Cancel is delayed and server already spent the ticket -> pending until acknowledged, reconciles bound job receipt, NEVER says cancelled.
    const cancelGateUsed = deferred<AskCancelResult>();
    const activeJobs: Job[] = [{ id: "0123456789abcdef", node: NODE, label: "node.user.remove", state: "running", log: [] }];
    const openedJobs: string[] = [];
    const order2aOutcomes: AskOutcome[] = [];
    const transport2a = {
      nodes: [{ id: NODE, name: "studio", state: "online" }], primary: NODE,
      catalogue: () => [], picks: () => [], jobs: () => activeJobs, cancel: () => {}, read: async () => ({}),
      jobStatus: async (id: string) => ({ id, node: NODE, state: "done" }),
      stepUp: async () => "step-tok", run: async () => ({ summary: "ok" }),
      askCancel: () => cancelGateUsed.promise,
    } as unknown as AdminTransport;
    const flow2a = createAskConfirmFlow({
      transport: transport2a, proposal, review: review(), actionLabel: "Remove user",
      openJob: id => openedJobs.push(id), done: outcome => order2aOutcomes.push(outcome),
    });
    const cancellingUsed = flow2a.cancel();
    expect(flow2a.phase).toBe("cancelling");
    expect(order2aOutcomes).toEqual([]);
    cancelGateUsed.resolve({
      cancelled: false,
      state: "used",
      receipt: { idempotencyKey: "00000000-0000-4000-8000-00000000002a", state: "job", job: "0123456789abcdef" },
    } as AskCancelResult);
    expect(await cancellingUsed).toBe(true);
    expect(openedJobs).toEqual(["0123456789abcdef"]);
    expect(order2aOutcomes).toHaveLength(1);
    expect(order2aOutcomes[0].ok).toBe(true);
    expect(order2aOutcomes[0].job).toBe("0123456789abcdef");
    expect(order2aOutcomes[0].summary).not.toContain("Cancelled");

    // Order 2b: Cancel is delayed -> stays pending if unacknowledged on transport error -> completes as cancelled only once acknowledged.
    let attempt = 0;
    const cancelGateOk = deferred<AskCancelResult>();
    const notes: string[] = [];
    const order2bOutcomes: AskOutcome[] = [];
    const transport2b = {
      nodes: [{ id: NODE, name: "studio", state: "online" }], primary: NODE,
      catalogue: () => [], picks: () => [], jobs: () => [], cancel: () => {}, read: async () => ({}),
      stepUp: async () => "step-tok", run: async () => ({ summary: "ok" }),
      askCancel: () => {
        attempt += 1;
        if (attempt === 1) return Promise.reject(new Error("network lost"));
        return cancelGateOk.promise;
      },
    } as unknown as AdminTransport;
    const flow2b = createAskConfirmFlow({
      transport: transport2b, proposal, review: review(), actionLabel: "Remove user",
      openJob: () => {}, done: outcome => order2bOutcomes.push(outcome), onNote: note => notes.push(note),
    });
    expect(await flow2b.cancel()).toBe(false);
    expect(flow2b.phase).toBe("idle");
    expect(order2bOutcomes).toEqual([]);
    expect(notes).toHaveLength(1);
    const retryCancel = flow2b.cancel();
    expect(flow2b.phase).toBe("cancelling");
    expect(order2bOutcomes).toEqual([]);
    cancelGateOk.resolve({ cancelled: true, state: "cancelled" });
    expect(await retryCancel).toBe(true);
    expect(order2bOutcomes).toEqual([{ ok: false, cancelled: true, summary: "Cancelled. Nothing changed." }]);
  });

  it("X1 (6): renders fleet scope with frozen reviewed members and reviewed inputs rather than proposal inputs", () => {
    const action = {
      id: "fleet.run", area: "nodes", label: "Run across fleet", risk: "change",
      inputs: { action: { label: "Action", kind: "action:fleet" }, inputs: { label: "Inputs", kind: "inputs" }, tag: { label: "Tag", kind: "name?" } },
      effect: (targetLabel: string, inputs: Record<string, unknown>) => `Pause night shift for ${String((inputs.inputs as Record<string, unknown>)?.for ?? "?")} on ${targetLabel}.`,
    } as unknown as Action;
    const fleetReview = review({
      action: "fleet.run",
      target: {
        id: NODE, name: "studio", scope: "fleet",
        members: [{ id: NODE, name: "studio", revision: "rev-1" }, { id: NODE2, name: "attic", revision: "rev-2" }],
      },
      inputs: { action: "night.pause", inputs: { for: "2h" }, tag: "gpu" },
      risk: "change", stepUp: false, confirm: { kind: "node", phrase: "studio" }, undo: null,
    });
    const staleProposal: AskReviewRequest = {
      node: NODE, action: "fleet.run",
      inputs: { action: "night.pause", inputs: { for: "1h" } as unknown as string, tag: "gpu" },
      words: "Pause night shift on gpu.",
    };
    const { transport } = primary([]);
    const markup = render(h(AskConfirm, { proposal: staleProposal, review: fleetReview, action, accounts: true, transport, openJob: () => {}, done: () => {} }));
    expect(markup).toContain("Across the fleet (2 nodes): studio, attic.");
    expect(markup).not.toContain("On studio.");
    expect(markup).toContain(`studio (${NODE})`);
    expect(markup).toContain(`attic (${NODE2})`);
    expect(markup).toContain("Pause night shift for 2h on studio, attic.");
    expect(markup).not.toContain("1h");
    expect((askRequest(staleProposal, fleetReview, "studio", {}).inputs.inputs as unknown as Record<string, unknown>).for).toBe("2h");
  });
});

describe("the production transport and AskActionPort adapter", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
  });

  async function connect(answer: (message: Record<string, unknown>) => { status: number; body: unknown }) {
    const seen: Record<string, unknown>[] = [];
    const transport = await connectAdmin(async message => {
      const fields = message as Record<string, unknown>;
      if (fields.type === "admin/nodes") return { status: 200, body: { primary: NODE, askMode: "acting", nodes: [{ id: NODE, name: "studio" }, { id: NODE2, name: "attic" }] } };
      if (fields.type === "admin/catalogue") return {
        status: 200,
        body: {
          actions: {
            "node.user.remove": { risk: "danger" },
            "node.user.restore": { risk: "risky" },
            "chat.stop": { risk: "risky" },
            "dashboard.summary": { risk: "read" },
            "fleet.run": { risk: "read", inputs: { action: "action:fleet", inputs: "inputs", tag: "name?", nodes: "list:pick:node.list?" } },
            "node.user.import": { risk: "danger", inputs: { file: "upload:json:1048576" } },
          },
        },
      };
      seen.push(fields);
      return answer(fields);
    }, true);
    return { seen, transport };
  }

  it("asks the primary for a review (including frozen fleet members) and rejects fleet reviews lacking members", async () => {
    const fleetBody = review({
      action: "fleet.run",
      target: {
        id: NODE, name: "studio", scope: "fleet",
        members: [{ id: NODE, name: "studio", revision: "r1" }, { id: NODE2, name: "attic", revision: "r2" }],
      },
      risk: "change",
    });
    let sendValid = true;
    const { seen, transport } = await connect(() => ({
      status: 200,
      body: sendValid ? { ...fleetBody, extra: "ignored" } : { ...fleetBody, target: { id: NODE, name: "studio", scope: "fleet", members: [] } },
    }));
    expect(await transport.askReview!({ ...proposal, action: "fleet.run" })).toEqual(fleetBody);
    expect(seen).toEqual([{ type: "admin/v1/askReview", node: NODE, action: "fleet.run", inputs: { name: "ana" }, words: "Remove the user ana." }]);
    sendValid = false;
    await expect(transport.askReview!({ ...proposal, action: "fleet.run" })).rejects.toThrow();
    await expect(transport.askReview!({ ...proposal, action: "root.shell" })).rejects.toThrow();
  });

  it("reads a refusal, sends the ticket and phrase on the run, and throws on a review refusal so callers never show undo", async () => {
    const { seen, transport } = await connect(message => message.type === "admin/v1/askReview"
      ? { status: 422, body: { error: "not kept", refused: "credential", clearDraft: true } }
      : { status: 409, body: { error: "stale", refused: "ask_stale" } });
    expect(await transport.askReview!(proposal)).toEqual({ refused: "credential", error: "not kept", clearDraft: true });
    await expect(transport.run({ node: NODE, action: "chat.stop", inputs: {}, ask: { ticket: TICKET, confirm: "studio" } }))
      .rejects.toMatchObject({ message: "stale", refused: "ask_stale" });
    expect(await confirmAsked(transport, { node: NODE, action: "chat.stop", inputs: {}, words: "Stop chat." }, review({ action: "chat.stop", inputs: {}, stepUp: false, confirm: { kind: "node", phrase: "studio" } }), "studio", {}, undefined, "Undo"))
      .toEqual({ outcome: { ok: false, refused: "ask_stale", summary: "stale" } });
    expect(seen[1]).toMatchObject({ type: "admin/run", node: NODE, action: "chat.stop", ask: TICKET, confirm: "studio" });
    expect(seen[1]).not.toHaveProperty("stepUp");
  });

  it("X1 (5): returns the server's cancel acknowledgement and rejects cancelling an already-used review on AskActionPort", async () => {
    let used = true;
    const { transport } = await connect(message => message.type === "admin/v1/askCancel"
      ? { status: 200, body: used ? { ok: true, cancelled: false, state: "used" } : { ok: true, cancelled: true, state: "cancelled" } }
      : { status: 200, body: review() });
    expect(await transport.askCancel!(TICKET)).toEqual({ cancelled: false, state: "used" });
    const port = createAskActionPort(transport);
    await expect(port.cancel({ ticket: TICKET })).rejects.toMatchObject({ state: "used" });
    used = false;
    expect(await transport.askCancel!(TICKET)).toEqual({ cancelled: true, state: "cancelled" });
    await expect(port.cancel({ ticket: TICKET })).resolves.toBeUndefined();
  });

  it("ends a ticketless card's conversation review by its id; a review already gone counts as ended", async () => {
    let state = "cancelled";
    const { seen, transport } = await connect(message => message.type === "admin/v1/askCancel"
      ? { status: 200, body: { ok: true, cancelled: state === "cancelled", state } }
      : { status: 200, body: review() });
    const port = createAskActionPort(transport);
    await expect(port.discard("rv-0123456789abcdef")).resolves.toBeUndefined();
    const sent = seen.filter(message => message.type === "admin/v1/askCancel");
    expect(sent.at(-1)).toEqual({ type: "admin/v1/askCancel", review: "rv-0123456789abcdef" });
    await expect(port.discard("rv-0123456789abcdef", true)).resolves.toBeUndefined();
    expect(seen.at(-1)).toEqual({ type: "admin/v1/askCancel", review: "rv-0123456789abcdef", intent: true });
    await expect(port.cancel({ ticket: TICKET }, "rv-0123456789abcdef")).resolves.toBeUndefined();
    expect(seen.at(-1)).toEqual({ type: "admin/v1/askCancel", review: "rv-0123456789abcdef", ticket: TICKET, intent: true });
    state = "unknown";
    await expect(port.discard("rv-0123456789abcdef")).resolves.toBeUndefined();
    state = "used";
    await expect(port.discard("rv-0123456789abcdef")).rejects.toMatchObject({ state: "used" });
  });

  it("X1 (7): maps a browser File upload to its declared catalogue upload kind, passes vetAdminMessage, and rejects bad uploads before send", async () => {
    const { seen, transport } = await connect(() => ({ status: 200, body: { ok: true, result: { ok: true, summary: "Imported." } } }));
    const file = new File(['{"users":[]}'], "users.json", { type: "application/json" });
    await transport.run({ node: NODE, action: "node.user.import", inputs: { file }, ask: { ticket: TICKET, confirm: "studio" } }, "step-token");
    expect(seen).toHaveLength(1);
    expect((seen[0].inputs as Record<string, unknown>).file).toEqual({
      name: "users.json",
      type: "json",
      size: 12,
      data: btoa('{"users":[]}'),
    });
    expect(() => vetAdminMessage(seen[0])).not.toThrow();
    const badPath = new File(['{"users":[]}'], "../users.json", { type: "application/json" });
    await expect(transport.run({ node: NODE, action: "node.user.import", inputs: { file: badPath } }, "step-token")).rejects.toThrow();
    const undeclared = new File(["{}"], "users.json", { type: "application/json" });
    await expect(transport.run({ node: NODE, action: "chat.stop", inputs: { file: undeclared } })).rejects.toThrow();
    expect(seen).toHaveLength(1);
  });

  it("adapts AdminTransport to AskActionPort for review, step-up execute, cancel and read rejection", async () => {
    let runCalls = 0;
    const { seen, transport } = await connect(message => {
      if (message.type === "admin/v1/askReview") {
        if (message.action === "dashboard.summary") return { status: 200, body: review({ action: "dashboard.summary", risk: "read", confirm: null, stepUp: false, undo: null }) };
        return { status: 200, body: review({ pageInputs: [{ field: "passphrase", required: true }] }) };
      }
      if (message.type === "admin/v1/askCancel") return { status: 200, body: { ok: true, cancelled: true, state: "cancelled" } };
      if (message.type === "admin/stepUp") return { status: 200, body: { token: "bound-step-token" } };
      runCalls += 1;
      return runCalls === 1
        ? { status: 428, body: { stepUp: "required", risk: "danger" } }
        : { status: 200, body: { ok: true, result: { ok: true, summary: "User removed." } } };
    });
    const port = createAskActionPort(transport);
    expect(await port.review({ node: NODE, action: "dashboard.summary", inputs: {} }, "Status?")).toMatchObject({ refused: "read" });
    const ticket = await port.review({ node: NODE, action: "node.user.remove", inputs: { name: "ana" } }, "Remove the user ana.");
    expect(ticket).toEqual({
      ticket: TICKET,
      target: { id: NODE, name: "studio", scope: "primary" },
      risk: "danger",
      stepUp: true,
      confirm: { kind: "object", phrase: "ana" },
      pageInputs: ["passphrase"],
      undo: { action: "node.user.restore", node: NODE, inputs: { name: "ana" }, undoOf: TICKET },
    });
    if ("refused" in ticket) throw new Error("expected ticket");
    expect(await port.execute({ node: NODE, action: "node.user.remove", inputs: { name: "ana" } }, ticket, " ana ")).toEqual({ stepUp: "required", risk: "danger" });
    expect(await port.execute({ node: NODE, action: "node.user.remove", inputs: { name: "ana" } }, ticket, " ana ", "my-pw")).toEqual({ summary: "User removed." });
    await port.cancel(ticket);
    expect(seen.map(item => item.type)).toEqual(["admin/v1/askReview", "admin/v1/askReview", "admin/run", "admin/stepUp", "admin/run", "admin/v1/askCancel"]);
    expect(seen[4]).toMatchObject({ type: "admin/run", ask: TICKET, confirm: "ana", stepUp: "bound-step-token" });
    // The undo names the spent ticket it reverses; a conversation's card names its review (x2-secrev-1473 round 3).
    await port.review(ticket.undo!, "Undo that.");
    await port.review({ node: NODE, action: "node.user.remove", inputs: { name: "ana" }, review: { id: "rv-1", expiresAt: "2026-12-20T08:00:00Z" } }, "Remove the user ana.");
    expect(seen[6]).toMatchObject({ type: "admin/v1/askReview", action: "node.user.restore", inputs: { name: "ana" }, undo: TICKET });
    expect(seen[6]).not.toHaveProperty("review");
    expect(seen[7]).toMatchObject({ type: "admin/v1/askReview", action: "node.user.remove", review: "rv-1" });
    expect(seen[7]).not.toHaveProperty("undo");
  });

  // Tracker #3761: what runs is what the node reviewed for this card, never a request the port holds no review for.
  it("refuses to run a ticket it did not review, or cancelled since, and sends nothing", async () => {
    const { seen, transport } = await connect(message => {
      if (message.type === "admin/v1/askReview") return { status: 200, body: review({ action: "chat.stop", inputs: {}, risk: "change", stepUp: false, confirm: { kind: "node", phrase: "studio" }, undo: null }) };
      if (message.type === "admin/v1/askCancel") return { status: 200, body: { ok: true, cancelled: true, state: "cancelled" } };
      if (message.type === "admin/stepUp") return { status: 200, body: { token: "bound-step-token" } };
      return { status: 200, body: { ok: true, result: { ok: true, summary: "Stopped." } } };
    });
    const request = { node: NODE, action: "chat.stop", inputs: {} };
    const unreviewed = { message: "That review is no longer active on the node. Nothing ran.", refused: "ask_unknown" };
    const port = createAskActionPort(transport);
    for (const proof of [undefined, "my-pw"]) {
      await expect(port.execute(request, { ticket: TICKET }, "studio", proof)).rejects.toMatchObject(unreviewed);
    }
    expect(seen).toEqual([]);
    const ticket = await port.review(request, "Stop chat.");
    if ("refused" in ticket) throw new Error("expected ticket");
    // Reviewed on this port only: another one, as after a new connection, holds nothing for the ticket.
    await expect(createAskActionPort(transport).execute(request, ticket, "studio")).rejects.toMatchObject(unreviewed);
    expect(await port.execute(request, ticket, "studio")).toEqual({ summary: "Stopped." });
    await port.cancel(ticket);
    await expect(port.execute(request, ticket, "studio")).rejects.toMatchObject(unreviewed);
    expect(seen.map(message => message.type)).toEqual(["admin/v1/askReview", "admin/run", "admin/v1/askCancel"]);
  });

  it("posts askReview and askCancel to the official v1 assistant REST routes in the browser", async () => {
    const calls: { url: string; init: RequestInit }[] = [];
    vi.stubGlobal("localStorage", { getItem: () => "jwt-token" });
    vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      return { status: 200, headers: new Headers({ "content-type": "application/json" }), json: async () => ({ ok: true }) };
    });
    await webAdminMessage({ type: "admin/v1/askReview", node: NODE, action: "chat.stop", inputs: {}, words: "Stop chat." });
    await webAdminMessage({ type: "admin/v1/askCancel", ticket: TICKET });
    expect(calls.map(call => [call.url, call.init.method])).toEqual([
      ["/api/admin/v1/assistant/reviews", "POST"],
      ["/api/admin/v1/assistant/reviews:cancel", "POST"],
    ]);
  });

  it("rv3 (page receipt identity and outcome): ignores unrelated jobs/audit rows, keeps unproved used tickets pending, surfaces runner/job failure, and rejects unknown cancel on AskActionPort", async () => {
    // 1. Pre-existing unrelated local job with the same action label AND earlier audit row with the same action
    //    must NEVER be claimed as this review's completion; `state: "used"` without a bound receipt stays pending.
    const unrelatedJobs: Job[] = [{ id: "deadbeef00000001", node: NODE, label: "node.user.remove", state: "running", log: [] }];
    const earlierAudit = {
      events: [{ action: "node.user.remove", origin: "asked through the box", result: "ok", receiptId: "00000000-0000-4000-8000-999999999999" }],
    };
    const outcomesUnproved: AskOutcome[] = [];
    const notesUnproved: string[] = [];
    const openedUnproved: string[] = [];
    const transportUnproved = {
      nodes: [{ id: NODE, name: "studio", state: "online" }], primary: NODE,
      catalogue: () => [], picks: () => [], jobs: () => unrelatedJobs, cancel: () => {},
      read: async (_node: string, action: string) => (action === "audit.search" ? earlierAudit : {}),
      jobStatus: async (id: string) => ({ id, node: NODE, state: "done" }),
      stepUp: async () => "step-tok", run: async () => ({ summary: "ok" }),
      askCancel: async () => ({ cancelled: false, state: "used" as const }),
    } as unknown as AdminTransport;
    const flowUnproved = createAskConfirmFlow({
      transport: transportUnproved, proposal, review: review(), actionLabel: "Remove user",
      openJob: id => openedUnproved.push(id),
      done: outcome => outcomesUnproved.push(outcome),
      onNote: note => notesUnproved.push(note),
    });
    expect(await flowUnproved.cancel()).toBe(false);
    expect(flowUnproved.phase).toBe("idle");
    expect(outcomesUnproved).toEqual([]);
    expect(openedUnproved).toEqual([]);
    expect(notesUnproved).toHaveLength(1);

    // 2. When the server spent the ticket and the runner failed, the bound failed receipt reports `ok: false` (never `ok: true`).
    const outcomesFailed: AskOutcome[] = [];
    const transportFailed = {
      ...transportUnproved,
      askCancel: async () => ({
        cancelled: false,
        state: "used" as const,
        receipt: { idempotencyKey: "00000000-0000-4000-8000-000000000701", state: "failed", summary: "Runner failed." },
      }),
    } as unknown as AdminTransport;
    const flowFailed = createAskConfirmFlow({
      transport: transportFailed, proposal, review: review(), actionLabel: "Remove user",
      openJob: () => {}, done: outcome => outcomesFailed.push(outcome),
    });
    expect(await flowFailed.cancel()).toBe(true);
    expect(outcomesFailed).toEqual([{ ok: false, summary: "Runner failed." }]);

    // 3. When a bound job receipt exists, `jobStatus` determines its actual state (`failed` -> `ok: false`, not `ok: true`).
    const outcomesFailedJob: AskOutcome[] = [];
    const transportFailedJob = {
      ...transportUnproved,
      jobStatus: async (id: string) => ({ id, node: NODE, state: "failed", error: "Disk full." }),
      askCancel: async () => ({
        cancelled: false,
        state: "used" as const,
        receipt: { idempotencyKey: "00000000-0000-4000-8000-000000000702", state: "job", job: "cafebabe00000002" },
      }),
    } as unknown as AdminTransport;
    const flowFailedJob = createAskConfirmFlow({
      transport: transportFailedJob, proposal, review: review(), actionLabel: "Remove user",
      openJob: () => {}, done: outcome => outcomesFailedJob.push(outcome),
    });
    expect(await flowFailedJob.cancel()).toBe(true);
    expect(outcomesFailedJob).toHaveLength(1);
    expect(outcomesFailedJob[0].ok).toBe(false);
    expect(outcomesFailedJob[0].job).toBe("cafebabe00000002");

    // 4. `createAskActionPort.cancel` rejects unknown/unacknowledged tickets and missing transport support.
    const { transport: unknownCancelTransport } = await connect(message => message.type === "admin/v1/askCancel"
      ? { status: 200, body: { ok: true, cancelled: false, state: "unknown" } }
      : { status: 200, body: review() });
    const port = createAskActionPort(unknownCancelTransport);
    await expect(port.cancel({ ticket: TICKET })).rejects.toMatchObject({ state: "unknown" });
    const portWithoutCancel = createAskActionPort({ ...unknownCancelTransport, askCancel: undefined });
    await expect(portWithoutCancel.cancel({ ticket: TICKET })).rejects.toThrow();
  });

  it("rv3 (official named v1 action path): executes reviewed mutations only via generated v1 operations with Admin-Review, stable Idempotency-Key across step-up retry, and target/snapshot confirmation", async () => {
    const calls: { url: string; method: string; headers: Record<string, string>; body: unknown }[] = [];
    let removeAttempts = 0;
    vi.stubGlobal("localStorage", { getItem: () => "jwt-token" });
    vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
      const headers = Object.fromEntries(new Headers(init.headers as HeadersInit | undefined).entries());
      const parsedBody = typeof init.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : null;
      calls.push({ url, method: init.method ?? "GET", headers, body: parsedBody });
      if (url === "/api/admin/nodes") {
        return { status: 200, headers: new Headers({ "content-type": "application/json" }), json: async () => ({ primary: NODE, askMode: "acting", nodes: [{ id: NODE, name: "studio" }, { id: NODE2, name: "attic" }] }) };
      }
      if (url === "/api/admin/catalogue") {
        return {
          status: 200,
          headers: new Headers({ "content-type": "application/json" }),
          json: async () => ({
            actions: {
              "node.user.remove": { risk: "danger", inputs: { name: "pick:node.user.list" } },
              "fleet.run": { risk: "read", inherit: true, inputs: { action: "action:fleet", inputs: "inputs", tag: "name?", nodes: "list:pick:node.list?" } },
              "update.run": { risk: "risky", fleet: true, inputs: {} },
            },
          }),
        };
      }
      if (url === "/api/admin/v1/assistant/reviews") {
        const req = parsedBody as Record<string, unknown>;
        if (req.action === "fleet.run") {
          return {
            status: 200,
            headers: new Headers({ "content-type": "application/json" }),
            json: async () => review({
              ticket: "8b1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4e",
              action: "fleet.run",
              node: NODE,
              target: {
                id: NODE,
                name: "studio",
                scope: "fleet",
                snapshot: "snap-0123456789abcdef01234567",
                members: [{ id: NODE, name: "studio", revision: "r1" }, { id: NODE2, name: "attic", revision: "r2" }],
              } as AskReview["target"],
              inputs: { action: "update.run", inputs: {}, tag: "gpu" },
              risk: "risky",
              long: true,
              stepUp: false,
              confirm: { kind: "node", phrase: "studio" },
              undo: null,
            }),
          };
        }
        return {
          status: 200,
          headers: new Headers({ "content-type": "application/json" }),
          json: async () => review({ node: NODE2, target: { id: NODE, name: "studio", scope: "primary" } }),
        };
      }
      if (url === "/api/admin/v1/session/step-ups") {
        return { status: 200, headers: new Headers({ "content-type": "application/json" }), json: async () => ({ token: "v1-step-token" }) };
      }
      if (url === `/api/admin/v1/nodes/${NODE}/accounts:remove`) {
        removeAttempts += 1;
        if (removeAttempts === 1) {
          return { status: 428, headers: new Headers({ "content-type": "application/json" }), json: async () => ({ stepUp: "required", risk: "danger" }) };
        }
        return { status: 200, headers: new Headers({ "content-type": "application/json" }), json: async () => ({ ok: true, result: { ok: true, summary: "User ana removed." } }) };
      }
      if (url === `/api/admin/v1/nodes/${NODE}/fleet:run`) {
        return { status: 202, headers: new Headers({ "content-type": "application/json" }), json: async () => ({ ok: true, job: "0123456789abcdef" }) };
      }
      throw new Error(`unexpected fetch URL: ${url}`);
    });

    const transport = await connectAdmin(webAdminMessage, true);
    const port = createAskActionPort(transport);
    // Wired consumer flow: proposal opened while viewing member NODE2 routes execution to primary NODE (`ticket.target.id`).
    const ticket = await port.review({ node: NODE2, action: "node.user.remove", inputs: { name: "ana" } }, "Remove the user ana.");
    if ("refused" in ticket) throw new Error("expected ticket");
    expect(await port.execute({ node: NODE2, action: "node.user.remove", inputs: { name: "ana" } }, ticket, " ana "))
      .toEqual({ stepUp: "required", risk: "danger" });
    expect(await port.execute({ node: NODE2, action: "node.user.remove", inputs: { name: "ana" } }, ticket, " ana ", "my-pw"))
      .toEqual({ summary: "User ana removed." });

    const removeCalls = calls.filter(call => call.url === `/api/admin/v1/nodes/${NODE}/accounts:remove`);
    expect(removeCalls).toHaveLength(2);
    expect(removeCalls[0].headers["admin-review"]).toBe(TICKET);
    expect(removeCalls[0].headers["idempotency-key"]).toMatch(/^[0-9a-f-]{36}$/);
    expect(removeCalls[1].headers["idempotency-key"]).toBe(removeCalls[0].headers["idempotency-key"]);
    expect(removeCalls[1].headers["admin-step-up"]).toBe("v1-step-token");
    expect(removeCalls[1].body).toEqual({
      name: "ana",
      confirmPhrase: "ana",
      confirm: { action: "node.user.remove", nodeId: NODE, target: "ana" },
    });

    // Multi-target `fleet.run` flow sends the reviewed server snapshot ID in `confirm.target` when confirmed.
    const fleetAnswer = await transport.askReview!({
      node: NODE,
      action: "fleet.run",
      inputs: { action: "update.run", inputs: {} as unknown as string, tag: "gpu" },
      words: "Update the gpu fleet.",
    });
    if ("refused" in fleetAnswer) throw new Error("expected fleet review");
    const fleetOutcomes: AskOutcome[] = [];
    const fleetFlow = createAskConfirmFlow({
      transport,
      proposal: { node: NODE, action: "fleet.run", inputs: { tag: "gpu" }, words: "Update the gpu fleet." },
      review: fleetAnswer,
      actionLabel: "Run across fleet",
      openJob: () => {},
      done: outcome => fleetOutcomes.push(outcome),
    });
    await fleetFlow.confirm("studio", {});
    expect(fleetOutcomes).toEqual([{ ok: true, job: "0123456789abcdef", summary: "Job started." }]);
    const fleetCall = calls.find(call => call.url === `/api/admin/v1/nodes/${NODE}/fleet:run`)!;
    expect(fleetCall.headers["admin-review"]).toBe("8b1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4e");
    expect(fleetCall.headers["idempotency-key"]).toMatch(/^[0-9a-f-]{36}$/);
    expect(fleetCall.body).toEqual({
      action: "update.run",
      inputs: {},
      tag: "gpu",
      confirmPhrase: "studio",
      confirm: { action: "fleet.run", nodeId: NODE, target: "snap-0123456789abcdef01234567" },
    });
    expect(calls.some(call => call.url === "/api/admin/run" || call.url === "/api/admin/stepUp")).toBe(false);
  });

  it("rv4 (production operation parser and job outcomes): decodes failed fleet.run, interrupted diag.bundle, unknown state, and nonterminal operations through production transport", async () => {
    const jobReply = (record: Record<string, unknown>) => async (message: Record<string, unknown>) => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: NODE, askMode: "acting", nodes: [{ id: NODE, name: "studio" }] } };
      if (message.type === "admin/catalogue") {
        return {
          status: 200,
          body: {
            actions: {
              "fleet.run": { risk: "read", inherit: true, long: true, inputs: { action: "action:fleet", inputs: "inputs", nodes: "list:pick:node.list?" } },
              "update.run": { risk: "risky", fleet: true, inputs: {} },
              "diag.bundle": { risk: "read", long: true, inputs: { node: "nodeId" } },
              "audit.search": { risk: "read", inputs: { action: "action?", from: "date", to: "date", result: ["ok", "failed", "refused", "any"] } },
            },
          },
        };
      }
      if (message.type === "admin/v1/askCancel") {
        const jobId = String(record.id ?? (record.job as Record<string, unknown> | undefined)?.id ?? "");
        return {
          status: 200,
          body: {
            ok: true,
            cancelled: false,
            state: "used",
            receipt: { idempotencyKey: "00000000-0000-4000-8000-000000000801", state: "job", job: jobId },
          },
        };
      }
      if (message.type === "admin/v1/operation" || message.type === "admin/job") {
        return { status: 200, body: record };
      }
      if (message.type === "admin/run" && message.action === "audit.search") {
        return { status: 200, body: { items: [], nextPageToken: null } };
      }
      return { status: 404, body: {} };
    };

    // 1. Failed `fleet.run` operation must NOT be dropped by `host.ts:149` (`parseBundleJobStatus`); it must surface terminal `ok: false`.
    const failedFleetTransport = await connectAdmin(
      jobReply({
        id: "cafebabe00000011",
        node: NODE,
        action: "fleet.run",
        state: "failed",
        cancellable: false,
        submittedAt: "2026-12-16T15:00:00Z",
        startedAt: "2026-12-16T15:00:01Z",
        endedAt: "2026-12-16T15:00:04Z",
        result: null,
        error: { code: "operation_failed", message: "Member attic failed update.", requestId: "req-1" },
        children: [],
      }),
      true,
    );
    const failedFleetOutcomes: AskOutcome[] = [];
    const failedFleetFlow = createAskConfirmFlow({
      transport: failedFleetTransport,
      proposal: { node: NODE, action: "fleet.run", inputs: { nodes: [NODE] }, words: "Update fleet." },
      review: review({ action: "fleet.run", inputs: { action: "update.run", inputs: {}, nodes: [NODE] }, long: true }),
      actionLabel: "Run across fleet",
      openJob: () => {},
      done: outcome => failedFleetOutcomes.push(outcome),
    });
    expect(await failedFleetFlow.cancel()).toBe(true);
    expect(failedFleetOutcomes).toEqual([{ ok: false, job: "cafebabe00000011", summary: "Member attic failed update." }]);

    // 2. Interrupted `diag.bundle` job record must surface terminal `ok: false` (never `ok: true`).
    const interruptedTransport = await connectAdmin(
      jobReply({
        job: {
          id: "cafebabe00000012",
          node: NODE,
          action: "diag.bundle",
          state: "interrupted",
          error: "Bundle worker was interrupted.",
        },
      }),
      true,
    );
    const interruptedOutcomes: AskOutcome[] = [];
    const interruptedFlow = createAskConfirmFlow({
      transport: interruptedTransport,
      proposal: { node: NODE, action: "diag.bundle", inputs: { node: NODE }, words: "Collect bundle." },
      review: review({ action: "diag.bundle", inputs: { node: NODE }, long: true, stepUp: false, confirm: null }),
      actionLabel: "Support bundle",
      openJob: () => {},
      done: outcome => interruptedOutcomes.push(outcome),
    });
    expect(await interruptedFlow.cancel()).toBe(true);
    expect(interruptedOutcomes).toEqual([{ ok: false, job: "cafebabe00000012", summary: "Bundle worker was interrupted." }]);

    // 3. `unknown` state `diag.bundle` must remain pending (`cancel()` -> `false`, `outcomes` empty, never `ok: true`).
    const unknownTransport = await connectAdmin(
      jobReply({
        job: {
          id: "cafebabe00000013",
          node: NODE,
          action: "diag.bundle",
          state: "unknown",
        },
      }),
      true,
    );
    const unknownOutcomes: AskOutcome[] = [];
    const unknownNotes: string[] = [];
    const unknownFlow = createAskConfirmFlow({
      transport: unknownTransport,
      proposal: { node: NODE, action: "diag.bundle", inputs: { node: NODE }, words: "Collect bundle." },
      review: review({ action: "diag.bundle", inputs: { node: NODE }, long: true, stepUp: false, confirm: null }),
      actionLabel: "Support bundle",
      openJob: () => {},
      done: outcome => unknownOutcomes.push(outcome),
      onNote: note => unknownNotes.push(note),
    });
    expect(await unknownFlow.cancel()).toBe(false);
    expect(unknownOutcomes).toEqual([]);
    expect(unknownNotes).toHaveLength(1);

    // 4. Nonterminal (`running`) `fleet.run` stays pending on cancel (`false`), then resolves `ok: true` once `succeeded`.
    let currentState: "running" | "succeeded" = "running";
    const activeTransport = await connectAdmin(async message => {
      if (message.type === "admin/v1/operation" || message.type === "admin/job") {
        return {
          status: 200,
          body: {
            id: "cafebabe00000014",
            node: NODE,
            action: "fleet.run",
            state: currentState,
            cancellable: currentState === "running",
            submittedAt: "2026-12-16T15:00:00Z",
            startedAt: "2026-12-16T15:00:01Z",
            endedAt: currentState === "succeeded" ? "2026-12-16T15:00:05Z" : null,
            result: currentState === "succeeded" ? { summary: "Updated 1 node.", changed: true } : null,
            error: null,
            children: [],
          },
        };
      }
      return jobReply({ id: "cafebabe00000014" })(message);
    }, true);
    const activeOutcomes: AskOutcome[] = [];
    const openedActive: string[] = [];
    const activeFlow = createAskConfirmFlow({
      transport: activeTransport,
      proposal: { node: NODE, action: "fleet.run", inputs: { nodes: [NODE] }, words: "Update fleet." },
      review: review({ action: "fleet.run", inputs: { action: "update.run", inputs: {}, nodes: [NODE] }, long: true }),
      actionLabel: "Run across fleet",
      openJob: id => openedActive.push(id),
      done: outcome => activeOutcomes.push(outcome),
    });
    expect(await activeFlow.cancel()).toBe(false);
    expect(activeOutcomes).toEqual([]);
    expect(openedActive).toEqual(["cafebabe00000014"]);
    currentState = "succeeded";
    expect(await activeFlow.cancel()).toBe(true);
    expect(activeOutcomes).toEqual([{ ok: true, job: "cafebabe00000014", summary: "Updated 1 node." }]);
  });

  it("rv4 (official v1 reconciliation endpoints in web transport): reconciles lost acknowledgements via v1 getOperation and v1 audit-events without calling private routes", async () => {
    const calls: { url: string; method: string }[] = [];
    let submittedKey = "";
    const boundReceiptDigest = async (ticketId: string, key: string) => {
      const bytes = new TextEncoder().encode(`ask-receipt-v1:${ticketId}:${key}`);
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
      return Array.from(digest, b => b.toString(16).padStart(2, "0")).join("");
    };
    vi.stubGlobal("localStorage", { getItem: () => "jwt-token" });
    vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
      const headers = Object.fromEntries(new Headers(init.headers as HeadersInit | undefined).entries());
      calls.push({ url, method: init.method ?? "GET" });
      if (url === "/api/admin/nodes") {
        return { status: 200, headers: new Headers({ "content-type": "application/json" }), json: async () => ({ primary: NODE, askMode: "acting", nodes: [{ id: NODE, name: "studio" }] }) };
      }
      if (url === "/api/admin/catalogue") {
        return {
          status: 200,
          headers: new Headers({ "content-type": "application/json" }),
          json: async () => ({
            actions: {
              "fleet.run": { risk: "read", inherit: true, long: true, inputs: { action: "action:fleet", inputs: "inputs", nodes: "list:pick:node.list?" } },
              "night.pause": { risk: "change", fleet: true, inputs: { for: "duration:7d" } },
              "audit.search": { risk: "read", inputs: { who: "username?", action: "action?", node: "pick:node.list?", from: "date", to: "date", result: ["ok", "failed", "refused", "any"] } },
            },
          }),
        };
      }
      if (url === `/api/admin/v1/nodes/${NODE}/fleet:run`) {
        submittedKey = headers["idempotency-key"];
        throw new Error("connection reset after server accepted job");
      }
      if (url === "/api/admin/v1/assistant/reviews:cancel") {
        // Simulate `reviews:cancel` unreachable too on first check so `audit.search` + `getOperation` are both exercised!
        throw new Error("cancel ack lost");
      }
      if (url.startsWith(`/api/admin/v1/nodes/${NODE}/audit-events?`)) {
        const rid = await boundReceiptDigest(TICKET, submittedKey);
        return {
          status: 200,
          headers: new Headers({ "content-type": "application/json" }),
          json: async () => ({
            items: [{
              id: "audit-1",
              when: "2026-12-16T15:00:00Z",
              who: "ana",
              action: "fleet.run",
              node: NODE,
              result: "ok",
              via: "page",
              origin: "asked through the box",
              receiptId: rid,
              job: "0123456789abcdef",
            }],
            nextPageToken: null,
          }),
        };
      }
      if (url === `/api/admin/v1/nodes/${NODE}/operations/0123456789abcdef`) {
        return {
          status: 200,
          headers: new Headers({ "content-type": "application/json" }),
          json: async () => ({
            id: "0123456789abcdef",
            node: NODE,
            action: "fleet.run",
            state: "succeeded",
            cancellable: false,
            submittedAt: "2026-12-16T15:00:00Z",
            startedAt: "2026-12-16T15:00:01Z",
            endedAt: "2026-12-16T15:00:03Z",
            result: { summary: "Paused night shift across fleet.", changed: true },
            error: null,
            children: [],
          }),
        };
      }
      throw new Error(`unexpected fetch URL: ${url}`);
    });

    const transport = await connectAdmin(webAdminMessage, true);
    const outcomes: AskOutcome[] = [];
    const flow = createAskConfirmFlow({
      transport,
      proposal: { node: NODE, action: "fleet.run", inputs: { nodes: [NODE] }, words: "Pause night shift." },
      review: review({
        action: "fleet.run",
        inputs: { action: "night.pause", inputs: { for: "1h" }, nodes: [NODE] },
        risk: "change",
        long: true,
        stepUp: false,
        confirm: { kind: "node", phrase: "studio" },
        undo: null,
      }),
      actionLabel: "Run across fleet",
      openJob: () => {},
      done: outcome => outcomes.push(outcome),
    });
    await flow.confirm("studio", {});
    expect(outcomes).toEqual([{ ok: true, job: "0123456789abcdef", summary: "Paused night shift across fleet." }]);
    expect(calls.some(c => c.url.startsWith(`/api/admin/v1/nodes/${NODE}/audit-events?`) && c.method === "GET")).toBe(true);
    expect(calls.some(c => c.url === `/api/admin/v1/nodes/${NODE}/operations/0123456789abcdef` && c.method === "GET")).toBe(true);
    expect(calls.some(c => c.url === "/api/admin/run" || c.url === "/api/admin/job")).toBe(false);
  });

  it("rv4 (review-bound fallback receipt identity): never attributes an earlier review's same-nonce audit row to a different review and leaves unproved outcomes pending", async () => {
    const sharedKey = "00000000-0000-4000-8000-000000000999";
    const earlierTicket = "11111111-2222-4333-8444-555555555555";
    const currentTicket = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    const sha256Hex = async (input: string) => {
      const bytes = new TextEncoder().encode(input);
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
      return Array.from(digest, b => b.toString(16).padStart(2, "0")).join("");
    };
    const earlierBoundId = await sha256Hex(`ask-receipt-v1:${earlierTicket}:${sharedKey}`);
    const currentBoundId = await sha256Hex(`ask-receipt-v1:${currentTicket}:${sharedKey}`);

    let auditRows: Record<string, unknown>[] = [
      // Row 1: raw client nonce alone (legacy/unscoped) — must NOT satisfy review-bound reconciliation.
      { action: "node.user.remove", origin: "asked through the box", result: "ok", receiptId: sharedKey },
      // Row 2: earlier review that happened to share the same client `Idempotency-Key`.
      { action: "node.user.remove", origin: "asked through the box", result: "ok", receiptId: earlierBoundId },
      // Row 3: summary `AuditEvent` without `receiptId`.
      { id: "audit-3", when: "2026-12-16T15:00:00Z", who: "ana", action: "node.user.remove", node: NODE, result: "ok", via: "page" },
    ];

    const transport = {
      nodes: [{ id: NODE, name: "studio", state: "online" }],
      primary: NODE,
      catalogue: () => [],
      picks: () => [],
      jobs: () => [],
      cancel: () => {},
      read: async () => ({ events: auditRows }),
      stepUp: async () => "step-tok",
      run: async () => ({ summary: "ok" }),
      askCancel: async () => ({ cancelled: false, state: "used" as const }),
    } as unknown as AdminTransport;

    const currentReview = review({ ticket: currentTicket });
    expect(await reconcileAskedReceipt(transport, currentReview, "Remove user", sharedKey)).toBeNull();
    const pendingRes = await cancelAsked(transport, currentReview, "Remove user", sharedKey);
    expect("pending" in pendingRes && pendingRes.pending).toBe(true);

    // Once an audit row carries the server-bound digest of `(currentTicket, sharedKey)`, reconciliation succeeds.
    auditRows = [...auditRows, { action: "node.user.remove", origin: "asked through the box", result: "ok", receiptId: currentBoundId }];
    expect(await reconcileAskedReceipt(transport, currentReview, "Remove user", sharedKey)).toEqual({
      ok: true,
      summary: "Remove user already completed on the node and was not cancelled.",
    });
  });

  it("rv5 (refused duplicate audit row while operation is running): keeps running receipt pending and never treats refused:* audit rows as terminal operation failure", async () => {
    const key = "00000000-0000-4000-8000-000000000902";
    const activeReview = review({ ticket: "t-rv5-running" });
    const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(`ask-receipt-v1:${activeReview.ticket}:${key}`));
    const receiptId = Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, "0")).join("");

    let auditRows: Record<string, unknown>[] = [
      { receiptId, action: "node.user.remove", origin: "asked through the box", result: "refused: nonce running", job: null },
    ];
    const lost = async () => {
      throw new Error("connection lost");
    };
    const runningTransport = {
      nodes: [{ id: NODE, name: "studio", state: "online" }],
      primary: NODE,
      catalogue: () => [],
      picks: () => [],
      jobs: () => [],
      cancel: () => {},
      submit: lost,
      run: lost,
      stepUp: async () => "step-tok",
      askCancel: async () => ({
        cancelled: false,
        state: "running" as const,
        receipt: { idempotencyKey: key, receiptId, state: "running" as const },
      }),
      read: async () => ({ events: auditRows }),
    } as unknown as AdminTransport;

    // 1. Lost connection during confirmAsked while the first submission is still running and a duplicate
    // submission wrote `refused: nonce running` with the review's receiptId: MUST keep pending (rethrow connection lost),
    // never returning `{ outcome: { ok: false } }`.
    await expect(
      confirmAsked(
        runningTransport,
        { action: "node.user.remove", inputs: { name: "ana" }, node: NODE, words: "Remove ana." },
        activeReview,
        "studio",
        {},
        undefined,
        "undo",
        "Remove user",
        key,
      ),
    ).rejects.toThrow("connection lost");

    // 2. `reconcileAskedReceipt` and `cancelAsked` never treat `refused:*` rows as terminal operation failure.
    expect(await reconcileAskedReceipt(runningTransport, activeReview, "Remove user", key)).toBeNull();
    const cancelWhileRunning = await cancelAsked(runningTransport, activeReview, "Remove user", key);
    expect("pending" in cancelWhileRunning && cancelWhileRunning.pending).toBe(true);

    // 3. Once the real execution row (`result: "ok"`) lands behind a newer `refused: nonce used` row (newest-first sorting),
    // `reconcileAskedReceipt` skips the `refused:*` row and reconciles the executed outcome.
    auditRows = [
      { receiptId, action: "node.user.remove", origin: "asked through the box", result: "refused: nonce used", job: null },
      { receiptId, action: "node.user.remove", origin: "asked through the box", result: "ok", job: null },
    ];
    expect(await reconcileAskedReceipt(runningTransport, activeReview, "Remove user", key)).toEqual({
      ok: true,
      summary: "Remove user already completed on the node and was not cancelled.",
    });
  });
});

describe("rv6: a submission that may have run never reads as \"Nothing ran.\"", () => {
  const lostThenRestart = (ticket: string, retry: () => Promise<Result>) => {
    let calls = 0;
    const sent: Request[] = [];
    const transport = {
      nodes: [{ id: NODE, name: "studio", state: "online" }],
      primary: NODE,
      catalogue: () => [],
      picks: () => [],
      jobs: () => [],
      cancel: () => {},
      stepUp: async () => "step-tok",
      run: async (request: Request) => {
        sent.push(request);
        calls += 1;
        if (calls === 1) throw new Error("connection lost");
        return retry();
      },
      // After the restart the node no longer knows the review, and no runner serves audit.search.
      askCancel: async () => ({ cancelled: false, state: "unknown" as const }),
      read: async () => {
        throw new Error("This node's runner does not carry this action yet");
      },
    } as unknown as AdminTransport;
    return { transport, sent, review: review({ ticket, stepUp: false }) };
  };

  it("keeps a lost-acknowledgement submission pending when the node later says the review is unknown", async () => {
    const { transport, review: asked } = lostThenRestart("t-rv6-cancel", async () => ({ summary: "" }));
    const outcomes: AskOutcome[] = [];
    const notes: string[] = [];
    const flow = createAskConfirmFlow({ transport, proposal, review: asked, actionLabel: "Remove user", openJob: () => {}, done: o => outcomes.push(o), onNote: n => notes.push(n) });
    await flow.confirm("ana", {});
    expect(await flow.cancel()).toBe(false);
    expect(outcomes).toEqual([]);
    expect(flow.phase).toBe("idle");
    expect(notes.at(-1)).toBe("Could not confirm whether the action already ran. Check Jobs or Audit before dismissing.");
    expect(notes.join(" ")).not.toContain("Nothing ran");
  });

  it("keeps Confirm-again pending when the restarted node refuses the same request as unknown or used", async () => {
    for (const refused of ["ask_unknown", "ask_replay"]) {
      const { transport, sent, review: asked } = lostThenRestart(`t-rv6-again-${refused}`, async () => {
        throw Object.assign(new Error("That review is no longer valid. Nothing ran. Ask again for a fresh review."), { refused });
      });
      const outcomes: AskOutcome[] = [];
      const notes: string[] = [];
      const flow = createAskConfirmFlow({ transport, proposal, review: asked, actionLabel: "Remove user", openJob: () => {}, done: o => outcomes.push(o), onNote: n => notes.push(n) });
      await flow.confirm("ana", {});
      await flow.confirm("ana", {});
      expect(outcomes).toEqual([]);
      expect(flow.phase).toBe("idle");
      expect(notes.at(-1)).toBe("Could not confirm whether the action already ran. Check Jobs or Audit before dismissing.");
      // Both attempts carried one Idempotency-Key, so the node can return the original operation.
      expect(sent).toHaveLength(2);
      expect(sent[0].ask?.idempotencyKey).toBeTruthy();
      expect(sent[1].ask?.idempotencyKey).toBe(sent[0].ask?.idempotencyKey);
    }
  });

  it("finishes with the original operation when the restarted node replays it, and a remounted card reuses the key", async () => {
    const { transport, sent, review: asked } = lostThenRestart("t-rv6-replay", async () => ({ summary: "Started.", job: "feedface00006001" }));
    const outcomes: AskOutcome[] = [];
    const jobs: string[] = [];
    const first = createAskConfirmFlow({ transport, proposal, review: asked, actionLabel: "Remove user", openJob: id => jobs.push(id), done: o => outcomes.push(o) });
    await first.confirm("ana", {});
    // The card is remounted for the same review: same key, and it still knows the first submission may have run.
    const second = createAskConfirmFlow({ transport, proposal, review: asked, actionLabel: "Remove user", openJob: id => jobs.push(id), done: o => outcomes.push(o) });
    await second.confirm("ana", {});
    expect(sent[1].ask?.idempotencyKey).toBe(sent[0].ask?.idempotencyKey);
    expect(outcomes).toHaveLength(1);
    expect(outcomes[0]).toMatchObject({ ok: true, job: "feedface00006001" });
    expect(jobs).toEqual(["feedface00006001"]);
  });

  it("still reports a review that was never submitted as expired", async () => {
    const { transport, review: asked } = lostThenRestart("t-rv6-never", async () => ({ summary: "" }));
    const outcomes: AskOutcome[] = [];
    const flow = createAskConfirmFlow({ transport, proposal, review: asked, actionLabel: "Remove user", openJob: () => {}, done: o => outcomes.push(o) });
    expect(await flow.cancel()).toBe(true);
    expect(outcomes).toEqual([{ ok: false, refused: "ask_unknown", summary: "That review is no longer active on the node. Nothing ran." }]);
  });
});
