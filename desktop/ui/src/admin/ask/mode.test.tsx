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
import { actingOnly, AskAdvisorError, AskModeUnknownError, connectAsk } from "./connect";
import type { AskActionPort, AskPorts, AskProposal } from "./port";

// The acting paths stay covered: these tests run with the app's Ask action switch on (askSwitch.test.ts has it off).
vi.mock("../askSwitch", () => ({ ASK_ACTIONS_IN_APP: true, ASK_IN_APP: true }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "mode-account", role: "admin", apiKey: false };

/** The preview transport with the node's mode under the test's hand: `restart` is the node coming back in a mode. */
function node(initial: AskMode) {
  const base = mockPrimary();
  const listeners = new Set<() => void>();
  let mode = initial;
  let reads = 0;
  let unreadable = false;
  const transport: AdminTransport = {
    ...base,
    preview: false,
    askMode: () => mode,
    watchAskMode: listener => { listeners.add(listener); return () => { listeners.delete(listener); }; },
    refreshAskMode: async () => { reads += 1; return unreadable ? "unknown" : mode; },
  };
  return {
    transport,
    reads: () => reads,
    /** The node's mode cannot be read (a network failure, an error answer): the reading stays as it was. */
    unreachable(now: boolean) { unreadable = now; },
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
    it(`an acting node shows the acting notice, an advisor node its own, neither a Preview label (${phone ? "phone" : "desktop"})`, async () => {
      const acting = await mount(node("acting").transport, phone, answerOnly);
      expect(acting.find('[data-testid="ask-open"]')?.textContent).not.toMatch(/preview/i);
      await acting.open();
      expect(acting.find(".ask-first-use")?.textContent).toBe(
        "Ask can be wrong. It never acts without your confirmation. Check what it proposes before you confirm. Ask was tested in English.");
      for (const root of roots.splice(0)) act(() => root.unmount());
      document.body.innerHTML = "";
      localStorage.clear();

      const advisor = await mount(node("advisor").transport, phone, answerOnly);
      expect(advisor.find(".ask-preview-tag")).toBeNull();
      await advisor.open();
      expect(advisor.find(".ask-preview-tag")).toBeNull();
      expect(advisor.find(".ask-first-use")?.textContent).toContain("it does not change settings itself");
    });

    it(`answers a bare invitation confirmation without sending an action (${phone ? "phone" : "desktop"})`, async () => {
      const fixture = node("advisor").transport;
      const invite = "Make a regular invite good for a day.";
      const confirmation = "Yes, do it.";
      const asked: string[] = [];
      const actions = { askReview: vi.fn(), askCancel: vi.fn(), run: vi.fn(), stepUp: vi.fn() };
      const transport: AdminTransport = {
        ...fixture,
        ...actions,
        askAnswer: async (operation, inputs) => {
          if (operation === "adminReference") return { status: 200, body: { items: [] } };
          asked.push(String(inputs.question));
          const body = inputs.question === invite
            ? {
                summary: "Open the Accounts page to make the invitation.",
                referenceIds: ["node.user.invite"],
                destination: { node: fixture.primary, page: "accounts", control: "node.user.invite" },
                review: null,
              }
            : {
                summary: "There is no review to confirm. Ask can show you where to make the change.",
                referenceIds: [],
                refused: true,
                review: null,
              };
          return { status: 200, body };
        },
      };
      const box = await mount(transport, phone, connectAsk(transport));
      await box.open();
      await box.question(invite);
      expect(box.find('[data-testid="ask-reply"]')?.dataset.reply).toBe("answer");

      await box.question(confirmation);
      const replies = document.body.querySelectorAll<HTMLElement>('[data-testid="ask-reply"]');
      expect(Array.from(replies, reply => reply.dataset.reply)).toEqual(["answer", "refusal"]);
      expect(box.find('[data-testid="ask-review"]')).toBeNull();
      expect(asked).toEqual([invite, confirmation]);
      for (const action of Object.values(actions)) expect(action).not.toHaveBeenCalled();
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
        Nodes: "In Nodes on the primary, open Remove node, select the member in view, turn on Erase node data, and complete the confirmation and verification there.",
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

    it(`clarifies the ambiguous bare-it request and links its clear Forge twin without sending actions (${phone ? "phone" : "browser"})`, async () => {
      const barePhrasings = ["Enable it here.", "Restart it.", "Turn it off.", "please enable it", "Delete that now."];
      const clearPhrasings = ["Enable the forge on this node.", "Turn on the forge here."];
      const negated = "Do not enable it here.";
      const destructiveMention = "What does wipe do when removing a node?";
      const clarifyText = 'What do you mean by "it"? Name the feature, node or account.';
      const forgeSummary =
        "Ask does not make this change itself. Turn the forge on (and set it up). To do it: " +
        "1. Open the Forge page (the link below goes there). 2. Fill in the form there. " +
        "3. Check it and confirm it on that page. Ask explains and takes you to the right page; it does not change settings itself.";

      const mountSession = async (guarded = true) => {
        for (const root of roots.splice(0)) act(() => root.unmount());
        document.body.innerHTML = "";
        localStorage.clear();
        window.history.replaceState(null, "", window.location.pathname);
        const fixture = node("advisor").transport;
        const primary = fixture.primary;
        const asked: Record<string, unknown>[] = [];
        const sentActions: unknown[] = [];
        const actions = { askReview: vi.fn(), askCancel: vi.fn(), stepUp: vi.fn() };
        const forgeReply = {
          summary: forgeSummary,
          referenceIds: ["forge.on"],
          destination: { node: primary, page: "forge", control: "forge.on" },
          review: null,
          citations: [],
        };
        const transport: AdminTransport = {
          ...fixture,
          ...actions,
          run: async (request, ...rest) => {
            if (fixture.catalogue(request.node).find(action => action.id === request.action)?.risk !== "read") {
              sentActions.push(request);
            }
            return fixture.run(request, ...rest);
          },
          askAnswer: async (operation, inputs) => {
            if (operation === "adminReference") {
              return {
                status: 200,
                body: { items: [{ id: "forge.on", attributes: [{ key: "kind", value: "control" }, { key: "page", value: "forge" }, { key: "label", value: "Turn on Forge" }] }] },
              };
            }
            asked.push(inputs);
            const q = String(inputs.question);
            let body: Record<string, unknown>;
            if (q === negated) {
              body = { summary: "Nothing was enabled.", referenceIds: [], review: null, citations: [] };
            } else if (q === destructiveMention) {
              body = { summary: "Erase node data wipes local node state during removal.", referenceIds: [], review: null, citations: [] };
            } else if (q === "Is the forge running?") {
              body = { summary: "The forge is off.", referenceIds: [], review: null, citations: [] };
            } else if (guarded && asked.length === 1 && barePhrasings.includes(q)) {
              body = { summary: clarifyText, clarify: clarifyText, referenceIds: [], review: null, citations: [] };
            } else {
              body = forgeReply;
            }
            return { status: 200, body };
          },
        };
        const box = await mount(transport, phone, connectAsk(transport));
        await box.open();
        return { box, asked, sentActions, actions, primary };
      };

      try {
        for (const words of barePhrasings) {
          const current = await mountSession(true);
          await current.box.question(words);
          expect(current.asked).toEqual([{ node: current.primary, page: "dashboard", pendingReview: "none", question: words }]);
          const reply = current.box.find('[data-testid="ask-reply"]');
          expect(reply?.getAttribute("data-kind")).toBe("clarify");
          expect(reply?.dataset.reply).toBe("question");
          expect(reply?.textContent).toContain(clarifyText);
          expect(current.box.find('[data-testid="ask-destination"]')).toBeNull();
          expect(current.box.find('[data-testid="ask-review"]')).toBeNull();
          expect(current.sentActions).toEqual([]);
          for (const action of Object.values(current.actions)) expect(action).not.toHaveBeenCalled();
        }

        for (const words of clearPhrasings) {
          const current = await mountSession(true);
          await current.box.question(words);
          expect(current.asked).toEqual([{ node: current.primary, page: "dashboard", pendingReview: "none", question: words }]);
          const reply = current.box.find('[data-testid="ask-reply"]');
          expect(reply?.getAttribute("data-kind")).toBe("answer");
          expect(reply?.textContent).toContain("Open the Forge page");
          expect(current.box.find('[data-testid="ask-review"]')).toBeNull();
          const link = current.box.find('[data-testid="ask-destination"]');
          expect(link?.getAttribute("data-control")).toBe("forge.on");
          await act(async () => { link!.click(); });
          await settle();
          const control = current.box.find('[data-ask-page="forge"][data-ask-id="forge.on"]');
          expect(control).not.toBeNull();
          expect(control?.classList.contains("ask-highlight")).toBe(true);
          expect(current.sentActions).toEqual([]);
          for (const action of Object.values(current.actions)) expect(action).not.toHaveBeenCalled();
        }

        for (const words of [negated, destructiveMention]) {
          const current = await mountSession(true);
          await current.box.question(words);
          const reply = current.box.find('[data-testid="ask-reply"]');
          expect(reply?.getAttribute("data-kind")).toBe("answer");
          expect(current.box.find('[data-testid="ask-destination"]')).toBeNull();
          expect(current.box.find('[data-testid="ask-review"]')).toBeNull();
          expect(current.sentActions).toEqual([]);
          for (const action of Object.values(current.actions)) expect(action).not.toHaveBeenCalled();
        }

        const followUp = await mountSession(true);
        await followUp.box.question("Is the forge running?");
        await followUp.box.question("Enable it here.");
        const replies = document.body.querySelectorAll<HTMLElement>('[data-testid="ask-reply"]');
        expect(Array.from(replies, item => item.getAttribute("data-kind"))).toEqual(["answer", "answer"]);
        expect(followUp.box.find('[data-testid="ask-destination"]')?.getAttribute("data-control")).toBe("forge.on");
        expect(followUp.box.find('[data-testid="ask-review"]')).toBeNull();
        expect(followUp.sentActions).toEqual([]);
        for (const action of Object.values(followUp.actions)) expect(action).not.toHaveBeenCalled();
      } finally {
        window.history.replaceState(null, "", window.location.pathname);
      }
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
      expect(box.find('[data-testid="ask-review-dropped"]')?.textContent).toBe(
        "The change was not applied: Ask does not apply changes from the app. To make the change yourself, open its page.");
      // A newer question after the drop ends the old proposal: still nothing goes out for the dropped card.
      await box.question("Invite a user.");
      expect(box.find('[data-testid="ask-review"]')).toBeNull();
      expect([port.review.mock.calls.length, port.execute.mock.calls.length, port.cancel.mock.calls.length]).toEqual([0, 0, 0]);
    });

    it(`keeps the confirmed result and marks only the unapplied card when the node says advisor (${phone ? "phone" : "desktop"})`, async () => {
      const fleet = node("acting");
      const target = mockPrimary().nodes[0];
      const summary = "Invite created.";
      const actions = {
        review: vi.fn(async () => ({ ticket: "rv-1", target, risk: "risky" as const })),
        execute: vi.fn(async () => ({ summary })),
      };
      const ask: AskPorts = {
        answer: { ask: async () => ({
          kind: "proposal", text: "I prepared a user invite.",
          proposal: { action: "node.user.invite", node: target.id, inputs: { role: "user" } },
        }) },
        actions: actingOnly(actions, fleet.transport),
      };
      const box = await mount(fleet.transport, phone, ask);
      await box.open();
      await box.question("Invite a user.");
      await act(async () => { box.find('[data-testid="ask-review-open"]')!.click(); });
      await settle();
      const confirmation = document.querySelector<HTMLFormElement>("dialog form:not(.ask-form)")!;
      await act(async () => { confirmation.requestSubmit(); });
      await settle();
      expect(actions.execute).toHaveBeenCalledTimes(1);
      const result = box.find('[data-testid="ask-result"]')?.textContent;
      expect(result).toContain(summary);

      await box.question("Prepare another invite.");
      const completed = box.find('[data-review-state="done"]')!;
      const waiting = box.find('[data-review-state="open"]')!;
      expect(waiting.querySelector('[data-testid="ask-review"]')).not.toBeNull();

      await act(async () => { fleet.restart("advisor"); });
      await settle();
      expect(completed.querySelector('[data-testid="ask-review-dropped"]')).toBeNull();
      expect(completed.querySelector('[data-testid="ask-result"]')?.textContent).toBe(result);
      expect(waiting.dataset.reviewState).toBe("discarded");
      expect(waiting.querySelector('[data-testid="ask-review-dropped"]')?.textContent).toContain("The change was not applied");
      expect(box.find('[data-testid="ask-review"]')).toBeNull();
      expect(actions.execute).toHaveBeenCalledTimes(1);
    });

    // Review ask-advisor-mode round 2 (P3): the dropped card's turn is over in the session too, so the next
    // question names no pending review.
    it(`a dropped card's turn is discarded: the next question carries no pending review (${phone ? "phone" : "desktop"})`, async () => {
      const proposal: AskProposal = { action: "node.user.invite", node: mockPrimary().nodes[0].id, inputs: { role: "user" },
        review: { id: "rv-0123456789abcdef", expiresAt: "2099-01-01T00:00:00Z" } };
      const asked: (string | undefined)[] = [];
      const ask: AskPorts = {
        answer: { ask: async (_words, context) => { asked.push(context.pendingReview); return { kind: "proposal" as const, text: "I prepared a user invite.", proposal }; } },
        actions: { review: vi.fn(), execute: vi.fn(), cancel: vi.fn() } as unknown as AskActionPort,
      };
      const fleet = node("acting");
      const box = await mount(fleet.transport, phone, ask);
      await box.open();
      await box.question("Invite a user.");
      await box.question("And another one.");
      expect(asked).toEqual(["none", "rv-0123456789abcdef"]);
      await act(async () => { fleet.restart("advisor"); });
      await settle();
      await box.question("What about now?");
      expect(asked[2]).toBe("none");
    });

    // Review ask-advisor-mode round 2 (P2): an unread mode is not an advisor. The cancel is not reported done,
    // nothing is sent, the card keeps its ticket and Discard tries again.
    it(`a review or cancel while the node's mode cannot be read sends nothing, is not acknowledged and can be tried again (${phone ? "phone" : "desktop"})`, async () => {
      const proposal: AskProposal = { action: "node.user.invite", node: mockPrimary().nodes[0].id, inputs: { role: "user" } };
      const ticket = { ticket: "rv-1", target: { id: proposal.node, name: "primary" }, risk: "risky" as const };
      const inner = { review: vi.fn(async () => ticket), execute: vi.fn(), cancel: vi.fn(async () => {}) };
      const fleet = node("acting");
      const ask: AskPorts = {
        answer: { ask: async () => ({ kind: "proposal" as const, text: "I prepared a user invite.", proposal }) },
        actions: actingOnly(inner as unknown as AskActionPort, fleet.transport),
      };
      const box = await mount(fleet.transport, phone, ask);
      await box.open();
      await box.question("Invite a user.");
      // A review the mode read held back is not a refusal: nothing went out and the same button tries again.
      fleet.unreachable(true);
      await act(async () => { box.find('[data-testid="ask-review-open"]')!.click(); });
      await settle();
      expect(inner.review).not.toHaveBeenCalled();
      expect(box.find('[data-testid="ask-review-unreached"]')).not.toBeNull();
      expect(box.find('[data-testid="ask-unavailable"]')).toBeNull();
      fleet.unreachable(false);
      await act(async () => { box.find('[data-testid="ask-review-open"]')!.click(); });
      await settle();
      expect(inner.review).toHaveBeenCalledTimes(1);
      expect(box.find('[data-testid="ask-review-unreached"]')).toBeNull();
      fleet.unreachable(true);
      await act(async () => { box.find('[data-testid="ask-review-cancel"]')!.click(); });
      await settle();
      expect(inner.cancel).not.toHaveBeenCalled();
      expect(box.find('[data-testid="ask-review-cancelling"]')?.textContent).toBe("The node has not confirmed the cancellation. Try again.");
      expect(box.find('[data-testid="ask-review-discarded"]')).toBeNull();
      expect(box.find('[data-testid="ask-review"]')).not.toBeNull();
      fleet.unreachable(false);
      await act(async () => { box.find('[data-testid="ask-review-cancel"]')!.click(); });
      await settle();
      expect(inner.cancel).toHaveBeenCalledTimes(1);
      expect(box.find('[data-testid="ask-review-discarded"]')).not.toBeNull();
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
    // A read that fails is not an advisor answer: nothing goes out, and a cancel is not reported done.
    const unread = actingOnly(inner as unknown as AskActionPort, { ...fleet.transport, askMode: () => "acting", refreshAskMode: async () => "unknown" });
    await expect(unread.review(proposal, "Remove ana.")).rejects.toBeInstanceOf(AskModeUnknownError);
    await expect(unread.execute({ action: "node.user.remove", node: "n1", inputs: { name: "ana" } }, ticket, "ana")).rejects.toBeInstanceOf(AskModeUnknownError);
    await expect(unread.cancel!(ticket)).rejects.toBeInstanceOf(AskModeUnknownError);
    expect([inner.review.mock.calls.length, inner.execute.mock.calls.length, inner.cancel.mock.calls.length]).toEqual([1, 1, 1]);
    read = "acting";
    await stale.execute({ action: "node.user.remove", node: "n1", inputs: { name: "ana" } }, ticket, "ana");
    expect(inner.execute.mock.calls.length).toBe(2);
  });
});
