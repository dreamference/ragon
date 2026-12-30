// @vitest-environment happy-dom
// Tests for the full-screen read-only command output view and its pure search helper (specs/DREAMFERENCE_RAGON_CHAT_REPOS.md §10 G8).
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  copyOutputText,
  findCommandItem,
  findMatches,
  formatMatchCount,
  type OutputViewProps,
  OutputView,
  stepMatchIndex,
} from "./OutputView";
import type { Thread } from "./protocol/v2/Thread";
import type { ThreadItem } from "./protocol/v2/ThreadItem";
import { initialState, reduce } from "./store";
import { adminLocaleAttributes } from "./i18n";
import { DesktopLanguage } from "./i18n/desktop";
import { TitleRow } from "./TitleRow";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
let scrolled: Element[];

function makeCommandItem(id: string, command: string, aggregatedOutput: string | null): Extract<ThreadItem, { type: "commandExecution" }> {
  return {
    type: "commandExecution",
    id,
    command,
    cwd: "/home/u/chat-repos/app",
    processId: null,
    source: "unifiedExecStartup",
    status: "inProgress",
    commandActions: [],
    aggregatedOutput,
    exitCode: null,
    durationMs: null,
  } as unknown as Extract<ThreadItem, { type: "commandExecution" }>;
}

function makeThread(id: string, item: ThreadItem): Thread {
  return {
    id,
    preview: "Run tests",
    ephemeral: false,
    modelProvider: "openai-custom",
    createdAt: 1,
    updatedAt: 1,
    status: { type: "active", activeFlags: [] },
    path: null,
    cwd: "/home/u/chat-repos/app",
    cliVersion: "0.158.0",
    source: "appServer",
    agentNickname: null,
    agentRole: null,
    gitInfo: null,
    name: "Test run",
    turns: [{ id: "turn-1", status: "inProgress", error: null, items: [item] }],
  } as unknown as Thread;
}

describe("findMatches (G8)", () => {
  it("returns no ranges when the query is empty or the text is empty", () => {
    expect(findMatches("line one\nline two", "")).toEqual([]);
    expect(findMatches("", "line")).toEqual([]);
  });

  it("finds all case-insensitive non-overlapping ranges in order", () => {
    const text = "Error: failed to compile\nerror: test failed\nERROR: done";
    expect(findMatches(text, "error")).toEqual([
      { start: 0, end: 5 },
      { start: 25, end: 30 },
      { start: 44, end: 49 },
    ]);
    expect(findMatches("aaaa", "aa")).toEqual([
      { start: 0, end: 2 },
      { start: 2, end: 4 },
    ]);
  });

  it("gives ranges in the text's own offsets when lower case changes a length", () => {
    expect(findMatches("İİ error", "ERROR")).toEqual([{ start: 3, end: 8 }]);
  });

  it("steps between matches with wrap-around and formats the match count", () => {
    expect(stepMatchIndex(0, 0, 1)).toBe(0);
    expect(stepMatchIndex(0, 17, -1)).toBe(16);
    expect(stepMatchIndex(1, 17, 1)).toBe(2);
    expect(stepMatchIndex(16, 17, 1)).toBe(0);
    expect(formatMatchCount(2, 17, "err")).toBe("3 of 17");
    expect(formatMatchCount(0, 0, "missing")).toBe("0 of 0");
    expect(formatMatchCount(0, 5, "")).toBe("");
  });
});

describe("OutputView (G8)", () => {
  it("bug #5754: limits highlights in the full-screen output and reports the limit", () => {
    const output = "x".repeat(10_000);
    const thread = makeThread("thread-1", makeCommandItem("cmd-1", "test", output));
    const host = document.createElement("div");
    host.innerHTML = renderToStaticMarkup(createElement(OutputView, {
      threads: { "thread-1": thread },
      threadId: "thread-1",
      itemId: "cmd-1",
      onClose: () => {},
      initialQuery: "x",
    }));
    expect(host.querySelectorAll("mark")).toHaveLength(2_000);
    expect(host.querySelector(".output-view-count")?.textContent).toBe("1 of 2000 (limit reached)");
    expect(host.querySelector("pre")?.textContent).toBe(output);
  });

  it("isolates literal output inside Arabic and Urdu shells (bug #5777)", () => {
    const thread = makeThread("thread-1", makeCommandItem("cmd-1", "--check ./report", "(stderr) --check"));
    const { threads } = reduce(initialState, { type: "opened", thread });
    const fixture = document.createElement("div");
    for (const locale of ["ar", "ur"] as const) {
      fixture.innerHTML = renderToStaticMarkup(createElement("main", adminLocaleAttributes(locale),
        createElement(OutputView, { threads, threadId: "thread-1", itemId: "cmd-1", onClose: () => {} })));
      expect(fixture.querySelector("main")?.dir).toBe("rtl");
      for (const [selector, text] of [[".output-view-command code", "--check ./report"], [".output-view-log", "(stderr) --check"]]) {
        const literal = fixture.querySelector<HTMLElement>(selector);
        expect(literal?.textContent?.trim()).toBe(text);
        expect(literal?.dir).toBe("ltr");
      }
    }
  });

  it("applies the selected direction to the separate title row (bug #5777)", () => {
    const fixture = document.createElement("div");
    for (const locale of ["ar", "ur", "en"] as const) {
      fixture.innerHTML = renderToStaticMarkup(createElement(DesktopLanguage.Provider, { value: locale },
        createElement(TitleRow, { mac: false, onMenu: () => {}, onMaximize: () => {}, children: null })));
      expect(fixture.querySelector<HTMLElement>(".title-row")?.dir).toBe(adminLocaleAttributes(locale).dir);
    }
  });

  it("reads the command item live from the store by threadId and itemId as deltas stream in", () => {
    const item = makeCommandItem("cmd-1", "pytest -q", "collecting ...");
    const thread = makeThread("thread-1", item);
    let state = reduce(initialState, { type: "opened", thread });

    expect(findCommandItem(state.threads, "thread-1", "cmd-1")?.aggregatedOutput).toBe("collecting ...");

    const firstHtml = renderToStaticMarkup(
      createElement(OutputView, {
        threads: state.threads,
        threadId: "thread-1",
        itemId: "cmd-1",
        onClose: () => {},
      }),
    );
    expect(firstHtml).toContain("pytest -q");
    expect(firstHtml).toContain("collecting ...");

    // Stream an output delta into the store without changing the OutputView props other than state.threads.
    state = reduce(state, {
      type: "notification",
      notification: {
        method: "item/commandExecution/outputDelta",
        params: {
          threadId: "thread-1",
          turnId: "turn-1",
          itemId: "cmd-1",
          delta: "\n12 passed in 0.41s",
        },
      },
    });

    const updatedHtml = renderToStaticMarkup(
      createElement(OutputView, {
        threads: state.threads,
        threadId: "thread-1",
        itemId: "cmd-1",
        onClose: () => {},
      }),
    );
    expect(updatedHtml).toContain("collecting ...\n12 passed in 0.41s");
  });

  it("highlights matches, shows the match counter (3 of 17), and renders Copy and Close controls", () => {
    const repeated = Array.from({ length: 17 }, (_, idx) => `line ${idx + 1}: PASS`).join("\n");
    const thread = makeThread("thread-1", makeCommandItem("cmd-2", "cargo test", repeated));
    const html = renderToStaticMarkup(
      createElement(OutputView, {
        threads: { "thread-1": thread },
        threadId: "thread-1",
        itemId: "cmd-2",
        onClose: () => {},
        initialQuery: "pass",
        initialActiveMatch: 2,
        initialCopyStatus: "Copied",
      }),
    );
    expect(html).toContain("3 of 17");
    expect(html).toContain('<mark data-match-index="2" class="output-match current">PASS</mark>');
    expect(html).toContain("Previous");
    expect(html).toContain("Next");
    expect(html).toContain("Copy");
    expect(html).toContain("Copied");
    expect(html).toContain("Close");
  });

  it("copies output via navigator.clipboard.writeText and reports Copied or the failure message", async () => {
    const writeText = vi.fn(async (_text: string) => {});
    expect(await copyOutputText("hello world", { writeText })).toBe("Copied");
    expect(writeText).toHaveBeenCalledWith("hello world");

    const failing = {
      writeText: vi.fn(async () => {
        throw new Error("Permission denied");
      }),
    };
    expect(await copyOutputText("hello world", failing)).toBe("Copy failed: Permission denied");
    expect(await copyOutputText("hello world", null)).toBe("Copy failed: clipboard unavailable");
  });
});

/** An output with three case-insensitive matches for "error" and two for "done". */
const OUTPUT = "Error: failed to compile\nerror: test failed\nok: build done\nERROR: done";

// The view as its user has it: mounted, with its search box, its buttons and its keys driven.
describe("OutputView as it is driven (G8)", () => {
  beforeEach(() => {
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
    scrolled = [];
    // happy-dom does not scroll: remember each match the view asks to bring into view.
    Element.prototype.scrollIntoView = function (this: Element) { scrolled.push(this); };
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
  });

  async function mount(output: string): Promise<OutputViewProps> {
    const props: OutputViewProps = {
      threads: { "thread-1": makeThread("thread-1", makeCommandItem("cmd-3", "cargo test", output)) },
      threadId: "thread-1",
      itemId: "cmd-3",
      onClose: vi.fn(),
    };
    await act(async () => { root.render(createElement(OutputView, props)); });
    return props;
  }

  const searchBox = () => host.querySelector<HTMLInputElement>('input[aria-label="Search command output"]') as HTMLInputElement;
  const matchButton = (label: "Previous" | "Next") => host.querySelector<HTMLButtonElement>(`button[aria-label="${label} match"]`) as HTMLButtonElement;
  const marks = () => Array.from(host.querySelectorAll<HTMLElement>("mark.output-match"));
  /** Which match is the current one, and what the counter says; both from the markup the user sees. */
  const shown = () => [host.querySelector("mark.output-match.current")?.getAttribute("data-match-index") ?? null, host.querySelector(".output-view-count")?.textContent ?? null];
  /** The matches the view asked to bring into view, in order. */
  const broughtIntoView = () => scrolled.map((element) => element.getAttribute("data-match-index"));

  async function typeInto(query: string): Promise<void> {
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    await act(async () => {
      setter?.call(searchBox(), query);
      searchBox().dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  const pressEnter = (shiftKey = false) => act(async () => { searchBox().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", shiftKey, bubbles: true, cancelable: true })); });
  const clickMatchButton = (label: "Previous" | "Next") => act(async () => { matchButton(label).click(); });

  it("closes on Escape pressed in the view or anywhere in the window, and stops listening once it is gone", async () => {
    const props = await mount(OUTPUT);
    // In the search box: the view's own key handler answers, and keeps the key to itself.
    const inside = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    await act(async () => { searchBox().dispatchEvent(inside); });
    expect(inside.defaultPrevented).toBe(true);
    expect(props.onClose).toHaveBeenCalledTimes(1);
    // Anywhere else in the window (the page behind the view has the focus): the key listener the view left on the window answers.
    const outside = new KeyboardEvent("keydown", { key: "Escape", cancelable: true });
    window.dispatchEvent(outside);
    expect(outside.defaultPrevented).toBe(true);
    expect(props.onClose).toHaveBeenCalledTimes(2);
    // Any other key is left to the page.
    const other = new KeyboardEvent("keydown", { key: "Enter", cancelable: true });
    window.dispatchEvent(other);
    expect(other.defaultPrevented).toBe(false);
    expect(props.onClose).toHaveBeenCalledTimes(2);
    // The listener always closes through the view's current onClose.
    const next = vi.fn();
    await act(async () => { root.render(createElement(OutputView, { ...props, onClose: next })); });
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
    expect(props.onClose).toHaveBeenCalledTimes(2);
    expect(next).toHaveBeenCalledTimes(1);
    // Closed: the listener is gone with the view.
    await act(async () => { root.render(null); });
    expect(host.querySelector(".output-view")).toBeNull();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
    expect(next).toHaveBeenCalledTimes(1);
  });

  it("highlights what is typed in the search box as it is typed, whatever its case, and counts the matches", async () => {
    await mount(OUTPUT);
    expect(marks()).toEqual([]);
    expect(shown()).toEqual([null, null]);
    expect(matchButton("Previous").disabled).toBe(true);
    expect(matchButton("Next").disabled).toBe(true);
    await typeInto("error");
    expect(marks().map((mark) => [mark.getAttribute("data-match-index"), mark.textContent])).toEqual([["0", "Error"], ["1", "error"], ["2", "ERROR"]]);
    expect(shown()).toEqual(["0", "1 of 3"]);
    expect(matchButton("Previous").disabled).toBe(false);
    expect(matchButton("Next").disabled).toBe(false);
    // The output reads as before, the matches in their places.
    expect(host.querySelector(".output-view-log")?.textContent).toBe(OUTPUT);
    await clickMatchButton("Next");
    expect(shown()).toEqual(["1", "2 of 3"]);
    // A change in the box searches again, case or no case, from the first match.
    await typeInto("ERROR");
    expect(marks().map((mark) => mark.textContent)).toEqual(["Error", "error", "ERROR"]);
    expect(shown()).toEqual(["0", "1 of 3"]);
    await typeInto("done");
    expect(marks().map((mark) => mark.textContent)).toEqual(["done", "done"]);
    expect(shown()).toEqual(["0", "1 of 2"]);
    // Nothing found says so, and offers nothing to step through.
    await typeInto("missing");
    expect(marks()).toEqual([]);
    expect(shown()).toEqual([null, "0 of 0"]);
    expect(matchButton("Previous").disabled).toBe(true);
    expect(matchButton("Next").disabled).toBe(true);
    await pressEnter(true);
    expect(shown()).toEqual([null, "0 of 0"]);
    // An emptied box is as it was before the search.
    await typeInto("");
    expect(marks()).toEqual([]);
    expect(shown()).toEqual([null, null]);
    expect(host.querySelector(".output-view-log")?.textContent).toBe(OUTPUT);
  });

  it("steps back with Previous and Shift+Enter from the first match to the last, bringing each one into view", async () => {
    await mount(OUTPUT);
    await typeInto("error");
    expect(shown()).toEqual(["0", "1 of 3"]);
    await clickMatchButton("Previous");
    expect(shown()).toEqual(["2", "3 of 3"]);
    await clickMatchButton("Previous");
    expect(shown()).toEqual(["1", "2 of 3"]);
    // Shift+Enter in the search box is the same key.
    await pressEnter(true);
    expect(shown()).toEqual(["0", "1 of 3"]);
    expect(broughtIntoView()).toEqual(["0", "2", "1", "0"]);
    // Enter and Next go the other way, wrapping at the last match.
    await pressEnter();
    expect(shown()).toEqual(["1", "2 of 3"]);
    await clickMatchButton("Next");
    expect(shown()).toEqual(["2", "3 of 3"]);
    await clickMatchButton("Next");
    expect(shown()).toEqual(["0", "1 of 3"]);
    expect(broughtIntoView()).toEqual(["0", "2", "1", "0", "1", "2", "0"]);
  });
});

// The view as the app opens it (App.tsx gives it the store, the target and `onClose`, nothing else),
// with the system clipboard stood in for through `navigator.clipboard`: what its buttons do when clicked.
describe("OutputView, as the user drives it (tracker #3504 #3509 #3512)", () => {
  const output = "Error: failed to compile\nerror: test failed\nERROR: done";
  let host: HTMLDivElement;
  let root: Root;
  /** Puts the page's clipboard back as the test found it; nothing to do until one stands in for it. */
  let restoreClipboard = () => {};

  beforeEach(() => {
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    restoreClipboard();
    restoreClipboard = () => {};
  });

  function show(): OutputViewProps {
    const props: OutputViewProps = {
      threads: { "thread-1": makeThread("thread-1", makeCommandItem("cmd-3", "pytest -q", output)) },
      threadId: "thread-1",
      itemId: "cmd-3",
      onClose: vi.fn(),
    };
    act(() => root.render(createElement(OutputView, props)));
    return props;
  }

  const search = () => host.querySelector<HTMLInputElement>('input[aria-label="Search command output"]')!;
  /** The counter beside the search box (`"2 of 3"`). */
  const counter = () => host.querySelector(".output-view-count")?.textContent;
  /** The current match, by its `data-match-index`. */
  const current = () => host.querySelector("mark.current")?.getAttribute("data-match-index");

  /** Types `text` into `input` the way a keyboard does, so React sees the change. */
  function type(input: HTMLInputElement, text: string): void {
    act(() => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set?.call(input, text);
      input.dispatchEvent(new window.Event("input", { bubbles: true }));
    });
  }

  /** Stands in for the system clipboard, which the page reaches only through `navigator.clipboard`. */
  function clipboard() {
    const before = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    const writeText = vi.fn(async (_text: string) => {});
    Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true, writable: true });
    restoreClipboard = () => {
      if (before) Object.defineProperty(navigator, "clipboard", before);
      else Reflect.deleteProperty(navigator, "clipboard");
    };
    return writeText;
  }

  it("goes to the next match from the Next button and from Enter, starting again after the last (#3504)", () => {
    show();
    const next = host.querySelector<HTMLButtonElement>('button[aria-label="Next match"]')!;
    expect(next.disabled).toBe(true);
    type(search(), "error");
    expect(next.disabled).toBe(false);
    expect(counter()).toBe("1 of 3");
    expect(current()).toBe("0");

    act(() => next.click());
    expect(counter()).toBe("2 of 3");
    expect(current()).toBe("1");
    act(() => next.click());
    expect(counter()).toBe("3 of 3");
    expect(current()).toBe("2");
    act(() => next.click());
    expect(counter()).toBe("1 of 3");
    expect(current()).toBe("0");

    // Enter in the search box is the Next button's own key (its title says so).
    const enter = new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    act(() => { search().dispatchEvent(enter); });
    expect(enter.defaultPrevented).toBe(true);
    expect(counter()).toBe("2 of 3");
    expect(current()).toBe("1");
  });

  it("copies the whole output from the Copy button and says so, or says why it could not (#3509)", async () => {
    show();
    const writeText = clipboard();
    const copy = host.querySelector<HTMLButtonElement>("button.output-view-copy")!;
    expect(copy.textContent).toBe("Copy");
    expect(host.querySelector(".output-view-copy-status")).toBeNull();

    await act(async () => { copy.click(); });
    expect(writeText.mock.calls).toEqual([[output]]);
    expect(host.querySelector(".output-view-copy-status")?.textContent).toBe("Copied");

    writeText.mockRejectedValueOnce(new Error("Permission denied"));
    await act(async () => { copy.click(); });
    expect(writeText.mock.calls).toEqual([[output], [output]]);
    expect(host.querySelector(".output-view-copy-status")?.textContent).toBe("Copy failed: Permission denied");
  });

  it("closes from the Close button (#3512)", () => {
    const props = show();
    const close = host.querySelector<HTMLButtonElement>("button.output-view-close")!;
    expect(close.textContent).toBe("Close");
    act(() => close.click());
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });
});

describe("copying output over plain http (#4321)", () => {
  it("copies through execCommand where the page has no navigator.clipboard", async () => {
    const copied: string[] = [];
    let field = { value: "", style: {} as Record<string, string>, setAttribute: () => {}, select: () => {}, remove: () => {}, focus: () => {} };
    vi.stubGlobal("navigator", {});
    vi.stubGlobal("document", { createElement: () => field, body: { appendChild: () => {}, removeChild: () => {} }, activeElement: null, execCommand: () => { copied.push(field.value); return true; }, getSelection: () => null });
    await expect(copyOutputText("line one")).resolves.toBe("Copied");
    expect(copied).toEqual(["line one"]);
    vi.unstubAllGlobals();
  });
});
