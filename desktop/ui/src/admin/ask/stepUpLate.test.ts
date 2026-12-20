// @vitest-environment happy-dom
// Rows 72, 76, 80: when the node answers a confirmed review with `stepUp required` although the card did not
// announce it, the same dialog shows the password field and the "step needed" note, runs nothing, and the next
// confirmation sends the proof. The page never goes silent on that refusal.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";
import { mockPrimary, type Session } from "../transport";
import { AskReview } from "./AskReview";
import type { AskActionPort, AskTicket } from "./port";
import { askText } from "./text";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };
const { t } = askText("en");

let root: Root | undefined;
let host: HTMLElement | undefined;
afterEach(() => {
  act(() => root?.unmount());
  host?.remove();
  root = undefined;
  host = undefined;
});

const byId = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`);

function type(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!;
  setter.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}

async function settle() {
  await act(async () => { await new Promise(resolve => setTimeout(resolve, 0)); });
}

describe("A step-up the node asks for after the confirmation", () => {
  it("shows the password field in the same dialog and sends the proof on the next confirmation", async () => {
    const transport = mockPrimary();
    const primary = transport.nodes[0];
    const ticket: AskTicket = { ticket: "t-1", target: { id: primary.id, name: primary.name, scope: "node" }, risk: "risky", stepUp: false };
    const execute = vi.fn<AskActionPort["execute"]>()
      .mockResolvedValueOnce({ stepUp: "required", risk: "risky" })
      .mockResolvedValueOnce({ ok: true, summary: "Done." });
    const actions: AskActionPort = { review: vi.fn().mockResolvedValue(ticket), execute };
    host = document.createElement("div");
    document.body.append(host);
    root = createRoot(host);
    act(() => root!.render(h(AskReview, {
      proposal: { action: "forge.on", node: primary.id, inputs: {} }, state: "open", words: "Turn on the forge here.",
      transport, session: admin, actions, t, onState: () => {}, openArea: () => {}, openJob: () => {},
    })));

    act(() => byId("ask-review-open")!.click());
    await settle();
    expect(byId("ask-step-up")).toBeNull();
    act(() => byId("ask-confirm")!.click());
    await settle();

    expect(execute).toHaveBeenCalledTimes(1);
    expect(execute.mock.calls[0][3]).toBeUndefined();
    expect(byId("ask-result")).toBeNull();
    expect(byId("ask-step-needed")).not.toBeNull();
    const proof = byId("ask-step-up") as HTMLInputElement | null;
    expect(proof?.type).toBe("password");
    expect(byId("ask-confirm-form")?.dataset.stepNeeded).toBe("yes");

    act(() => type(proof!, "sample-password"));
    act(() => byId("ask-confirm")!.click());
    await settle();
    expect(execute).toHaveBeenCalledTimes(2);
    expect(execute.mock.calls[1][3]).toBe("sample-password");
    expect(byId("ask-result")?.textContent).toContain("Done.");
  });
});

// x2-secrev-1473 round 4: a card dismissed or replaced before it had a ticket ends the conversation's review
// on the primary, so its id issues nothing later; a card with a ticket cancels the ticket only.
describe("A card ended before its ticket", () => {
  const mount = (actions: AskActionPort, state: "open" | "discarded" | "stale", review?: { id: string; expiresAt: string }) => {
    const transport = mockPrimary();
    const primary = transport.nodes[0];
    act(() => root!.render(h(AskReview, {
      proposal: { action: "forge.on", node: primary.id, inputs: {}, ...(review && { review }) }, state, words: "Turn on the forge here.",
      transport, session: admin, actions, t, onState: () => {}, openArea: () => {}, openJob: () => {},
    })));
  };
  const start = () => {
    host = document.createElement("div");
    document.body.append(host);
    root = createRoot(host);
  };
  const review = { id: "rv-0123456789abcdef", expiresAt: "2026-12-20T09:00:00Z" };

  it("ends the conversation's review when it is discarded or replaced", async () => {
    for (const ended of ["discarded", "stale"] as const) {
      start();
      const discard = vi.fn<NonNullable<AskActionPort["discard"]>>().mockResolvedValue(undefined);
      const actions: AskActionPort = { review: vi.fn(), execute: vi.fn(), cancel: vi.fn(), discard };
      mount(actions, "open", review);
      expect(discard).not.toHaveBeenCalled();
      mount(actions, ended, review);
      await settle();
      expect(discard.mock.calls).toEqual([[review.id]]);
      expect(actions.cancel).not.toHaveBeenCalled();
      act(() => root?.unmount());
      host?.remove();
    }
  });

  // x2-secrev-1473 round 5: the card reads discarded only after the primary acknowledged the end of its
  // review; a failed acknowledgement keeps a retry on the card.
  it("reads discarded only after the primary ended the review, and keeps Discard live on a failure", async () => {
    start();
    const discard = vi.fn<NonNullable<AskActionPort["discard"]>>().mockRejectedValueOnce(new Error("offline")).mockResolvedValue(undefined);
    const actions: AskActionPort = { review: vi.fn(), execute: vi.fn(), cancel: vi.fn(), discard };
    const onState = vi.fn();
    const transport = mockPrimary();
    const primary = transport.nodes[0];
    act(() => root!.render(h(AskReview, {
      proposal: { action: "forge.on", node: primary.id, inputs: {}, review }, state: "open", words: "Turn on the forge here.",
      transport, session: admin, actions, t, onState, openArea: () => {}, openJob: () => {},
    })));
    act(() => byId("ask-review-cancel")!.click());
    await settle();
    expect(discard.mock.calls).toEqual([[review.id, true]]);
    expect(onState).not.toHaveBeenCalled();
    expect(byId("ask-review-cancelling")?.textContent).toContain(t("admin.ask.review.cancelFailed"));
    expect((byId("ask-review-cancel") as HTMLButtonElement).disabled).toBe(false);
    act(() => byId("ask-review-cancel")!.click());
    await settle();
    expect(discard).toHaveBeenCalledTimes(2);
    expect(onState).toHaveBeenCalledWith("discarded");
  });

  it("retries the end of a replaced card's review until the primary acknowledges it", async () => {
    start();
    const discard = vi.fn<NonNullable<AskActionPort["discard"]>>().mockRejectedValueOnce(new Error("offline")).mockResolvedValue(undefined);
    const actions: AskActionPort = { review: vi.fn(), execute: vi.fn(), cancel: vi.fn(), discard };
    mount(actions, "open", review);
    mount(actions, "stale", review);
    await settle();
    expect(discard).toHaveBeenCalledTimes(1);
    act(() => byId("ask-review-retry-discard")!.click());
    await settle();
    expect(discard.mock.calls).toEqual([[review.id], [review.id]]);
    expect(byId("ask-review-retry-discard")).toBeNull();
    expect(byId("ask-review-cancelling")).toBeNull();
    mount(actions, "stale", review);
    await settle();
    expect(discard.mock.calls).toEqual([[review.id], [review.id]]);
  });

  it("cancels only the ticket once there is one, and an undo card names no review", async () => {
    start();
    const transport = mockPrimary();
    const primary = transport.nodes[0];
    const ticket: AskTicket = { ticket: "t-2", target: { id: primary.id, name: primary.name, scope: "node" }, risk: "risky", stepUp: false };
    const discard = vi.fn<NonNullable<AskActionPort["discard"]>>().mockResolvedValue(undefined);
    const cancel = vi.fn<NonNullable<AskActionPort["cancel"]>>().mockResolvedValue(undefined);
    const actions: AskActionPort = { review: vi.fn().mockResolvedValue(ticket), execute: vi.fn(), cancel, discard };
    mount(actions, "open", review);
    act(() => byId("ask-review-open")!.click());
    await settle();
    mount(actions, "stale", review);
    await settle();
    expect(cancel.mock.calls).toEqual([[ticket]]);
    expect(discard).not.toHaveBeenCalled();
    act(() => root?.unmount());
    host?.remove();
    start();
    mount(actions, "open");
    mount(actions, "discarded");
    await settle();
    expect(discard).not.toHaveBeenCalled();
  });
});
