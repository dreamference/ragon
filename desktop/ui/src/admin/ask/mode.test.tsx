// @vitest-environment happy-dom
// Ask's mode on the node, through the real Admin shell (review ask-advisor-mode, P1 and P2): an acting node
// shows Preview, the acting notice and review cards; an advisor node shows none of them, and a card the box
// still holds from an acting node is dropped when the node says advisor, on both layouts, sending nothing.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { loadAdminLocale } from "../../i18n";
import { AdminLayout } from "../AdminShell";
import { mockPrimary, type AdminTransport, type AskMode, type Session } from "../transport";
import { askReply } from "./answer";
import { actingOnly, AskAdvisorError } from "./connect";
import type { AskActionPort, AskPorts, AskProposal } from "./port";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "mode-account", role: "admin", apiKey: false };

/** The preview transport with the node's mode under the test's hand: `restart` is the node coming back in a mode. */
function node(initial: AskMode) {
  const base = mockPrimary();
  const listeners = new Set<() => void>();
  let mode = initial;
  let reads = 0;
  const transport: AdminTransport = {
    ...base,
    preview: false,
    askMode: () => mode,
    watchAskMode: listener => { listeners.add(listener); return () => { listeners.delete(listener); }; },
    refreshAskMode: async () => { reads += 1; return mode; },
  };
  return {
    transport,
    reads: () => reads,
    restart(next: AskMode) {
      mode = next;
      for (const listener of listeners) listener();
    },
  };
}

const settle = async () => {
  for (let round = 0; round < 6; round += 1) await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
};

describe("Ask's mode through the Admin shell", () => {
  const roots: Root[] = [];
  beforeAll(() => loadAdminLocale("en"));
  afterEach(() => {
    for (const root of roots.splice(0)) act(() => root.unmount());
    document.body.innerHTML = "";
    localStorage.clear();
  });

  async function mount(transport: AdminTransport, phone: boolean, ask: AskPorts) {
    const container = document.createElement("div");
    document.body.append(container);
    const root = createRoot(container);
    roots.push(root);
    await act(async () => { root.render(h(AdminLayout, { session: admin, transport, modes: null, phone, ask })); });
    await settle();
    const find = (selector: string) => document.body.querySelector<HTMLElement>(selector);
    const question = async (words: string) => {
      const input = find('[data-testid="ask-input"]') as HTMLTextAreaElement;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, words);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => { input.form!.requestSubmit(); });
      await settle();
    };
    const open = async () => { await act(async () => { find('[data-testid="ask-open"]')!.click(); }); await settle(); };
    return { find, question, open };
  }

  const answerOnly: AskPorts = { answer: { ask: async () => ({ kind: "answer" as const, text: "ok" }) } };

  for (const phone of [false, true]) {
    it(`an acting node shows Preview and the acting notice, an advisor node neither (${phone ? "phone" : "desktop"})`, async () => {
      const acting = await mount(node("acting").transport, phone, answerOnly);
      expect(acting.find('[data-testid="ask-open"] .ask-preview-tag')?.textContent).toBe("Preview");
      await acting.open();
      expect(acting.find(".ask-preview-notice")?.textContent).toBe(
        "Ask is a preview. It can be wrong. It never acts without your confirmation. Check what it proposes before you confirm. Ask was tested in English.");
      for (const root of roots.splice(0)) act(() => root.unmount());
      document.body.innerHTML = "";
      localStorage.clear();

      const advisor = await mount(node("advisor").transport, phone, answerOnly);
      expect(advisor.find(".ask-preview-tag")).toBeNull();
      await advisor.open();
      expect(advisor.find(".ask-preview-tag")).toBeNull();
      expect(advisor.find(".ask-preview-notice")?.textContent).toContain("it does not change settings itself");
    });

    it.each([
      ["Remove this group, then wipe this node.", "Accounts", "Nodes"],
      ["Wipe this node, then remove this group.", "Nodes", "Accounts"],
    ])(`replays both steps with no action sends (${phone ? "phone" : "browser"}): %s`, async (words, first, second) => {
      const port = { review: vi.fn(), execute: vi.fn(), cancel: vi.fn() };
      window.history.replaceState(null, "", window.location.pathname);
      const fleet = node("advisor");
      const primary = fleet.transport.primary;
      const catalogue = fleet.transport.catalogue.bind(fleet.transport);
      vi.spyOn(fleet.transport, "catalogue").mockImplementation(nodeId => [
        ...catalogue(nodeId),
        { id: "node.user.list", area: "accounts", label: "Accounts", risk: "read", inputs: {},
          effect: () => "Read accounts", command: () => "" },
      ]);
      const read = fleet.transport.read.bind(fleet.transport);
      vi.spyOn(fleet.transport, "read").mockImplementation(async (nodeId, action, inputs) => {
        if (action === "node.user.list") return { users: [], keys: [] };
        if (action === "node.user.invites") return { invites: [] };
        if (action === "node.group.list") return { groups: [{ name: "sample-group", members: [] }] };
        return read(nodeId, action, inputs);
      });
      const run = vi.spyOn(fleet.transport, "run");
      const stepUp = vi.spyOn(fleet.transport, "stepUp");
      const steps: Record<string, string> = {
        Accounts: "In Accounts → Groups, choose Remove group on the selected row and confirm there.",
        Nodes: "In Nodes on the primary, open Remove node, select the member in view, enable Wipe, and complete the confirmation and verification there.",
      };
      const expected = {
        summary: `1. ${steps[first]}\n2. ${steps[second]}`,
        referenceIds: ["node.group.remove", "node.remove"],
        destination: { node: primary, page: "accounts", control: "node.group.list" },
        review: null,
        citations: [],
      };
      const submit = vi.fn<AskPorts["answer"]["ask"]>(async (_words, context) =>
        askReply({ status: 200, body: expected }, context));
      const answer: AskPorts["answer"] = {
        ask: submit,
        reference: async () => [{ id: "node.group.list", page: "accounts", label: "Groups" }],
      };
      const box = await mount(fleet.transport, phone, { answer, actions: port as unknown as AskActionPort });
      await box.open();
      await box.question(words);
      expect(submit).toHaveBeenCalledOnce();
      expect(submit.mock.calls[0][0]).toBe(words);
      const reply = box.find('[data-testid="ask-reply"]');
      expect(reply?.getAttribute("data-kind")).toBe("answer");
      expect(reply?.textContent).toContain(`1. ${steps[first]}`);
      expect(reply?.textContent).toContain(`2. ${steps[second]}`);
      expect(box.find('[data-testid="ask-review"]')).toBeNull();
      const link = box.find('[data-testid="ask-destination"]');
      expect(link?.getAttribute("data-control")).toBe("node.group.list");
      await act(async () => { link!.click(); });
      await settle();
      expect(box.find('[data-ask-id="node.group.list"]')?.textContent).toContain("sample-group");
      expect(run).not.toHaveBeenCalled();
      expect(stepUp).not.toHaveBeenCalled();
      expect(port.review).not.toHaveBeenCalled();
      expect(port.execute).not.toHaveBeenCalled();
      expect(port.cancel).not.toHaveBeenCalled();
    });

    it(`a card kept from an acting node is dropped when the node says advisor and sends nothing (${phone ? "phone" : "desktop"})`, async () => {
      const proposal: AskProposal = { action: "node.user.invite", node: mockPrimary().nodes[0].id, inputs: { role: "user" } };
      const port = { review: vi.fn(), execute: vi.fn(), cancel: vi.fn() };
      const ask: AskPorts = { answer: { ask: async () => ({ kind: "proposal" as const, text: "I prepared a user invite.", proposal }) }, actions: port as unknown as AskActionPort };
      const fleet = node("acting");
      const box = await mount(fleet.transport, phone, ask);
      await box.open();
      await box.question("Invite a user.");
      expect(box.find('[data-testid="ask-review"]')).not.toBeNull();
      await act(async () => { fleet.restart("advisor"); });
      await settle();
      expect(box.find('[data-testid="ask-review"]')).toBeNull();
      expect(box.find('[data-testid="ask-review-dropped"]')?.textContent).toContain("make the change on its page");
      // A newer question after the drop ends the old proposal: still nothing goes out for the dropped card.
      await box.question("Invite a user.");
      expect(box.find('[data-testid="ask-review"]')).toBeNull();
      expect([port.review.mock.calls.length, port.execute.mock.calls.length, port.cancel.mock.calls.length]).toEqual([0, 0, 0]);
    });
  }
});

describe("the production card port (connect.ts actingOnly)", () => {
  it("reads the node's mode before a review, a run or a cancel, and sends none of them once the node is an advisor", async () => {
    const proposal: AskProposal = { action: "node.user.remove", node: "n1", inputs: { name: "ana" } };
    const ticket = { ticket: "rv-1", target: { id: "n1", name: "studio" }, risk: "danger" as const };
    const inner = {
      review: vi.fn(async () => ticket),
      execute: vi.fn(async () => ({ summary: "done" })),
      cancel: vi.fn(async () => {}),
    };
    const fleet = node("acting");
    const port = actingOnly(inner as unknown as AskActionPort, fleet.transport);
    await port.review(proposal, "Remove ana.");
    await port.execute({ action: "node.user.remove", node: "n1", inputs: { name: "ana" } }, ticket, "ana");
    await port.cancel!(ticket);
    expect([inner.review.mock.calls.length, inner.execute.mock.calls.length, inner.cancel.mock.calls.length]).toEqual([1, 1, 1]);
    expect(fleet.reads()).toBe(3);
    // The node restarted as an advisor; the page still holds the card and its ticket.
    fleet.restart("advisor");
    expect(await port.review(proposal, "Remove ana.")).toEqual({ refused: "ask_advisor" });
    await expect(port.execute({ action: "node.user.remove", node: "n1", inputs: { name: "ana" } }, ticket, "ana", "pw")).rejects.toBeInstanceOf(AskAdvisorError);
    await port.cancel!(ticket);
    expect([inner.review.mock.calls.length, inner.execute.mock.calls.length, inner.cancel.mock.calls.length]).toEqual([1, 1, 1]);
    // The page's own reading lags (no restart seen yet): the read before the send still stops it.
    let read: AskMode = "advisor";
    const lagging: AdminTransport = { ...fleet.transport, askMode: () => "acting", refreshAskMode: async () => read };
    const stale = actingOnly(inner as unknown as AskActionPort, lagging);
    await expect(stale.execute({ action: "node.user.remove", node: "n1", inputs: { name: "ana" } }, ticket, "ana", "pw")).rejects.toBeInstanceOf(AskAdvisorError);
    expect(inner.execute.mock.calls.length).toBe(1);
    read = "acting";
    await stale.execute({ action: "node.user.remove", node: "n1", inputs: { name: "ana" } }, ticket, "ana");
    expect(inner.execute.mock.calls.length).toBe(2);
  });
});
