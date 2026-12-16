// The trusted page's half of the Ask box's actions (ADMIN_UI §18.2): the review drawn from the primary's
// answer, the exact typed phrase, page-only secrets, step-up, nothing one-time handed back to the box,
// and the `AskActionPort` adapter (`createAskActionPort`) for the Ask box panel.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { connectAdmin, webAdminMessage } from "../production";
import type { Action, AdminTransport, AskReview, AskReviewRequest, Request, Result, StepUpRequired } from "../transport";
import { AskConfirm } from "./AskConfirm";
import { askReady, askRequest, confirmAsked, createAskActionPort } from "./askActions";

const NODE = "11111111-1111-4111-8111-111111111111";
const TICKET = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";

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
  it("is ready only with the exact phrase, the required page inputs and the asked proof", () => {
    expect(askReady(review(), "", {}, "pw")).toBe(false);
    expect(askReady(review(), "Ana", {}, "pw")).toBe(false);
    expect(askReady(review(), "studio", {}, "pw")).toBe(false);
    expect(askReady(review(), " ana ", {}, "pw")).toBe(true);
    expect(askReady(review(), "ana", {}, "")).toBe(false);
    expect(askReady(review({ confirm: null, risk: "read", stepUp: false }), "", {})).toBe(true);
    const page = review({ pageInputs: [{ field: "passphrase", required: true }], confirm: { kind: "node", phrase: "studio" } });
    expect(askReady(page, "studio", {}, "pw")).toBe(false);
    expect(askReady(page, "studio", { passphrase: "x" }, "pw")).toBe(true);
  });

  it("sends exactly the reviewed proposal, adding only page-only fields, with the ticket and the typed phrase", () => {
    const page = review({ action: "backup.destination", pageInputs: [{ field: "passphrase", required: true }], confirm: { kind: "node", phrase: "studio" } });
    const asked = { ...proposal, action: "backup.destination", inputs: { destination: "nas" } };
    expect(askRequest(asked, page, " studio ", { passphrase: "page-only", destination: "elsewhere" })).toEqual({
      node: NODE, action: "backup.destination", inputs: { destination: "nas", passphrase: "page-only" }, ask: { ticket: TICKET, confirm: "studio" },
    });
    expect(askRequest(proposal, review({ confirm: null }), "ignored", {}).ask).toEqual({ ticket: TICKET });
  });

  it("asks for step-up in place, keeps one-time results on the page and offers the undo as a new proposal", async () => {
    const { sent, transport } = primary([
      { stepUp: "required", risk: "danger" },
      { summary: "removed", once: { code: "fixture-once-value" } },
    ]);
    expect(await confirmAsked(transport, proposal, review(), "ana", {}, undefined, "Undo: Remove")).toEqual({ stepUp: true });
    const done = await confirmAsked(transport, proposal, review(), "ana", {}, "pw", "Undo: Remove");
    expect(sent.map(each => [each.request.ask, each.token])).toEqual([[{ ticket: TICKET, confirm: "ana" }, undefined], [{ ticket: TICKET, confirm: "ana" }, "token-for-2"]]);
    expect(done).toEqual({
      outcome: { ok: true, summary: "removed", undo: { node: NODE, action: "node.user.restore", inputs: { name: "ana" }, words: "Undo: Remove" } },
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
    const page = review({ action: action.id, pageInputs: [{ field: "passphrase", required: true }], confirm: { kind: "node", phrase: "studio" } });
    const { transport } = primary([]);
    const markup = render(h(AskConfirm, { proposal: { ...proposal, action: action.id, inputs: { destination: "nas" } }, review: page, action, accounts: true, transport, openJob: () => {}, done: () => {} }));
    expect(markup).toContain("Back up studio to the share.");
    expect(markup).toContain("On the primary, studio.");
    expect(markup).toContain("Type the node name studio to confirm.");
    expect(markup).toContain("Passphrase (entered here only, never in the box)");
    expect(markup.match(/type="password"/g)).toHaveLength(2);
    expect(markup).toMatch(/<button disabled="">/);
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
      if (fields.type === "admin/nodes") return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }] } };
      if (fields.type === "admin/catalogue") return { status: 200, body: { actions: { "node.user.remove": { risk: "danger" }, "chat.stop": { risk: "risky" }, "dashboard.summary": { risk: "read" } } } };
      seen.push(fields);
      return answer(fields);
    }, true);
    return { seen, transport };
  }

  it("asks the primary for a review and reads back only what it resolved", async () => {
    const { seen, transport } = await connect(() => ({ status: 200, body: { ...review(), extra: "ignored" } }));
    expect(await transport.askReview!(proposal)).toEqual(review());
    expect(seen).toEqual([{ type: "admin/askReview", node: NODE, action: "node.user.remove", inputs: { name: "ana" }, words: "Remove the user ana." }]);
    await expect(transport.askReview!({ ...proposal, action: "root.shell" })).rejects.toThrow();
  });

  it("reads a refusal, sends the ticket and phrase on the run, and throws on a review refusal so callers never show undo", async () => {
    const { seen, transport } = await connect(message => message.type === "admin/askReview"
      ? { status: 422, body: { error: "not kept", refused: "credential", clearDraft: true } }
      : { status: 409, body: { error: "stale", refused: "ask_stale" } });
    expect(await transport.askReview!(proposal)).toEqual({ refused: "credential", error: "not kept", clearDraft: true });
    await expect(transport.run({ node: NODE, action: "chat.stop", inputs: {}, ask: { ticket: TICKET, confirm: "studio" } }))
      .rejects.toMatchObject({ message: "stale", refused: "ask_stale" });
    expect(await confirmAsked(transport, { node: NODE, action: "chat.stop", inputs: {}, words: "Stop chat." }, review({ action: "chat.stop", stepUp: false, confirm: { kind: "node", phrase: "studio" } }), "studio", {}, undefined, "Undo"))
      .toEqual({ outcome: { ok: false, refused: "ask_stale", summary: "stale" } });
    expect(seen[1]).toMatchObject({ type: "admin/run", node: NODE, action: "chat.stop", ask: TICKET, confirm: "studio" });
    expect(seen[1]).not.toHaveProperty("stepUp");
  });

  it("adapts AdminTransport to AskActionPort for review, step-up execute, cancel and read rejection", async () => {
    let runCalls = 0;
    const { seen, transport } = await connect(message => {
      if (message.type === "admin/askReview") {
        if (message.action === "dashboard.summary") return { status: 200, body: review({ action: "dashboard.summary", risk: "read", confirm: null, stepUp: false, undo: null }) };
        return { status: 200, body: review({ pageInputs: [{ field: "passphrase", required: true }] }) };
      }
      if (message.type === "admin/askCancel") return { status: 200, body: { ok: true, cancelled: true } };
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
      undo: { action: "node.user.restore", node: NODE, inputs: { name: "ana" } },
    });
    if ("refused" in ticket) throw new Error("expected ticket");
    expect(await port.execute({ node: NODE, action: "node.user.remove", inputs: { name: "ana" } }, ticket, " ana ")).toEqual({ stepUp: "required", risk: "danger" });
    expect(await port.execute({ node: NODE, action: "node.user.remove", inputs: { name: "ana" } }, ticket, " ana ", "my-pw")).toEqual({ summary: "User removed." });
    await port.cancel(ticket);
    expect(seen.map(item => item.type)).toEqual(["admin/askReview", "admin/askReview", "admin/run", "admin/stepUp", "admin/run", "admin/askCancel"]);
    expect(seen[4]).toMatchObject({ type: "admin/run", ask: TICKET, confirm: "ana", stepUp: "bound-step-token" });
  });

  it("posts askReview and askCancel through webAdminMessage in the browser", async () => {
    const calls: { url: string; init: RequestInit }[] = [];
    vi.stubGlobal("localStorage", { getItem: () => "jwt-token" });
    vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      return { status: 200, headers: new Headers({ "content-type": "application/json" }), json: async () => ({ ok: true }) };
    });
    await webAdminMessage({ type: "admin/askReview", node: NODE, action: "chat.stop", inputs: {}, words: "Stop chat." });
    await webAdminMessage({ type: "admin/askCancel", ticket: TICKET });
    expect(calls.map(call => [call.url, call.init.method])).toEqual([
      ["/api/admin/askReview", "POST"],
      ["/api/admin/askCancel", "POST"],
    ]);
  });
});
