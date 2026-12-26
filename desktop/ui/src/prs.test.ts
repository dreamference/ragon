// @vitest-environment happy-dom
// The pull-request tab (DESKTOP_PARITY Phase 3 item 9): checks in words, what goes to the composer, and the
// tab's own controls, drawn (test gaps #3574, #3577). The desktop app's main process is a stand-in: it keeps
// every request the tab sends, and answers each when the test says what `gh` would have found.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { PullRequest } from "./bridge";
import { PullRequestsTab, activityEntries, checkState, fixRequest, reviewRequest } from "./PullRequestsTab";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const pr = { number: 12, title: "Retry with backoff", headRefName: "retry", baseRefName: "main", author: { login: "ada" }, isDraft: false, reviewDecision: null, updatedAt: "", url: "https://example.com/pr/12" };

describe("the pull-request tab", () => {
  it("reads checks of either kind GitHub reports", () => {
    expect(checkState({ name: "tests", status: "COMPLETED", conclusion: "FAILURE" })).toEqual({ name: "tests", state: "failed" });
    expect(checkState({ name: "lint", status: "COMPLETED", conclusion: "SUCCESS" })).toEqual({ name: "lint", state: "passed" });
    expect(checkState({ context: "ci/legacy", state: "PENDING" })).toEqual({ name: "ci/legacy", state: "running" });
    expect(checkState({ name: "docs", status: "COMPLETED", conclusion: "SKIPPED" }).state).toBe("skipped");
  });

  it("asks the local model to review or fix, and never to push or comment", () => {
    expect(reviewRequest(pr)).toContain("gh pr diff 12");
    expect(reviewRequest(pr)).toContain("Do not push anything or comment on GitHub");
    expect(fixRequest(pr, "tests")).toContain('The check "tests" fails on pull request #12');
    expect(fixRequest(pr, "tests")).toContain("Do not push.");
  });
});

describe("a pull request's comments and reviews (DESKTOP §16 B32)", () => {
  it("lists comments and submitted reviews in the order they were made, in words", () => {
    const entries = activityEntries({
      comments: [{ author: { login: "ada" }, body: "Why 2 s?", createdAt: "2015-10-20T09:00:00Z" }, { author: null, body: "Bump.", createdAt: "2015-10-22T09:00:00Z" }],
      reviews: [
        { author: { login: "brin" }, body: "", state: "APPROVED", submittedAt: "2015-10-21T09:00:00Z" },
        { author: { login: "cy" }, body: "Needs a test.", state: "CHANGES_REQUESTED", submittedAt: "2015-10-19T09:00:00Z" },
        { author: { login: "me" }, body: "draft", state: "PENDING", submittedAt: null },
      ],
    });
    expect(entries.map((entry) => `${entry.who} ${entry.what}: ${entry.body}`)).toEqual(["cy requested changes: Needs a test.", "ada commented: Why 2 s?", "brin approved: ", "someone commented: Bump."]);
  });

  it("is empty when gh answered without them", () => {
    expect(activityEntries({})).toEqual([]);
    expect(activityEntries(null)).toEqual([]);
  });
});

describe("the pull-request tab's controls, drawn", () => {
  const REPO = "/scratch/fetcher";
  type Message = { type: string } & Record<string, unknown>;
  /** A request the stand-in holds until the test says what `gh` found. */
  interface Held { resolve: (value: unknown) => void; reject: (failure: unknown) => void }
  const listRequest = { type: "pr/list", root: REPO, inbox: "review", thread: "t1" };
  const logRequest = { type: "git/log", root: REPO };
  let host: HTMLDivElement;
  let root: Root;
  /** Every request the tab has sent, oldest first. */
  let sent: Message[];
  /** Of each kind of request, the ones not answered yet, oldest first. */
  let held: Record<string, Held[]>;
  const onCompose = vi.fn();
  const notice = vi.fn();

  beforeEach(() => {
    sent = [];
    held = {};
    window.ragonWindowType = "electron";
    window.electronBridge = {
      sendMessageFromView: (message: Message) => new Promise<unknown>((resolve, reject) => {
        sent.push(message);
        (held[message.type] ??= []).push({ resolve, reject });
      }),
    } as unknown as typeof window.electronBridge;
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
  });
  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    delete window.electronBridge;
    delete window.ragonWindowType;
  });

  const pull = (number: number, title: string): PullRequest => ({ number, title, headRefName: "retry", baseRefName: "main", author: { login: "ada" }, isDraft: false, reviewDecision: null, updatedAt: "", url: `https://example.com/pr/${number}` });
  /** Does something, then lets the promises the tab made run out, all inside act: what they set is drawn. */
  const settle = (action: () => void) => act(async () => {
    action();
    for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
  });
  /** The tab as the app draws it for a chat in the fetcher repository. */
  const draw = () => settle(() => { root.render(h(PullRequestsTab, { root: REPO, thread: "t1", onCompose, notice })); });
  /** The main process answers the oldest request of its kind with what `gh` found, or refuses it. */
  const answer = (type: string, found: unknown) => settle(() => { held[type]!.shift()!.resolve(found); });
  const refuse = (type: string, failure: Error) => settle(() => { held[type]!.shift()!.reject(failure); });
  const press = (button: Element) => settle(() => { (button as HTMLButtonElement).click(); });
  const requests = (type: string) => sent.filter((message) => message.type === type);
  /** The pull requests the list shows, by title. */
  const listed = () => [...host.querySelectorAll(".pr-row .pr-title")].map((title) => title.textContent);
  /** What the list says while it waits: the line under the inbox's buttons. */
  const waiting = () => host.querySelector(".prs-list > p")?.textContent ?? null;
  const readAgain = () => host.querySelector('button[aria-label="Read the pull requests again"]')!;
  const createButton = () => [...host.querySelectorAll<HTMLButtonElement>(".review-scopes button")].find((button) => button.textContent === "Create pull request")!;
  const cancelButton = () => [...host.querySelectorAll<HTMLButtonElement>(".pr-create button")].find((button) => button.textContent === "Cancel")!;
  const field = (label: string) => host.querySelector<HTMLInputElement | HTMLTextAreaElement>(`.pr-create [aria-label="${label}"]`)!;
  /** Types into a field of the create form as a key would. */
  const type = (label: string, value: string) => settle(() => {
    const input = field(label);
    const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });

  it("Read the pull requests again asks GitHub for the list anew, and shows what comes back (test gap #3574)", async () => {
    await draw();
    expect(sent).toEqual([listRequest]);
    expect(waiting()).toBe("Asking GitHub…");
    await answer("pr/list", [pull(12, "Retry with backoff")]);
    expect(listed()).toEqual(["Retry with backoff"]);

    await press(readAgain());
    // The same request goes out a second time; the list read before is put away while it waits.
    expect(sent).toEqual([listRequest, listRequest]);
    expect(listed()).toEqual([]);
    expect(waiting()).toBe("Asking GitHub…");
    await answer("pr/list", [pull(12, "Retry with backoff"), pull(14, "Cache the token")]);
    expect(waiting()).toBeNull();
    expect(listed()).toEqual(["Retry with backoff", "Cache the token"]);
  });

  it("Read the pull requests again puts a failed read's message away, and shows the list (test gap #3574)", async () => {
    await draw();
    await refuse("pr/list", new Error("gh: not logged in"));
    expect(host.querySelector(".prs-list .notice")?.textContent).toBe("gh: not logged in");
    expect(listed()).toEqual([]);

    await press(readAgain());
    expect(sent).toEqual([listRequest, listRequest]);
    expect(host.querySelector(".notice")).toBeNull();
    expect(waiting()).toBe("Asking GitHub…");
    await answer("pr/list", [pull(12, "Retry with backoff")]);
    expect(host.querySelector(".notice")).toBeNull();
    expect(listed()).toEqual(["Retry with backoff"]);
  });

  it("Cancel puts the create form away: nothing goes to GitHub, and what was typed is not kept (test gap #3577)", async () => {
    await draw();
    await answer("pr/list", [pull(12, "Retry with backoff")]);
    await press(createButton());
    expect(host.querySelector(".pr-create")).not.toBeNull();
    expect(createButton().className).toBe("selected");
    expect(requests("git/log")).toEqual([logRequest]);
    await answer("git/log", [{ sha: "1b2c3d4", subject: "Retry with backoff", author: "Ada Lovelace", time: 1769472000 }]);
    expect(field("Title").value).toBe("Retry with backoff");
    await type("Description", "Two attempts, a second apart.");
    await type("Base branch", "main");
    expect(field("Description").value).toBe("Two attempts, a second apart.");
    expect(field("Base branch").value).toBe("main");

    await press(cancelButton());
    expect(host.querySelector(".pr-create")).toBeNull();
    expect(host.querySelector("p.pr-detail")?.textContent).toBe("Choose a pull request.");
    expect(requests("pr/create")).toEqual([]);
    expect(createButton().className).toBe("");
    expect(listed()).toEqual(["Retry with backoff"]);

    // Opened again, the form starts over.
    await press(createButton());
    expect(requests("git/log")).toEqual([logRequest, logRequest]);
    expect(field("Description").value).toBe("");
    expect(field("Base branch").value).toBe("");
  });
});
