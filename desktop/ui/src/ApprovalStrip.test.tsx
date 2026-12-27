// @vitest-environment happy-dom
// The strip's buttons in a rendered page (tracker #3476): a press opens the waiting thread and brings its
// approval card into view, at once and again once the thread is open. approvals.test.ts has the rows the
// strip is built from and its static markup.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ApprovalStrip, type ApprovalStripProps } from "./ApprovalStrip";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const threads = {
  "thread-1": { id: "thread-1", name: "Fix login", preview: "First turn" },
  "thread-2": { id: "thread-2", name: null, preview: "Add tests for repo picker" },
};

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  document.body.querySelectorAll(".approval").forEach((card) => card.remove());
});

/**
 * Renders the strip over `openThread`, and makes the approval card a thread shows for a waiting request.
 * The browser scrolls the card, so the card's own `scrollIntoView` is recorded instead.
 */
function mount(props: Omit<ApprovalStripProps, "openThread">, openThread: ApprovalStripProps["openThread"]) {
  const card = document.createElement("div");
  card.className = "approval";
  const scrollIntoView = vi.fn();
  card.scrollIntoView = scrollIntoView;
  act(() => root.render(<ApprovalStrip {...props} openThread={openThread} />));
  return { buttons: Array.from(host.querySelectorAll<HTMLButtonElement>(".approval-strip-thread")), card, scrollIntoView };
}

describe("the Waiting for you strip", () => {
  it("opens the waiting thread and brings its approval card into view when its button is pressed", () => {
    const openThread = vi.fn<ApprovalStripProps["openThread"]>();
    const { buttons, card, scrollIntoView } = mount(
      { host: "web", approvalRequested: false, requests: [{ threadId: "thread-1" }, { threadId: "thread-1" }, { threadId: "thread-2" }], threads },
      openThread,
    );
    document.body.appendChild(card);
    expect(buttons).toHaveLength(2);
    // Each button says what it will do: open the thread (by its name, else its first turn) and jump to the card.
    expect(buttons.map((button) => button.title)).toEqual([
      "Open Fix login and jump to its approval card",
      "Open Add tests for repo picker and jump to its approval card",
    ]);

    act(() => {
      buttons[0].click();
    });
    expect(openThread).toHaveBeenCalledExactlyOnceWith("thread-1");
    expect(scrollIntoView).toHaveBeenCalledExactlyOnceWith({ behavior: "smooth", block: "center" });

    act(() => {
      buttons[1].click();
    });
    expect(openThread).toHaveBeenLastCalledWith("thread-2");
    expect(openThread).toHaveBeenCalledTimes(2);
    expect(scrollIntoView).toHaveBeenCalledTimes(2);
  });

  it("brings the card into view once the thread is open, when there was nothing on the page to scroll to", async () => {
    // The window opens the thread first (a deep link to its approval); its card is in the page only then.
    let opened = () => {};
    const opening = new Promise<void>((resolve) => {
      opened = () => resolve();
    });
    const openThread = vi.fn<ApprovalStripProps["openThread"]>(() => opening);
    const { buttons, card, scrollIntoView } = mount(
      { host: "electron", approvalRequested: true, requests: [], threads, selectedThreadId: "thread-1" },
      openThread,
    );
    expect(buttons).toHaveLength(1);
    act(() => {
      buttons[0].click();
    });
    expect(openThread).toHaveBeenCalledExactlyOnceWith("thread-1");
    expect(scrollIntoView).not.toHaveBeenCalled();

    await act(async () => {
      document.body.appendChild(card);
      opened();
    });
    await vi.waitFor(() => expect(scrollIntoView).toHaveBeenCalledExactlyOnceWith({ behavior: "smooth", block: "center" }));
  });
});
