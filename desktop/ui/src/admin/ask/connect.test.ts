// The production Ask ports (connect.ts) on the page's own send: what goes out for a question, the
// reference and a confirmed proposal, and the web page's v1 routes for them.
import { afterEach, describe, expect, it, vi } from "vitest";
import { en } from "../english";
import { connectAdmin, webAdminMessage } from "../production";
import { AskAdvisorError, AskModeUnknownError, connectAsk } from "./connect";
import { resolveProposal } from "./resolve";

// The acting paths stay covered: these tests run with the app's Ask action switch on (askSwitch.test.ts has it off).
vi.mock("../askSwitch", () => ({ ASK_ACTIONS_IN_APP: true, ASK_IN_APP: true }));

const NODE = "11111111-1111-4111-8111-111111111111";
const TICKET = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const context = { area: "accounts" as const, node: NODE, nodeName: "studio", locale: "en" as const, history: [] };
const signal = new AbortController().signal;
type Message = Record<string, unknown>;
type Reply = { status: number; body: unknown; retryAfter?: number };

async function connect(answer: (message: Message) => Reply) {
  const seen: Message[] = [];
  const send: Parameters<typeof connectAdmin>[0] = async message => {
    // An acting node (`RAGON_ASK_ACTING=1`): only then do the card's messages go out.
    if (message.type === "admin/nodes") return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: "acting" } };
    if (message.type === "admin/catalogue") return { status: 200, body: { actions: { "node.user.remove": { risk: "danger" } } } };
    seen.push(message);
    return answer(message);
  };
  const transport = await connectAdmin(send, true);
  return { seen, transport, ports: connectAsk(transport) };
}

describe("production Ask ports (connect.ts)", () => {
  afterEach(() => { vi.unstubAllGlobals(); });

  // dreamference/ragon-tracker#3803: an account made after the page read its lists had no review card.
  it("reads the lists a proposal names again before the reply is shown, and keeps the card back without them", async () => {
    let accounts: Reply = { status: 200, body: { ok: true, items: ["ana"] } };
    const { seen, ports, transport } = await connect(message => message.type === "admin/pick" ? accounts
      : { status: 200, body: { summary: "Remove it.", referenceIds: [], review: { id: "rv-0123456789abcdef", expiresAt: "2026-12-17T04:00:00Z", action: "node.user.remove", node: NODE, inputs: { name: "new-person" } } } });
    const asked = async () => {
      const reply = await ports.answer.ask("Remove the user new-person.", context, signal);
      return reply.kind === "proposal" && resolveProposal(transport, reply.proposal).ok;
    };
    await transport.fetchPicks!(NODE, "node.user.list");
    expect(await asked()).toBe(false);
    accounts = { status: 503, body: {} };
    expect(await asked()).toBe(false);
    accounts = { status: 200, body: { ok: true, items: ["ana", "new-person"] } };
    expect(await asked()).toBe(true);
    const reads = () => seen.filter(message => message.type === "admin/pick").length;
    const read = reads();
    expect(await asked()).toBe(true);
    expect(reads()).toBe(read);
  });

  // Review ask-advisor-mode (P1): the page learns the node's mode at connect, again before a card sends, and from
  // any `ask_advisor` refusal; anything but `acting` is an advisor.
  it("reads Ask's mode from the nodes answer, fails closed to advisor, and turns advisor on a read or a refusal", async () => {
    let mode: unknown = "acting";
    const at = (askMode: unknown) => connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }], ...(askMode !== undefined && { askMode }) } };
      if (message.type === "admin/catalogue") return { status: 200, body: { actions: {} } };
      return { status: 403, body: { refused: "ask_advisor" } };
    }, true);
    expect((await at("acting")).askMode!()).toBe("acting");
    for (const other of [undefined, "advisor", "ACTING", true, null]) expect((await at(other)).askMode!(), String(other)).toBe("advisor");
    const refusing = await at("acting");
    const told = vi.fn();
    refusing.watchAskMode!(told);
    await refusing.askCancel!(TICKET).catch(() => {});
    expect(refusing.askMode!()).toBe("advisor");
    expect(told).toHaveBeenCalledTimes(1);
    const restarting = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: mode } };
      return { status: 200, body: { actions: {} } };
    }, true);
    expect(restarting.askMode!()).toBe("acting");
    mode = undefined;
    expect(await restarting.refreshAskMode!()).toBe("advisor");
    expect(restarting.askMode!()).toBe("advisor");
  });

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
    // What changes or asks; the page also reads the account list the proposal names (#3803).
    const sent = () => seen.filter(message => message.type !== "admin/pick");
    const reply = await ports.answer.ask("Remove the user ana.", context, signal);
    // Only the schema's fields: no history, no facts, no page text.
    expect(sent()).toEqual([{ type: "admin/v1/askAdmin", node: NODE, page: "accounts", question: "Remove the user ana." }]);
    if (reply.kind !== "proposal") throw new Error(`expected a proposal, got ${reply.kind}`);
    const ticket = await ports.actions!.review(reply.proposal, "Remove the user ana.");
    if ("refused" in ticket) throw new Error("expected a ticket");
    expect(sent().map(message => message.type)).toEqual(["admin/v1/askAdmin", "admin/v1/askReview"]);
    // The review the conversation showed is named, so the primary tickets only that card (x2-secrev-1473 round 3).
    expect(sent()[1]).toEqual({ type: "admin/v1/askReview", node: NODE, action: "node.user.remove", inputs: { name: "ana" }, words: "Remove the user ana.", review: "rv-0123456789abcdef" });
    expect(await ports.actions!.execute({ node: NODE, action: "node.user.remove", inputs: { name: "ana" } }, ticket, "ana"))
      .toEqual({ summary: "User removed." });
    expect(sent().map(message => message.type)).toEqual(["admin/v1/askAdmin", "admin/v1/askReview", "admin/run"]);
    expect(sent()[2]).toMatchObject({ type: "admin/run", action: "node.user.remove", node: NODE, ask: TICKET, confirm: "ana" });
  });

  // The revocation (finding 6 of the #1943 review): seen at the page's own send, not at the adapter.
  it("an explicit Discard names its review to the primary, before and after a ticket, and waits for the answer", async () => {
    let acknowledge: Reply = { status: 200, body: { cancelled: true, state: "cancelled" } };
    const { seen, ports } = await connect(() => acknowledge);
    const actions = ports.actions!;
    const held = { ticket: TICKET, target: { id: NODE, name: "studio" }, risk: "danger" as const };
    const review = "rv-0123456789abcdef";
    await actions.discard!(review, true);
    await actions.discard!(review);
    await actions.cancel!(held, review);
    await actions.cancel!(held);
    expect(seen).toEqual([
      { type: "admin/v1/askCancel", review, intent: true },
      { type: "admin/v1/askCancel", review },
      { type: "admin/v1/askCancel", review, ticket: TICKET, intent: true },
      { type: "admin/v1/askCancel", ticket: TICKET },
    ]);
    acknowledge = { status: 200, body: { cancelled: false, state: "used" } };
    await expect(actions.discard!(review, true)).rejects.toMatchObject({ state: "used" });
    await expect(actions.cancel!(held, review)).rejects.toMatchObject({ state: "used" });
  });

  it("a Discard sends nothing to an advisor node and is not reported done when the mode cannot be read", async () => {
    let nodes: Reply = { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: "acting" } };
    const seen: Message[] = [];
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") return nodes;
      if (message.type === "admin/catalogue") return { status: 200, body: { actions: {} } };
      seen.push(message);
      return { status: 200, body: { cancelled: true, state: "cancelled" } };
    }, true);
    const actions = connectAsk(transport).actions!;
    nodes = { status: 500, body: {} };
    await expect(actions.discard!("rv-0123456789abcdef", true)).rejects.toBeInstanceOf(AskModeUnknownError);
    nodes = { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: "advisor" } };
    await actions.discard!("rv-0123456789abcdef", true);
    expect(seen).toEqual([]);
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

  // Review ask-advisor-mode round 2 (P1): a reviewed run or step-up the idle lock kept is sent again after unlock
  // only once the node, read again, says acting. Seen at the page's own send (sendRaw), not at a card port.
  describe("a request the idle lock kept", () => {
    const REMOVE = { node: NODE, action: "node.user.remove", inputs: { name: "ana" } };
    const ASKED = { ...REMOVE, ask: { ticket: TICKET, idempotencyKey: "0123456789abcdef0123456789abcdef" } };
    async function lockedNode(after: unknown) {
      let mode: unknown = "acting";
      let locked = true;
      const seen: Message[] = [];
      const transport = await connectAdmin(async message => {
        seen.push(message);
        if (message.type === "admin/nodes") {
          if (mode === "unreadable") return { status: 500, body: {} };
          return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: mode } };
        }
        if (message.type === "admin/catalogue") return { status: 200, body: { actions: { "node.user.remove": { risk: "danger" }, "host.check": { risk: "read" } } } };
        if (message.type === "admin/v1/unlock") { locked = false; mode = after; return { status: 200, body: { ok: true } }; }
        if (locked) return { status: 423, body: { refused: "locked" } };
        if (message.type === "admin/stepUp") return { status: 200, body: { token: "step-up-token" } };
        return { status: 200, body: { ok: true, summary: "Removed.", result: {} } };
      }, true);
      const sentAsk = () => seen.filter(message => message.ask !== undefined).length;
      return { transport, seen, sentAsk };
    }

    for (const kind of ["run", "step-up"] as const) {
      it(`a kept reviewed ${kind} is dropped unsent when the node is an advisor after unlock, and the box is told`, async () => {
        const node = await lockedNode("advisor");
        const told = vi.fn();
        node.transport.watchAskMode!(told);
        const kept = kind === "run" ? node.transport.run(ASKED) : node.transport.stepUp(ASKED, "password");
        const settled = kept.then(() => "sent", (error: unknown) => error);
        await vi.waitFor(() => expect(node.sentAsk()).toBe(1));
        expect(await node.transport.unlock!("password")).toBe(true);
        expect(await settled).toBeInstanceOf(AskAdvisorError);
        expect(node.sentAsk()).toBe(1);
        expect(node.transport.askMode!()).toBe("advisor");
        expect(told).toHaveBeenCalled();
      });
    }

    it("an unreadable mode after unlock keeps the kept run unsent and is not taken for advisor; an acting node runs it", async () => {
      const unread = await lockedNode("unreadable");
      const kept = unread.transport.run(ASKED).then(() => "sent", (error: unknown) => error);
      const page = unread.transport.run(REMOVE);
      const removed = page.then(() => "sent", (error: Error) => error.message);
      const own = unread.transport.run({ node: NODE, action: "host.check", inputs: {} });
      await new Promise(resolve => setTimeout(resolve, 0));
      await unread.transport.unlock!("password");
      expect(await kept).toBeInstanceOf(AskModeUnknownError);
      expect(unread.sentAsk()).toBe(1);
      expect(unread.transport.askMode!()).toBe("acting");
      // The same read did not say which node is the primary: the page's own request for it is held back too, and one
      // that concerns this node alone goes out after the unlock.
      expect(await removed).toBe(en.primaryUnknown);
      expect(await own).toHaveProperty("summary");
      expect(unread.seen.filter(message => message.type === "admin/run" && message.ask === undefined).at(-1)).toMatchObject({ action: "host.check" });

      const acting = await lockedNode("acting");
      const replayed = acting.transport.run(ASKED);
      await new Promise(resolve => setTimeout(resolve, 0));
      await acting.transport.unlock!("password");
      expect(await replayed).toHaveProperty("summary");
      expect(acting.sentAsk()).toBe(2);
    });

    // Through the card's real chain (connectAsk -> askActions -> ActionForm.submit -> transport): a kept step-up
    // or run rejected unsent at unlock reaches the card as "mode unknown" (try again), not as a refused proof.
    for (const proof of [undefined, "password"]) {
      it(`the card's confirm kept by the lock ${proof ? "with" : "without"} a step-up comes back as mode unknown, unsent`, async () => {
        const node = await lockedNode("unreadable");
        // The card was reviewed before the lock (answered in place: the node below knows no reviews).
        const card = { ticket: TICKET, action: REMOVE.action, node: NODE, target: { id: NODE, name: "studio", scope: "primary" },
          inputs: REMOVE.inputs, pageInputs: [], risk: "danger", cuts: false, long: false, stepUp: false,
          confirm: { kind: "object", phrase: "ana" }, undo: null, expiresIn: 300 };
        const { actions } = connectAsk(Object.create(node.transport, { askReview: { value: async () => card } }) as typeof node.transport);
        const ticket = await actions!.review(REMOVE, "Remove ana.");
        if ("refused" in ticket) throw new Error("expected a ticket");
        const kept = actions!.execute(REMOVE, ticket, "ana", proof).then(() => "sent", (error: unknown) => error);
        await vi.waitFor(() => expect(node.sentAsk()).toBe(1));
        await node.transport.unlock!("password");
        expect(await kept).toBeInstanceOf(AskModeUnknownError);
        expect(node.sentAsk()).toBe(1);
      });
    }

    it("no path sends an Ask review, cancel, reviewed run or step-up while the last reading is advisor", async () => {
      const node = await lockedNode("advisor");
      await node.transport.unlock!("password");
      const before = node.seen.length;
      for (const attempt of [
        () => node.transport.askReview!({ node: NODE, action: "node.user.remove", inputs: { name: "ana" }, words: "" }),
        () => node.transport.askCancel!(TICKET),
        () => node.transport.run(ASKED),
        () => node.transport.stepUp(ASKED, "password"),
      ]) await expect(attempt()).rejects.toBeInstanceOf(AskAdvisorError);
      expect(node.seen.slice(before)).toEqual([]);
      expect(await node.transport.run(REMOVE)).toHaveProperty("summary");
    });
  });

  // Review ask-advisor-mode round 2 (P2): a failed mode read is `unknown`, never `advisor`.
  it("a mode read that fails answers unknown and leaves the last reading", async () => {
    let fail = false;
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        if (fail) throw new Error("offline");
        return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: "acting" } };
      }
      return { status: 200, body: { actions: {} } };
    }, true);
    fail = true;
    expect(await transport.refreshAskMode!()).toBe("unknown");
    expect(transport.askMode!()).toBe("acting");
  });

  // Review ask-advisor-mode round 2 (P2): the browser downloads a support bundle over its own route, Electron
  // over its bridge message; the send wrapper must not hide which one the page connected with.
  it("downloads a support bundle over the web route in the browser and over the bridge message elsewhere", async () => {
    const JOB = "0123456789abcdef";
    const gzip = Uint8Array.from([0x1f, 0x8b, 8, 0]);
    const urls: string[] = [];
    vi.stubGlobal("localStorage", { getItem: () => null });
    vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
      urls.push(`${init.method ?? "GET"} ${url.replace(/\?.*/, "")}`);
      if (url.includes("/download")) {
        return { status: 200, headers: new Headers({ "content-type": "application/gzip" }), arrayBuffer: async () => gzip.buffer };
      }
      const body = { primary: NODE, nodes: [{ id: NODE, name: "studio" }], askMode: "advisor", actions: {} };
      return { status: 200, headers: new Headers({ "content-type": "application/json" }), json: async () => body, text: async () => JSON.stringify(body) };
    });
    const web = await connectAdmin(webAdminMessage, true);
    expect((await web.downloadBundle!(NODE, JOB)).bytes[0]).toBe(0x1f);
    expect(urls).toContain(`POST /api/admin/jobs/${JOB}/download`);

    const bridged: Message[] = [];
    const electron = await connectAdmin(async message => {
      bridged.push(message);
      if (message.type === "admin/nodes") return { status: 200, body: { primary: NODE, nodes: [{ id: NODE, name: "studio" }] } };
      if (message.type === "admin/bundleDownload") return { status: 200, body: { ok: true, bytesBase64: "H4sIAA==" } };
      return { status: 200, body: { actions: {} } };
    }, true);
    expect((await electron.downloadBundle!(NODE, JOB)).bytes[1]).toBe(0x8b);
    expect(bridged.map(message => message.type)).toContain("admin/bundleDownload");
  });
});
