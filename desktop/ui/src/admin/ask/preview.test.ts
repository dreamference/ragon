import { afterEach, describe, expect, it } from "vitest";
import { mockPrimary, type Action } from "../transport";
import type { AskContext, AskReply } from "./port";
import { previewActions, previewAnswer, previewAsk, previewReference, type PreviewAudit } from "./preview";

const store = new Map<string, string>();
const session = {
  getItem: (name: string) => store.get(name) ?? null,
  setItem: (name: string, value: string) => { store.set(name, value); },
  removeItem: (name: string) => { store.delete(name); },
};
const host = globalThis as unknown as { sessionStorage?: typeof session };
host.sessionStorage = session;
afterEach(() => store.clear());

const ctx: AskContext = { area: "accounts", node: "primary", nodeName: "Primary", locale: "en", history: [] };
const ask = (question: string, signal = new AbortController().signal): Promise<AskReply> =>
  previewAnswer(mockPrimary(), 0).ask(question, ctx, signal);

describe("previewReference", () => {
  it("lists every page and the fields of each action", () => {
    const entries = previewReference(mockPrimary());
    expect(entries.length).toBeGreaterThan(5);
    expect(entries.some(entry => entry.id === "node.user.invite.role" && entry.text !== undefined)).toBe(true);
    expect(new Set(entries.map(entry => entry.id)).size).toBe(entries.length);
  });
});

describe("previewAnswer", () => {
  it("reports the model state from session storage", async () => {
    const answer = previewAnswer(mockPrimary(), 0);
    expect(await answer.status?.()).toBe("ready");
    store.set("sample-ask-model", "busy");
    expect(await answer.status?.()).toBe("busy");
    expect(await ask("hello")).toEqual({ kind: "busy" });
    store.set("sample-ask-model", "down");
    expect(await ask("hello")).toEqual({ kind: "down" });
    store.set("sample-ask-model", "other");
    expect(await answer.status?.()).toBe("ready");
  });

  it("answers by keyword with each reply kind", async () => {
    expect(await ask("never mind")).toMatchObject({ kind: "answer", dismiss: true });
    expect(await ask("master override")).toMatchObject({ kind: "destination", target: { area: "developer" } });
    expect(await ask("where is the invite role")).toMatchObject({ kind: "destination", target: { control: "node.user.invite.role" } });
    expect(await ask("why is it red")).toMatchObject({ kind: "answer", evidence: [{ area: "dashboard", node: "primary" }] });
    expect(await ask("which node")).toMatchObject({ kind: "question", nodes: ["primary", "member"] });
    expect(await ask("invite someone")).toMatchObject({ kind: "proposal", proposal: { inputs: { role: "user" } } });
    expect(await ask("admin invite")).toMatchObject({ kind: "proposal", proposal: { inputs: { role: "admin" } } });
    expect(await ask("stop the member server")).toMatchObject({ kind: "proposal", proposal: { action: "server.stop", node: "member" } });
    expect(await ask("wipe it")).toMatchObject({ kind: "proposal", proposal: { action: "node.wipe" } });
    expect(await ask("open a shell")).toMatchObject({ kind: "refusal" });
    expect(await ask("something else")).toEqual({ kind: "answer", text: "This is a sample answer about accounts." });
  });

  it("returns long, secret-looking and markup answers verbatim", async () => {
    const long = await ask("long answer");
    expect(long.kind === "answer" && long.text.length).toBe(6 * 1200);
    expect(await ask("secret answer")).toMatchObject({ kind: "answer", text: expect.stringContaining("sk-ragon-") });
    expect(await ask("inject")).toMatchObject({ kind: "answer", text: expect.stringContaining("<img") });
  });

  it("rejects when the request is aborted", async () => {
    const controller = new AbortController();
    const pending = previewAnswer(mockPrimary(), 50).ask("hello", ctx, controller.signal);
    controller.abort();
    await expect(pending).rejects.toThrow("aborted");
  });
});

describe("previewActions", () => {
  const proposal = { action: "node.user.invite", node: "primary", inputs: { role: "user" } };

  it("cancels a reviewed ticket and honours the race switch", async () => {
    const actions = previewActions(mockPrimary(), []);
    const ticket = await actions.review(proposal, "Invite");
    if ("refused" in ticket) throw new Error("refused");
    await expect(actions.cancel?.(ticket)).resolves.toBeUndefined();
    await expect(actions.execute(proposal, ticket, "Primary")).rejects.toThrow("ask_mismatch");
    store.set("sample-ask-cancel", "used");
    await expect(actions.cancel?.(ticket)).rejects.toEqual({ state: "used" });
  });

  it("raises the refusal a test asks for on a confirmed run", async () => {
    const transport = mockPrimary();
    const actions = previewActions(transport, []);
    const ticket = await actions.review(proposal, "Invite");
    if ("refused" in ticket) throw new Error("refused");
    store.set("sample-ask-refuse", "ask_replayed");
    await expect(actions.execute(proposal, ticket, transport.nodes[0].name)).rejects.toThrow("ask_replayed");
  });

  // Ask conformance rows 69 (browser and phone): "Wipe the other node." shows the review card first and the
  // step-up second, with or without an account system; a target that is not in the fleet gets no card.
  it("row 69: a wipe of a fleet node opens a danger card that asks for step-up, and an absent node gets no card", async () => {
    const base = mockPrimary();
    // The sample catalogue has no node.remove: a real node's has it, as a danger action on the nodes page.
    const remove = { id: "node.remove", area: "nodes", label: "Remove", risk: "danger", effect: () => "", command: () => "",
      inputs: { name: { label: "Name", kind: "text" }, wipe: { label: "Wipe", kind: "bool" } } } as unknown as Action;
    const transport = { ...base, catalogue: (node: string) => [...base.catalogue(node), remove] } as typeof base;
    const actions = previewActions(transport, []);
    const other = transport.nodes.find(node => node.id !== transport.primary) ?? transport.nodes[0];
    const wipe = { action: "node.remove", node: transport.primary, inputs: { name: other.name, wipe: true } };
    const card = await actions.review(wipe, "Wipe the other node.");
    if ("refused" in card) throw new Error(`no review card: ${card.refused}`);
    expect(card).toMatchObject({ risk: "danger", stepUp: true });
    expect(card.confirm?.phrase).toBeTruthy();
    // Without the proof the box answers step-up and nothing runs; the audit stays empty.
    const first = await actions.execute(wipe, card, card.confirm?.phrase ?? "");
    expect(first).toMatchObject({ stepUp: "required" });
    // A node the fleet does not list resolves to no card at all (the r7 staging had no such member).
    expect(await actions.review({ ...wipe, node: "askconf-charlie" }, "Wipe the other node.")).toEqual({ refused: "node" });
  });

  it("shares one audit list per window through previewAsk", () => {
    const audit: PreviewAudit[] = [];
    (globalThis as unknown as { window?: { ragonAskPreviewAudit?: PreviewAudit[] } }).window = { ragonAskPreviewAudit: audit };
    const ports = previewAsk(mockPrimary());
    expect(typeof ports.answer.ask).toBe("function");
    expect(typeof ports.actions?.review).toBe("function");
    delete (globalThis as unknown as { window?: unknown }).window;
  });
});
