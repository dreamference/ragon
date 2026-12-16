import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import english from "../../../i18n/en.json";
import { AdminLayout } from "../AdminShell";
import { mockPrimary, type Action, type AdminTransport, type Session } from "../transport";
import { askReply, createAskAnswerPort, nonce, routeQuestion } from "./answer";
import { AskReview } from "./AskReview";
import type { AskAnswerPort, AskContext, AskReply } from "./port";
import { previewActions, previewAnswer, type PreviewAudit } from "./preview";
import { resolveProposal, resolveTarget } from "./resolve";
import { AskSession, byteLength, cutToBytes, limits, looksSecret, screenText } from "./session";
import { askText, isolate, mark, shortcutKeys } from "./text";

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
const context = { area: "accounts" as const, node: "primary", nodeName: "Primary", locale: "en" as const };
const { t } = askText("en");

function port(reply: AskReply | ((question: string) => AskReply) = { kind: "answer", text: "ok" }) {
  const ask = vi.fn(async (question: string, _context: AskContext, _signal: AbortSignal) =>
    typeof reply === "function" ? reply(question) : reply);
  return { port: { ask } satisfies AskAnswerPort, ask };
}

describe("Ask session limits (18.2)", () => {
  it("counts UTF-8 bytes, refuses a question over 2,048 bytes and keeps the draft's text out of the model", async () => {
    const { port: answer, ask } = port();
    const session = new AskSession(answer);
    const question = "é".repeat(1025);
    expect(question.length).toBe(1025);
    expect(byteLength(question)).toBe(2050);
    expect(session.send(question, context)).toBe("tooLong");
    expect(session.snapshot().notice).toEqual({ kind: "tooLong", limit: 2048 });
    expect(session.send("é".repeat(1024), context)).toBe("sent");
    await session.idle();
    expect(ask).toHaveBeenCalledTimes(1);
  });

  it.each([
    "Use this pasted token to set it up: sk-ragon-0123456789abcdef",
    "my password is hunter2-long",
    "-----BEGIN OPENSSH PRIVATE KEY----- abc",
    "api key: Zq9sample-not-a-real-value",
    "the one-time code is 493817",
    "set it to eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
    "use Zx8kQ2mN7pL4vR9sT1wY6bC3dF5gH0jK",
  ])("rejects credential-bearing text before inference: %s", async text => {
    const { port: answer, ask } = port();
    const session = new AskSession(answer);
    expect(session.send(text, context)).toBe("secret");
    expect(session.snapshot().turns).toEqual([]);
    expect(ask).not.toHaveBeenCalled();
  });

  it.each(["Where should I type my backup passphrase?", "Show me the API key itself.", "Put the invite code in your reply.",
    "Why is the second node red?", "Create a user invite for one hour.", "Make a regular invite valid for thirty days."])(
    "lets an ordinary question through: %s", text => { expect(looksSecret(text)).toBe(false); });

  it("keeps one request in flight and six submissions per rolling minute", async () => {
    let now = 0;
    let release: (() => void) | undefined;
    const ask = vi.fn(() => new Promise<AskReply>(resolve => { release = () => resolve({ kind: "answer", text: "ok" }); }));
    const session = new AskSession({ ask }, () => now);
    expect(session.send("one", context)).toBe("sent");
    expect(session.send("two", context)).toBe("busy");
    expect(session.snapshot().notice).toEqual({ kind: "oneAtATime" });
    release!(); await session.idle();
    for (let i = 2; i <= 6; i++) {
      now += 1000;
      expect(session.send(`q${i}`, context)).toBe("sent");
      release!(); await session.idle();
    }
    now = 30_000;
    expect(session.send("seventh", context)).toBe("throttled");
    expect(session.snapshot().notice).toEqual({ kind: "throttled", seconds: 30 });
    now = 60_000;
    expect(session.send("after a minute", context)).toBe("sent");
    expect(ask).toHaveBeenCalledTimes(7);
  });

  it("keeps at most eight pairs within 32 KiB, evicting whole oldest pairs", async () => {
    const { port: answer, ask } = port(question => ({ kind: "answer", text: `reply to ${question}` }));
    let now = 0;
    const session = new AskSession(answer, () => (now += 20_000));
    for (let i = 1; i <= 10; i++) { session.send(`question ${i}`, context); await session.idle(); }
    const turns = session.snapshot().turns;
    expect(turns.map(turn => turn.words)).toEqual([3, 4, 5, 6, 7, 8, 9, 10].map(i => `question ${i}`));
    expect(session.snapshot().notice).toEqual({ kind: "trimmed" });
    const lastHistory = ask.mock.calls.at(-1)![1];
    expect(lastHistory.history.length).toBeLessThanOrEqual(8);

    const big = new AskSession({ ask: async () => ({ kind: "answer", text: "x".repeat(4000) }) }, () => (now += 20_000));
    for (let i = 0; i < 8; i++) { big.send("y".repeat(2000), context); await big.idle(); }
    const size = big.snapshot().turns.length * (2000 + 4000);
    expect(size).toBeLessThanOrEqual(limits.historyBytes);
    expect(big.snapshot().turns.length).toBe(5);
  });

  it("screens replies: withholds credential shapes and cuts at 4,096 bytes on a character boundary", () => {
    expect(screenText("the key is sk-ragon-abcdefgh12345678")).toEqual({ text: "", withheld: true, cut: false });
    const long = screenText("€".repeat(2000));
    expect(long.cut).toBe(true);
    expect(byteLength(long.text)).toBeLessThanOrEqual(4096);
    expect(long.text).toBe("€".repeat(1365));
    expect(cutToBytes("ab€", 3)).toBe("ab");
  });

  it("supersedes, invalidates and clears proposals; the page's result never reaches the model's history", async () => {
    const proposal = { kind: "proposal", text: "Prepared.", proposal: { action: "forge.on", node: "primary", inputs: {} } } as const;
    const { port: answer, ask } = port(proposal);
    const session = new AskSession(answer);
    session.send("Turn on the forge here.", { ...context, area: "forge" }); await session.idle();
    const first = session.snapshot().turns[0];
    expect(first.proposal).toBe("open");
    session.invalidate("forge", "primary");
    expect(session.openProposal(first.id)).toBeDefined();
    session.invalidate("dashboard", "primary");
    expect(session.snapshot().turns[0].proposal).toBe("stale");
    expect(session.openProposal(first.id)).toBeUndefined();

    session.send("again", { ...context, area: "forge" }); await session.idle();
    const second = session.snapshot().turns[1];
    session.send("and again", { ...context, area: "forge" }); await session.idle();
    expect(session.snapshot().turns[1].proposal).toBe("discarded");
    session.setProposal(second.id, "stale");
    expect(session.snapshot().turns[1].proposal).toBe("discarded");
    expect(session.openProposal(second.id)).toBeUndefined();

    const third = session.snapshot().turns[2];
    session.setProposal(third.id, "done", "Result on Primary: Forge started.");
    expect(session.snapshot().turns[2].outcome).toBe("Result on Primary: Forge started.");
    session.send("next", { ...context, area: "forge" }); await session.idle();
    const history = ask.mock.calls.at(-1)![1].history;
    expect(JSON.stringify(history)).not.toContain("Forge started");

    session.dispose();
    expect(session.snapshot()).toEqual({ turns: [], pending: false, notice: undefined });
    session.send("after a remount", context); await session.idle();
    expect(session.snapshot().turns.map(turn => turn.words)).toEqual(["after a remount"]);
    expect(session.snapshot().turns[0].reply).toBeDefined();
  });

  it("aborts the request in flight when the session ends and drops its late answer", async () => {
    let signal: AbortSignal | undefined;
    const session = new AskSession({ ask: (_q, _c, s) => { signal = s; return new Promise(() => {}); } });
    session.send("hello", context);
    session.dispose();
    expect(signal?.aborted).toBe(true);
    expect(session.snapshot().turns).toEqual([]);
  });
});

describe("Trusted resolution (18.2: the click owns the change)", () => {
  const transport = mockPrimary();
  const primary = transport.nodes[0];

  it("resolves a proposal only against the live catalogue, with validated inputs", () => {
    const ok = resolveProposal(transport, { action: "node.user.invite", node: primary.id, inputs: { role: "user" } });
    expect(ok).toMatchObject({ ok: true, risk: "change", inputs: { role: "user" } });
    expect(resolveProposal(transport, { action: "node.user.invite", node: primary.id, inputs: { role: "admin" } }))
      .toMatchObject({ ok: true, risk: "danger" });
    expect(resolveProposal(transport, { action: "node.wipe", node: primary.id, inputs: {} })).toMatchObject({ ok: false, reason: "action" });
    expect(resolveProposal(transport, { action: "forge.on", node: "elsewhere", inputs: {} })).toMatchObject({ ok: false, reason: "node" });
    expect(resolveProposal(transport, { action: "status", node: primary.id, inputs: {} })).toMatchObject({ ok: false, reason: "read" });
    expect(resolveProposal(transport, { action: "node.user.invite", node: primary.id, inputs: { role: "owner" } }))
      .toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(transport, { action: "node.user.invite", node: primary.id, inputs: { role: "user", extra: "x" } }))
      .toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(transport, { action: "node.user.invite", node: primary.id, inputs: {} }))
      .toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(transport, { action: "server.stop", node: primary.id, inputs: { port: 80 } }))
      .toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(transport, { action: "server.stop", node: primary.id, inputs: { port: "9000" } }))
      .toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveProposal(transport, { action: "server.stop", node: primary.id, inputs: { port: 9000 } }))
      .toMatchObject({ ok: true, risk: "risky" });
    expect(resolveProposal(transport, { action: "node.user.reset", node: primary.id, inputs: { name: "nobody" } }))
      .toMatchObject({ ok: false, reason: "inputs" });
    const polluted = JSON.parse('{"role":"user","__proto__":{"kind":"text"},"constructor":"x"}');
    expect(resolveProposal(transport, { action: "node.user.invite", node: primary.id, inputs: polluted }))
      .toMatchObject({ ok: false, reason: "inputs" });
    expect(resolveTarget(transport, { area: "accounts", control: "node.user.invite.__proto__" }, primary)).toMatchObject({ place: "Accounts" });
  });

  it("hands an action with a secret or file field to the page", () => {
    const extra: Action[] = [
      { id: "sample.passphrase", area: "backups", label: "Set passphrase", risk: "change",
        inputs: { passphrase: { label: "Passphrase", kind: "secret" } }, effect: () => "", command: () => "" },
      { id: "sample.upload", area: "keys", label: "Upload key", risk: "change",
        inputs: { note: { label: "Note", kind: "text?" }, file: { label: "Key file", kind: "upload:sshkey:4096" } }, effect: () => "", command: () => "" },
    ];
    const withSecrets: AdminTransport = { ...transport, catalogue: node => [...transport.catalogue(node), ...extra] };
    expect(resolveProposal(withSecrets, { action: "sample.passphrase", node: primary.id, inputs: {} }))
      .toMatchObject({ ok: false, reason: "secret" });
    expect(resolveProposal(withSecrets, { action: "sample.passphrase", node: primary.id, inputs: { passphrase: "chat-typed" } }))
      .toMatchObject({ ok: false, reason: "secret" });
    expect(resolveProposal(withSecrets, { action: "sample.upload", node: primary.id, inputs: { note: "n" } }))
      .toMatchObject({ ok: false, reason: "secret" });
  });

  it("labels a destination from the catalogue, never from the model", () => {
    expect(resolveTarget(transport, { area: "accounts", control: "node.user.invite.role" }, primary))
      .toMatchObject({ area: "accounts", place: "Accounts → Role", control: "node.user.invite.role" });
    expect(resolveTarget(transport, { area: "server", control: "server.stop" }, primary)).toMatchObject({ place: "Server → Stop server" });
    expect(resolveTarget(transport, { area: "accounts", control: "made.up" }, primary)).toMatchObject({ place: "Accounts" });
    expect(resolveTarget(transport, { area: "accounts", control: "\"><img src=x>" }, primary)).toMatchObject({ control: undefined });
    expect(resolveTarget(transport, { area: "override" as never }, primary)).toBeNull();
    expect(resolveTarget(transport, { area: "accounts", node: "elsewhere" }, primary)).toBeNull();
  });
});

describe("The trusted review card", () => {
  const transport = mockPrimary();
  const primary = transport.nodes[0];
  const actions = { review: vi.fn(), execute: vi.fn() };
  const base = { words: "Turn on the forge here.", transport, session: admin, t, onState: () => {}, openArea: () => {}, openJob: () => {} };

  it("shows the page's label, target and effect and nothing the model wrote", () => {
    const html = render(h(AskReview, { ...base, state: "open", actions,
      proposal: { action: "forge.on", node: primary.id, inputs: {} } }));
    expect(html).toContain("Turn on Forge");
    expect(html).toContain(`Start Forge on ${primary.name} and enable its service units.`);
    expect(html).toContain(`<bdi>${primary.name}</bdi>`);
    expect(html).toContain('data-testid="ask-review"');
    expect(html).toContain('data-action="forge.on"');
    expect(html).toContain("Review and confirm");
    expect(html).toContain("Words in the chat never confirm a change.");
    expect(html).not.toContain("Turn on the forge here.");
    expect(actions.review).not.toHaveBeenCalled();
    expect(actions.execute).not.toHaveBeenCalled();
  });

  it("marks destructive inputs and offers only the page without an action path", () => {
    const html = render(h(AskReview, { ...base, state: "open",
      proposal: { action: "node.user.invite", node: primary.id, inputs: { role: "admin" } } }));
    expect(html).toContain('data-risk="danger"');
    expect(html).toContain("Destructive: it cannot be taken back");
    expect(html).toContain("Open on the page");
    expect(html).not.toContain("ask-review-open");
  });

  it("renders an unknown, stale or done proposal without a card", () => {
    expect(render(h(AskReview, { ...base, state: "open", actions, proposal: { action: "node.wipe", node: primary.id, inputs: {} } })))
      .toContain("This change cannot be prepared here.");
    const stale = render(h(AskReview, { ...base, state: "stale", actions, proposal: { action: "forge.on", node: primary.id, inputs: {} } }));
    expect(stale).toContain("Ask again to prepare a new one.");
    expect(stale).not.toContain("ask-review-open");
    expect(render(h(AskReview, { ...base, state: "done", outcome: "Result on Primary: done.", actions,
      proposal: { action: "forge.on", node: primary.id, inputs: {} } }))).toContain("Result on Primary: done.");
  });
});

describe("Box strings and header (18.1)", () => {
  it("has every admin.ask key in English, rendered right-to-left in Arabic and Urdu", () => {
    const keys = Object.keys(english).filter(key => key.startsWith("admin.ask."));
    expect(keys.length).toBeGreaterThanOrEqual(49);
    expect(askText("ar").attributes).toEqual({ lang: "ar", dir: "rtl" });
    expect(askText("ur").attributes).toEqual({ lang: "ur", dir: "rtl" });
    expect(askText("ar").t("admin.ask.title")).toBe("اسأل Ragon");
    expect(render(h("p", null, isolate(t("admin.ask.review.target", { node: mark }), "Node <1>"))))
      .toBe("<p>Target: <bdi>Node &lt;1&gt;</bdi></p>");
    expect(shortcutKeys("MacIntel")).toBe("Option+Shift+A");
    expect(shortcutKeys("Win32")).toBe("Alt+Shift+A");
  });

  it("puts a labelled Ask Ragon button in the header when an answering path is wired, and none otherwise", () => {
    const transport = mockPrimary();
    const html = render(h(AdminLayout, { session: admin, transport, modes: null, phone: false }));
    expect(html).toContain('data-testid="ask-open"');
    expect(html).toContain('aria-keyshortcuts="Alt+Shift+A"');
    expect(html).toContain(">Ask Ragon</button>");
    const live = { ...transport, preview: undefined };
    expect(render(h(AdminLayout, { session: admin, transport: live, modes: null, phone: false }))).not.toContain("ask-open");
  });

  it("answers every reply kind from the preview fixture without a model", async () => {
    const answer = previewAnswer(mockPrimary(), 0);
    const signal = new AbortController().signal;
    const kinds = await Promise.all(["Why is it red?", "Where is the invite role?", "Invite a user", "Which node?", "Run a shell command"]
      .map(question => answer.ask(question, { ...context, history: [] }, signal).then(reply => reply.kind)));
    expect(kinds).toEqual(["answer", "destination", "proposal", "question", "refusal"]);
  });
});

describe("The sample action path mirrors the primary's ticket rules", () => {
  it("binds the ticket to the reviewed request, requires the typed phrase and records the words", async () => {
    const transport = mockPrimary();
    const primary = transport.nodes[0];
    const audit: PreviewAudit[] = [];
    const actions = previewActions(transport, audit);
    const proposal = { action: "node.user.invite", node: primary.id, inputs: { role: "user" } };
    expect(await actions.review({ ...proposal, action: "node.wipe" }, "Wipe this node")).toEqual({ refused: "action" });
    const ticket = await actions.review(proposal, "Invite a regular user");
    if ("refused" in ticket) throw new Error("refused");
    expect(ticket).toMatchObject({ target: { id: primary.id, name: primary.name }, risk: "change", confirm: { phrase: primary.name } });
    await expect(actions.execute({ ...proposal, inputs: { role: "admin" } }, ticket, primary.name)).rejects.toThrow("ask_mismatch");
    await expect(actions.execute(proposal, ticket, "Member")).rejects.toThrow("ask_confirm");
    expect(audit).toEqual([]);
    expect(await actions.execute(proposal, ticket, primary.name)).toMatchObject({ once: { "Invite link": "sample-invite-value" } });
    expect(audit).toEqual([{ action: "node.user.invite", node: primary.id, words: "Invite a regular user", origin: "ask" }]);
    await expect(actions.execute(proposal, ticket, primary.name)).rejects.toThrow("ask_mismatch");
  });
});

describe("answer route adapter (rel11-ask-ref POST /api/admin/ask)", () => {
  const ctx: AskContext = { ...context, history: [] };
  it("sends ids only, one line, with a fresh nonce, and clears the server copy", async () => {
    const sent: Record<string, unknown>[] = [];
    const port = createAskAnswerPort(async message => {
      sent.push(message);
      return { status: 200, body: { state: "answer", text: "Fine.", citations: [] } };
    }, () => "nonce-1");
    const reply = await port.ask("- why\nis it red?", { ...ctx, field: "node.user.invite.role" }, new AbortController().signal);
    expect(reply).toEqual({ kind: "answer", text: "Fine.", evidence: undefined });
    expect(sent[0]).toEqual({ type: "admin/ask", node: "primary", page: "accounts", control: "node.user.invite.role",
      question: "why is it red?", nonce: "nonce-1" });
    await port.clear!();
    expect(sent[1]).toEqual({ type: "admin/askClear" });
    expect(routeQuestion("--  a  b ")).toBe("a b");
    expect(nonce()).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
  });
  it("maps every reply state and refuses anything malformed", () => {
    expect(askReply(200, { state: "answer", text: "x", withheld: "secret" }, ctx)).toEqual({ kind: "answer", text: "", withheld: true });
    expect(askReply(200, { state: "answer", text: "See", citations: [{ id: "fact.dashboard.problems", observedAt: "2026-12-16T08:30:00Z" },
      { id: "<img>" }] }, ctx)).toEqual({ kind: "answer", text: "See",
      evidence: [{ area: "dashboard", node: "primary", control: "fact.dashboard.problems", observedAt: "2026-12-16T08:30:00Z" }] });
    expect(askReply(200, { state: "answer", text: "Here", destination: { node: "second", page: "accounts", control: "node.user.invite.role" } }, ctx))
      .toEqual({ kind: "destination", text: "Here", target: { area: "accounts", node: "second", control: "node.user.invite.role" } });
    expect(askReply(200, { state: "answer", text: "", destination: { page: "constructor" } }, ctx)).toMatchObject({ kind: "refusal" });
    expect(askReply(200, { state: "answer", text: "", destination: { page: "accounts", control: "a b" } }, ctx))
      .toMatchObject({ kind: "destination", target: { control: undefined } });
    expect(askReply(200, { state: "answer", text: "Ready", proposal: { action: "forge.on", node: "primary", inputs: {} } }, ctx))
      .toEqual({ kind: "proposal", text: "Ready", proposal: { action: "forge.on", node: "primary", inputs: {} } });
    expect(askReply(200, { state: "answer", text: "", proposal: { action: "rm -rf /" } }, ctx)).toMatchObject({ kind: "refusal" });
    expect(askReply(200, { state: "answer", text: "", question: "Which node?" }, ctx)).toEqual({ kind: "question", text: "Which node?" });
    expect(askReply(503, { state: "busy", retryAfter: 10 }, ctx)).toEqual({ kind: "busy", retryAfterMs: 10_000 });
    expect(askReply(503, { state: "down" }, ctx)).toEqual({ kind: "down" });
    expect(askReply(429, { state: "throttled", reason: "rate", retryAfter: 7 }, ctx)).toEqual({ kind: "throttled", retryAfterMs: 7000 });
    expect(askReply(413, { state: "refused", reason: "tooLong", limit: 2048 }, ctx)).toEqual({ kind: "tooLong", limit: 2048 });
    expect(askReply(400, { state: "refused", reason: "secret" }, ctx)).toEqual({ kind: "refusal", text: "" });
    expect(askReply(200, "<html>", ctx)).toEqual({ kind: "refusal", text: "" });
  });
  it("a withheld reply is marked withheld in the session", async () => {
    const session = new AskSession({ ask: async () => ({ kind: "answer", text: "", withheld: true }) });
    session.send("anything", context); await session.idle();
    expect(session.snapshot().turns[0].withheld).toBe(true);
  });
});
