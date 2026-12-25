// @vitest-environment happy-dom
// The Ask box as 0.9.11 ships it, through the real Admin shell on both layouts: the app's Ask action switch is off
// while the node says acting; a card of an earlier acting session ends with a note and a link; and the switch that
// takes Ask out of the app. A test turns a switch by setting `built`.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { loadAdminLocale } from "../../i18n";
import { AdminLayout } from "../AdminShell";
import { areas } from "../english";
import { readAdminRoute } from "../navigation";
import { mockPrimary, type AdminTransport, type Session } from "../transport";
import type { AskActionPort, AskPorts, AskProposal } from "./port";

const built = vi.hoisted(() => ({ actions: false, box: true }));
vi.mock("../askSwitch", () => ({
  get ASK_ACTIONS_IN_APP() { return built.actions; },
  get ASK_IN_APP() { return built.box; },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const NOTE = "The change was not applied: Ask does not apply changes from the app. To make the change yourself, open its page.";
const TICKET = { ticket: "rv-1", target: { id: "", name: "Primary" }, risk: "risky" as const };

const settle = async () => {
  for (let round = 0; round < 6; round += 1) await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
};

/** An acting node whose idle lock the test drives. */
function actingNode(base = mockPrimary()) {
  const listeners = new Set<() => void>();
  let state = { locked: false, busy: false, error: "" };
  const transport: AdminTransport = {
    ...base, preview: false, askMode: () => "acting", watchAskMode: () => () => {}, refreshAskMode: async () => "acting",
    idleLock: () => state, watchIdleLock: listener => { listeners.add(listener); return () => { listeners.delete(listener); }; },
  };
  const lock = (locked: boolean) => act(async () => { state = { ...state, locked }; for (const listener of listeners) listener(); });
  return { transport, lock };
}

describe("Ask as the app ships it", () => {
  const roots: Root[] = [];
  let user = 0;
  beforeAll(() => loadAdminLocale("en"));
  beforeEach(() => { built.actions = false; built.box = true; user += 1; });
  afterEach(() => {
    for (const root of roots.splice(0)) act(() => root.unmount());
    document.body.innerHTML = "";
    localStorage.clear();
    window.history.replaceState(null, "", window.location.pathname);
  });

  function ports(names: Partial<AskProposal> = {}) {
    const proposal: AskProposal = { action: "node.user.invite", node: mockPrimary().nodes[0].id, inputs: { role: "user" },
      review: { id: "rv-0123456789abcdef", expiresAt: "2099-01-01T00:00:00Z" }, ...names };
    const actions = { review: vi.fn(async () => TICKET), execute: vi.fn(() => new Promise(() => {})), cancel: vi.fn(async () => {}) };
    const answer = {
      ask: vi.fn(async (_words: string, _context: { pendingReview?: string }) => ({ kind: "proposal" as const, text: "I prepared a user invite.", proposal })),
      status: vi.fn(async () => "ready" as const), reference: vi.fn(async () => []),
    };
    return { ask: { answer, actions: actions as unknown as AskActionPort } as AskPorts, answer, actions,
      acted: () => actions.review.mock.calls.length + actions.execute.mock.calls.length + actions.cancel.mock.calls.length };
  }

  async function mount(transport: AdminTransport, phone: boolean, ask: AskPorts, initialNode?: string, initialDeveloper = false) {
    const container = document.body.appendChild(document.createElement("div"));
    const root = createRoot(container);
    roots.push(root);
    const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: `account-${user}`, role: "admin", apiKey: false };
    await act(async () => { root.render(h(AdminLayout, { session, transport, modes: null, phone, ask, initialNode, initialDeveloper })); });
    await settle();
    const find = (id: string) => document.body.querySelector<HTMLElement>(`[data-testid="${id}"]`);
    const click = async (id: string) => { await act(async () => { find(id)!.click(); }); await settle(); };
    const question = async (words: string) => {
      const input = find("ask-input") as HTMLTextAreaElement;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, words);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await act(async () => { input.form!.requestSubmit(); });
      await settle();
    };
    const leave = () => { act(() => root.unmount()); roots.splice(roots.indexOf(root), 1); container.remove(); };
    return { find, click, question, leave };
  }

  for (const phone of [false, true]) {
    const on = phone ? "phone" : "desktop";

    it(`an acting node gets no card and no Preview: the change is named not applied, with its page (${on})`, async () => {
      const { ask, acted, answer } = ports();
      const box = await mount(actingNode().transport, phone, ask);
      expect(document.querySelector(".ask-preview-tag")).toBeNull();
      await box.click("ask-open");
      expect(document.querySelector(".ask-first-use")?.textContent).toContain("it does not change settings itself");
      await box.question("Invite a user.");
      expect(box.find("ask-review")).toBeNull();
      expect(box.find("ask-review-dropped")?.textContent).toBe(NOTE);
      await box.question("Yes, do it.");
      expect(answer.ask.mock.calls[1][1].pendingReview).toBe("none");
      expect(box.find("ask-dropped-page")?.dataset).toMatchObject({ area: "accounts", control: "node.user.invite" });
      await box.click("ask-dropped-page");
      expect(document.querySelector("main h1")?.textContent).toContain(areas.accounts);
      expect(acted()).toBe(0);
    });

    it(`a change that names no action or node of this installation gets the note and no link (${on})`, async () => {
      for (const names of [{ action: "node.made-up" }, { action: "server.stop", node: "no-such-node" }]) {
        const box = await mount(actingNode().transport, phone, ports(names).ask);
        await box.click("ask-open");
        await box.question("Invite a user.");
        expect(box.find("ask-review-dropped")?.textContent).toBe(NOTE);
        expect(box.find("ask-dropped-page")).toBeNull();
        box.leave();
      }
    });

    it(`a card kept from an acting session is gone in the advisor session; the first open says so once (${on})`, async () => {
      built.actions = true;
      const earlier = ports();
      const acting = await mount(actingNode().transport, phone, earlier.ask);
      await acting.click("ask-open");
      await acting.question("Invite a user.");
      expect(acting.find("ask-review")).not.toBeNull();
      acting.leave();

      built.actions = false;
      const { ask, acted } = ports();
      const box = await mount(actingNode().transport, phone, ask);
      expect(box.find("ask-review-dropped")).toBeNull();
      await box.click("ask-open");
      expect(box.find("ask-review")).toBeNull();
      expect(box.find("ask-review-dropped")?.textContent).toBe(NOTE);
      expect(box.find("ask-dropped-page")?.dataset).toMatchObject({ area: "accounts", control: "node.user.invite" });
      await box.click("ask-close");
      await box.click("ask-open");
      expect(box.find("ask-review-dropped")).toBeNull();
      expect(acted() + earlier.acted()).toBe(0);
    });

    it(`a dropped member build has no primary link after reconnect (${on})`, async () => {
      built.actions = true;
      const earlier = ports({ action: "desktop.build", node: "member", inputs: {} });
      const acting = await mount(actingNode().transport, phone, earlier.ask, "member", true);
      await acting.click("ask-open");
      await acting.question("Build the desktop app.");
      expect(acting.find("ask-review")?.dataset).toMatchObject({ action: "desktop.build", node: "member" });
      acting.leave();

      built.actions = false;
      const reconnected = actingNode(mockPrimary({ developer: { member: { desktop: false } } })).transport;
      expect(reconnected.catalogue("member").some(action => action.id === "desktop.build")).toBe(false);
      expect(reconnected.catalogue("primary").some(action => action.id === "desktop.build")).toBe(true);
      const box = await mount(reconnected, phone, ports().ask, "member", true);
      await box.click("ask-open");
      expect(box.find("ask-review-dropped")?.textContent).toBe(NOTE);
      expect(box.find("ask-dropped-page")).toBeNull();
      expect(box.find("ask-unavailable")?.textContent).toBe("This operation is unavailable on this installation.");
      expect(earlier.acted()).toBe(0);
    });

    it(`a primary-owned account action from a known member keeps its primary link (${on})`, async () => {
      const { ask, acted } = ports({ node: "member" });
      const box = await mount(actingNode().transport, phone, ask, "member");
      await box.click("ask-open");
      await box.question("Invite a user.");
      expect(box.find("ask-review-dropped")?.textContent).toBe(NOTE);
      expect(box.find("ask-dropped-page")?.dataset).toMatchObject({ area: "accounts", control: "node.user.invite" });
      await box.click("ask-dropped-page");
      expect(readAdminRoute(window.location.search)).toEqual({ area: "accounts", target: "primary" });
      expect(acted()).toBe(0);
    });

    it(`an idle lock ends a waiting card with the same note, never one already submitted (${on})`, async () => {
      built.actions = true;
      for (const submitted of [false, true]) {
        user += 1;
        const node = actingNode();
        const { ask, actions } = ports();
        const box = await mount(node.transport, phone, ask);
        await box.click("ask-open");
        await box.question("Invite a user.");
        if (submitted) {
          await box.click("ask-review-open");
          const confirm = [...document.querySelectorAll<HTMLFormElement>("dialog form:not(.ask-form)")].at(-1)!;
          await act(async () => { confirm.requestSubmit(); });
          await settle();
          expect(actions.execute).toHaveBeenCalledTimes(1);
        }
        await node.lock(true);
        await settle();
        expect(box.find("ask-open")).toBeNull();
        await node.lock(false);
        await settle();
        // The box that was open is open again; a closed one says it when it opens.
        expect(box.find("ask-panel")).not.toBeNull();
        expect(box.find("ask-review")).toBeNull();
        // Submitted: the node may have applied it, so the box claims nothing.
        expect(box.find("ask-review-dropped")?.textContent).toBe(submitted ? undefined : NOTE);
        box.leave();
      }
    });

    it(`with Ask out of the app there is no button, panel or shortcut, and no Ask message (${on})`, async () => {
      for (const shown of [true, false]) {
        built.box = shown;
        for (const preview of [false, true]) {
          const { ask, answer, acted } = ports();
          const transport = { ...actingNode().transport, preview };
          const box = await mount(transport, phone, ask);
          await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { altKey: true, shiftKey: true, code: "KeyA" })); });
          await settle();
          expect(box.find("ask-open") !== null).toBe(shown);
          expect(box.find("ask-panel") !== null).toBe(shown);
          expect(answer.status.mock.calls.length + answer.reference.mock.calls.length > 0).toBe(shown);
          expect(answer.ask.mock.calls.length + acted()).toBe(0);
          expect(document.querySelector("h1")).not.toBeNull();
          box.leave();
        }
      }
    });
  }
});
