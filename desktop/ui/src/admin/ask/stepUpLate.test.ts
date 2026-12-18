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
