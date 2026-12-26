// @vitest-environment happy-dom
// The pull-request tab (DESKTOP_PARITY Phase 3 item 9), in a window of the desktop app with the main process
// (which runs `gh`) as a stand-in: what Copy the link and Approve do (test gaps #3405, #3403).
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { PullRequestsTab } from "./PullRequestsTab";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const pr = { number: 12, title: "Retry with backoff", headRefName: "retry", baseRefName: "main", author: { login: "ada" }, isDraft: false, reviewDecision: null, updatedAt: "", url: "https://example.com/pr/12" };

/** The main process behind the tab's `gh`, a stand-in: it answers the reads with `pr`, and keeps every message it is sent. */
function fakeMain() {
  const sent: { type: string; [key: string]: unknown }[] = [];
  window.electronBridge = {
    sendMessageFromView: async (message: { type: string }) => {
      sent.push(message);
      if (message.type === "pr/list") return [pr];
      if (message.type === "pr/view") return pr;
      if (message.type === "pr/diff") return "";
      if (message.type === "pr/activity") return { comments: [], reviews: [] };
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return { reviews: () => sent.filter((message) => message.type === "pr/review") };
}

describe("the pull-request tab's buttons in the desktop app", () => {
  let host: HTMLDivElement;
  let root: Root;
  const button = (label: string) => [...host.querySelectorAll("button")].find((entry) => entry.textContent === label) as HTMLButtonElement;

  beforeEach(() => {
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
  });
  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    delete window.electronBridge;
    vi.unstubAllGlobals();
  });

  /** The tab with `pr` chosen, as a user gets there: the inbox is read, then the row is opened. */
  async function openPullRequest() {
    await act(async () => {
      root.render(createElement(PullRequestsTab, { root: "/w", thread: "thread-1", onCompose: () => {}, notice: () => {} }));
    });
    await vi.waitFor(() => expect(host.querySelector(".pr-row")).not.toBeNull());
    await act(async () => host.querySelector<HTMLButtonElement>(".pr-row")!.click());
    await vi.waitFor(() => expect(button("Copy the link")).toBeDefined());
  }

  it("puts the pull request's link on the clipboard when Copy the link is pressed (test gap #3405)", async () => {
    const written: string[] = [];
    // The system clipboard, as the page's `navigator.clipboard` reaches it.
    vi.stubGlobal("navigator", { clipboard: { writeText: async (text: string) => void written.push(text) } });
    fakeMain();
    await openPullRequest();
    await act(async () => button("Copy the link").click());
    expect(written).toEqual(["https://example.com/pr/12"]);
  });

  it("submits an approval as the user, once it is confirmed (test gap #3403)", async () => {
    const main = fakeMain();
    const ask = vi.fn(() => false);
    vi.stubGlobal("confirm", ask);
    await openPullRequest();
    // Declined: nothing is submitted.
    await act(async () => button("Approve").click());
    expect(main.reviews()).toEqual([]);
    // Agreed: the approval is what the main process receives, to submit as the user.
    ask.mockReturnValue(true);
    await act(async () => button("Approve").click());
    expect(main.reviews()).toEqual([{ type: "pr/review", root: "/w", number: 12, verdict: "approve", body: "", thread: "thread-1" }]);
  });
});
