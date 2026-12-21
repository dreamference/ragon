// The production Ask ports (connect.ts) on the page's own send: what goes out for a question, the
// reference and a confirmed proposal, and the web page's v1 routes for them.
import { afterEach, describe, expect, it, vi } from "vitest";
import { connectAdmin, webAdminMessage } from "../production";
import { connectAsk, type AdminSend } from "./connect";
import { AskSession } from "./session";

const NODE = "11111111-1111-4111-8111-111111111111";
const TICKET = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const context = { area: "accounts" as const, node: NODE, nodeName: "studio", locale: "en" as const, history: [] };
const signal = new AbortController().signal;
type Message = Record<string, unknown>;
type Reply = { status: number; body: unknown; retryAfter?: number };

async function connect(answer: (message: Message) => Reply) {
  const seen: Message[] = [];
  const send: AdminSend = async message => {
    if (message.type === "admin/nodes") return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }] } };
    if (message.type === "admin/catalogue") return { status: 200, body: { actions: { "node.user.remove": { risk: "danger" }, "node.group.remove": { risk: "risky" } } } };
    seen.push(message);
    return answer(message);
  };
  const transport = await connectAdmin(send, true);
  return { seen, ports: connectAsk(send, transport) };
}

describe("production Ask ports (connect.ts)", () => {
  afterEach(() => { vi.unstubAllGlobals(); });

  it("a question, its proposal and the page's confirmation go out as the official messages, the run with the review ticket", async () => {
    const reviewed = {
      ticket: TICKET, action: "node.user.remove", node: NODE, target: { id: NODE, name: "studio", scope: "primary" },
      inputs: { name: "ana" }, pageInputs: [], risk: "danger", cuts: false, long: false, stepUp: false,
      confirm: { kind: "object", phrase: "ana" }, undo: null, expiresIn: 300,
    };
    const { seen, ports } = await connect(message => {
      if (message.type === "admin/v1/askAdmin") return { status: 200, body: { summary: "I prepared it.", referenceIds: [], citations: [],
        review: { id: "rv-0123456789abcdef", expiresAt: "2026-12-17T04:00:00Z", action: "node.user.remove", node: NODE, inputs: { name: "ana" } } } };
      if (message.type === "admin/v1/askReview") return { status: 200, body: reviewed };
      return { status: 200, body: { ok: true, result: { ok: true, summary: "User removed." } } };
    });
    const reply = await ports.answer.ask("Remove the user ana.", context, signal);
    // Only the schema's fields: no history, no facts, no page text.
    expect(seen).toEqual([{ type: "admin/v1/askAdmin", node: NODE, page: "accounts", question: "Remove the user ana." }]);
    if (reply.kind !== "proposal") throw new Error(`expected a proposal, got ${reply.kind}`);
    const ticket = await ports.actions!.review(reply.proposal, "Remove the user ana.");
    if ("refused" in ticket) throw new Error("expected a ticket");
    expect(seen.map(message => message.type)).toEqual(["admin/v1/askAdmin", "admin/v1/askReview"]);
    expect(seen[1]).toEqual({ type: "admin/v1/askReview", node: NODE, action: "node.user.remove", inputs: { name: "ana" }, words: "Remove the user ana." });
    expect(await ports.actions!.execute({ node: NODE, action: "node.user.remove", inputs: { name: "ana" } }, ticket, "ana"))
      .toEqual({ summary: "User removed." });
    expect(seen.map(message => message.type)).toEqual(["admin/v1/askAdmin", "admin/v1/askReview", "admin/run"]);
    expect(seen[2]).toMatchObject({ type: "admin/run", action: "node.user.remove", node: NODE, ask: TICKET, confirm: "ana" });
  });

  it("binds the group ticket to its review and requests the wipe only after an acknowledged discard", async () => {
    const words = "Remove this group, then wipe this node.";
    const expiresAt = "2026-12-20T17:00:00Z";
    const { seen, ports } = await connect(message => {
      if (message.type === "admin/v1/askReview") return { status: 409, body: { refused: "ask_order" } };
      if (message.type === "admin/v1/askCancel") return { status: 200, body: { cancelled: true, state: "cancelled" } };
      const review = message.afterReview === TICKET
        ? { id: "second", expiresAt, action: "node.remove", inputs: { name: "attic", wipe: true }, hasNext: false }
        : { id: TICKET, expiresAt, action: "node.group.remove", inputs: { group: "eng" }, hasNext: true };
      return { status: 200, body: { summary: "Review it.", referenceIds: [], review: { ...review, node: NODE } } };
    });
    const session = new AskSession(ports.answer);
    session.send(words, context);
    await session.idle();
    const [first] = session.snapshot().turns;
    const proposal = session.openProposal(first.id)!;
    expect(proposal.action).toBe("node.group.remove");
    expect(seen).toHaveLength(1);
    await ports.actions!.review(proposal, words);
    expect(seen[1]).toMatchObject({ type: "admin/v1/askReview", reviewId: TICKET });
    await ports.actions!.cancel!({ ticket: TICKET });
    session.setProposal(first.id, "discarded", undefined, context);
    session.setProposal(first.id, "discarded", undefined, context);
    await session.idle();
    expect(seen).toHaveLength(4);
    expect(seen[3]).toMatchObject({ type: "admin/v1/askAdmin", afterReview: TICKET, question: words });
    const [, second] = session.snapshot().turns;
    expect(second.continuation).toBe(true);
    expect(session.openProposal(second.id)?.action).toBe("node.remove");
  });

  it("reads the reference page by page and hands a busy model's Retry-After to the box", async () => {
    const { seen, ports } = await connect(message => {
      if (message.type === "admin/v1/adminReference") return { status: 200, body: { summary: "", items: [
        { id: "node.user.remove", attributes: [{ key: "label", value: "Remove" }, { key: "page", value: "accounts" }] }] } };
      return { status: 503, retryAfter: 7, body: { error: { code: "model_busy", message: "m", requestId: "q" } } };
    });
    expect(await ports.answer.reference!()).toEqual([{ id: "node.user.remove", label: "Remove", page: "accounts" }]);
    expect(seen).toEqual([{ type: "admin/v1/adminReference", pageSize: 200 }]);
    expect(await ports.answer.ask("Why is it red?", context, signal)).toEqual({ kind: "busy", retryAfterMs: 7000 });
  });

  it("the web page sends askAdmin and adminReference on the v1 routes and reads Retry-After in seconds only", async () => {
    const calls: { url: string; init: RequestInit }[] = [];
    let retry: string | null = "12";
    vi.stubGlobal("localStorage", { getItem: () => "jwt-token" });
    vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
      calls.push({ url, init });
      const headers = new Headers({ "content-type": "application/json" });
      if (retry !== null) headers.set("retry-after", retry);
      return { status: 503, headers, json: async () => ({ error: { code: "model_busy" } }) };
    });
    const asked = await webAdminMessage({ type: "admin/v1/askAdmin", node: NODE, page: "accounts", question: "Why?" });
    expect(asked).toEqual({ status: 503, body: { error: { code: "model_busy" } }, retryAfter: 12 });
    retry = "Wed, 21 Oct 2026 07:28:00 GMT";
    expect(await webAdminMessage({ type: "admin/v1/adminReference", pageSize: 200, pageToken: "p2" })).not.toHaveProperty("retryAfter");
    retry = null;
    expect(await webAdminMessage({ type: "admin/v1/askCancel", ticket: TICKET })).not.toHaveProperty("retryAfter");
    expect(calls.map(call => [call.url.replace(/\?.*/, ""), call.init.method])).toEqual([
      ["/api/admin/v1/assistant/answers", "POST"],
      ["/api/admin/v1/assistant/reference", "GET"],
      ["/api/admin/v1/assistant/reviews:cancel", "POST"],
    ]);
    expect(JSON.parse(String(calls[0].init.body))).toEqual({ node: NODE, page: "accounts", question: "Why?" });
    expect(new URL(calls[1].url, "https://node.invalid").searchParams.get("pageToken")).toBe("p2");
    expect(calls[1].init.body).toBeUndefined();
    expect((calls[0].init.headers as Record<string, string>).Authorization).toBe("Bearer jwt-token");
  });
});
