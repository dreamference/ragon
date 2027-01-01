// @vitest-environment happy-dom
// The review pane's whole-file actions and its reading again (tracker #3551, #3381, #3387, #3401, #3391): Refresh and
// Read again show what changed since the last read, Accept all and Unstage all move every file shown, and Discard drops
// the comments so that none goes to the composer. The real pane over the real `bridge.git`, with the main process's git
// (desktop/electron/src/git.ts) replaced by one that keeps an index.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { act, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// The pane asks which host it is in as it renders: this is the desktop app's window, where git runs.
vi.hoisted(() => {
  window.ragonWindowType = "electron";
});

import { commentsMessage } from "./diff";
import { ReviewPane } from "./ReviewPane";
import { installMain, settled } from "./desktopMain.testkit";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

/** A message the window sent to the main process. */
type Message = { type: string } & Record<string, unknown>;

/** The thread's folder, inside the repository `ROOT`. */
const CWD = "/work/project/app";
const ROOT = "/work/project";
const CHANGED: [path: string, text: string][] = [
  ["a.txt", "first change"],
  ["b.txt", "second change"],
];

/**
 * The main process's git behind the preload's `window.electronBridge`: one repository, `ROOT`, whose working tree has
 * the files of `changed` (each a change to its second line), an index that `git/stage` fills and `git/unstage` empties,
 * and every message the window sent.
 */
function windowGit(changed: [path: string, text: string][] = CHANGED, unmerged: string[] = []) {
  const tree = new Map(changed);
  const index = new Set<string>();
  const sent: Message[] = [];
  const change = (path: string) =>
    `diff --git a/${path} b/${path}\n--- a/${path}\n+++ b/${path}\n@@ -1,2 +1,2 @@\n unchanged\n-the line as committed\n+${tree.get(path) ?? ""}`;
  const diff = (paths: string[]) => paths.map(change).join("\n");
  const status = () => ({
    root: ROOT,
    branch: "main",
    head: "9f2c4a7",
    upstream: "origin/main",
    ahead: 0,
    behind: 0,
    files: [
      ...[...tree.keys()].map((path) => ({ path, staged: index.has(path) ? "M" : ".", unstaged: index.has(path) ? "." : "M", from: null })),
      ...unmerged.map((path) => ({ path, staged: "U", unstaged: "U", from: null })),
    ],
  });
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      sent.push(message);
      switch (message.type) {
        case "git/missing": return null;
        case "git/repos": return [ROOT];
        case "editors/list": return [];
        case "git/status": return status();
        case "git/diff": {
          const scope = message.scope;
          const paths = [...tree.keys()].filter((path) => (scope === "unstaged" ? !index.has(path) : scope === "staged" ? index.has(path) : true));
          return { scope, diff: diff(paths), against: null };
        }
        case "git/stage": {
          for (const path of message.paths as string[]) index.add(path);
          return null;
        }
        case "git/unstage": {
          for (const path of message.paths as string[]) index.delete(path);
          return null;
        }
        default: return undefined;
      }
    },
  } as unknown as typeof window.electronBridge;
  return { tree, index, sent, of: (type: string) => sent.filter((message) => message.type === type) };
}

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
});

const noop = () => undefined;

/** The one button under `parent` whose text is `text`. */
function button(parent: string, text: string): HTMLButtonElement {
  const found = [...host.querySelectorAll<HTMLButtonElement>(`${parent} button`)].filter((entry) => entry.textContent === text);
  expect(found).toHaveLength(1);
  return found[0];
}

/** Presses `target`, as a click does. */
const click = (target: Element) => act(async () => (target as HTMLElement).click());
/** The files the pane shows, in order. */
const files = () => [...host.querySelectorAll(".review-file .file-name")].map((entry) => entry.textContent);
/** The text of each added line the pane shows, without its "+" button and its sign. */
const addedLines = () => [...host.querySelectorAll(".review-file .code.add")].map((cell) => cell.textContent!.slice(2));
/** The empty state's heading, once the pane has read the repository. */
const emptyHeading = () => host.querySelector(".review-empty h3")?.textContent;

/** The pane over the git `windowGit` installed, with what it gives the composer and the failures it reports kept. */
async function showPane(cwd = CWD) {
  const sent: string[] = [];
  const notices: unknown[] = [];
  const props: ComponentProps<typeof ReviewPane> = {
    cwd, threadId: "thread-1", turnDiff: null, airgapOn: false, layout: "unified", setLayout: noop, editor: null, setEditor: noop,
    refreshKey: 0, onComments: (text) => { sent.push(text); }, onRevertTurn: null, generateMessage: async () => "", forcePushDefault: false,
    notice: (failure) => { notices.push(failure); }, onOpenFile: null,
  };
  await act(async () => root.render(<ReviewPane {...props} />));
  return { sent, notices };
}

/** Comments on the line that shows `line`: its "+" opens the draft there, and Add comment keeps what was written. */
async function comment(line: string, text: string) {
  const cells = [...host.querySelectorAll<HTMLTableCellElement>(".review-file .code")].filter((cell) => cell.textContent?.endsWith(line));
  expect(cells).toHaveLength(1);
  await click(cells[0].querySelector(".add-comment")!);
  const field = host.querySelector<HTMLTextAreaElement>(".comment-draft textarea");
  expect(field).not.toBeNull();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, text);
    field!.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click(button(".comment-draft", "Add comment"));
}

describe("Review over real repository discovery", () => {
  // Bug #6978: enable strict expected failure when reproducing under load.
  (import.meta.env.VITE_REPRO_6978 === "1" ? it.fails : it)("explains the repository selector limit for a shared folder (#6138)", async () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "review-many-repos-"));
    try {
      for (let index = 0; index < 40; index++) {
        const name = `repo-${String(index).padStart(2, "0")}`;
        execFileSync("git", ["init", "-q", path.join(folder, name)]);
      }
      installMain(null);
      await showPane(folder);
      await vi.waitFor(() => expect(host.querySelectorAll('select[aria-label="Repository"] option')).toHaveLength(20));
      expect(host.textContent).toContain("Review shows up to 20 repositories.");
      expect(host.textContent).toContain("Open a repository’s folder in Work to review it directly.");
    } finally {
      await act(settled);
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });

  (import.meta.env.VITE_REPRO_6978 === "1" ? it.fails : it)("discovers Git initialized after opening Review when Refresh is clicked (#5988)", async () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "review-discovery-"));
    try {
      installMain(null);
      await showPane(folder);
      await vi.waitFor(() => expect(host.textContent).toContain("This folder is not in a git repository."));
      execFileSync("git", ["init", "-q", folder]);
      fs.writeFileSync(path.join(folder, "draft.txt"), "before the first commit\n");
      await click(host.querySelector('button[aria-label="Refresh"]')!);
      await vi.waitFor(() => expect(files()).toEqual(["draft.txt"]));
    } finally {
      await act(settled);
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });
});

describe("the review pane over the window's git", () => {
  it("limits Undo all to the visible files when some untracked files are omitted (#6141)", async () => {
    const git = windowGit();
    const bridge = window.electronBridge!;
    const send = bridge.sendMessageFromView.bind(bridge);
    bridge.sendMessageFromView = async (message) => {
      const answer = await send(message);
      return (message as Message).type === "git/diff"
        ? { ...(answer as object), omittedUntracked: 2 }
        : answer;
    };
    const confirm = vi.fn(() => true);
    vi.stubGlobal("confirm", confirm);
    try {
      await showPane();
      await vi.waitFor(() => expect(files()).toEqual(["a.txt", "b.txt"]));
      expect(host.textContent).toContain("2 untracked files are outside this preview.");
      await click(button(".review-all", "Undo shown files"));
      expect(confirm).toHaveBeenCalledWith(expect.stringContaining("every shown unstaged change"));
      expect(git.of("git/discard")[0].paths).toEqual(["a.txt", "b.txt"]);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("refreshes the Commit choices with the diff (#6405)", async () => {
    const git = windowGit();
    const bridge = window.electronBridge!;
    const send = bridge.sendMessageFromView.bind(bridge);
    const previous = { sha: "9f2c4a71", subject: "Previous HEAD", author: "Test", time: 1 };
    const next = { sha: "9f2c4a72", subject: "New external HEAD", author: "Test", time: 2 };
    let history = [previous];
    bridge.sendMessageFromView = async (message) =>
      (message as Message).type === "git/log" ? history : send(message);
    const choices = () => [...host.querySelectorAll(".commit-choice option")].map((entry) => entry.textContent);
    await showPane();
    await click(button(".review-scopes", "Commit"));
    await vi.waitFor(() => expect(choices()).toEqual(["HEAD: Previous HEAD"]));
    history = [next, previous];
    git.tree.set("new-head.txt", "new commit");
    await click(host.querySelector('button[aria-label="Refresh"]')!);
    await vi.waitFor(() => expect(files()).toContain("new-head.txt"));
    expect(choices()).toEqual(["HEAD: New external HEAD", "9f2c4a71 Previous HEAD"]);
  });

  it("hides the old files and their actions while a new scope loads (#6354)", async () => {
    windowGit();
    const bridge = window.electronBridge!;
    const send = bridge.sendMessageFromView.bind(bridge);
    let release!: () => void;
    const pending = new Promise<void>((resolve) => { release = resolve; });
    bridge.sendMessageFromView = async (message) => {
      const request = message as Message;
      if (request.type === "git/diff" && request.scope === "staged") await pending;
      return send(message);
    };
    await showPane();
    await vi.waitFor(() => expect(files()).toEqual(["a.txt", "b.txt"]));
    await click(button(".review-scopes", "Staged"));
    try {
      expect(files()).toEqual([]);
      expect(host.querySelector(".review-all")).toBeNull();
    } finally {
      await act(async () => release());
    }
    await vi.waitFor(() => expect(emptyHeading()).toBe("Nothing to review"));
  });

  it("reads the repository again on Refresh and shows the lines changed since the last read (tracker #3551)", async () => {
    const git = windowGit();
    const { notices } = await showPane();
    await vi.waitFor(() => expect(addedLines()).toEqual(["first change", "second change"]));
    // A file changes, and another one appears, while the pane shows its last read.
    git.tree.set("a.txt", "changed again");
    git.tree.set("c.txt", "a third file");
    expect(addedLines()).toEqual(["first change", "second change"]);
    const reads = git.of("git/diff").length;
    await click(host.querySelector<HTMLButtonElement>('button[aria-label="Refresh"]')!);
    expect(git.of("git/diff").length).toBe(reads + 1);
    await vi.waitFor(() => expect(files()).toEqual(["a.txt", "b.txt", "c.txt"]));
    expect(addedLines()).toEqual(["changed again", "second change", "a third file"]);
    expect(notices).toEqual([]);
  });

  it("reads the repository again on Read again and shows the file changed since the last read (tracker #3401)", async () => {
    const git = windowGit([]);
    const { notices } = await showPane();
    await vi.waitFor(() => expect(emptyHeading()).toBe("Nothing to review"));
    git.tree.set("a.txt", "changed on disk");
    const reads = git.of("git/diff").length;
    await click(button(".review-empty-actions", "Read again"));
    expect(git.of("git/diff").length).toBe(reads + 1);
    await vi.waitFor(() => expect(files()).toEqual(["a.txt"]));
    expect(addedLines()).toEqual(["changed on disk"]);
    expect(host.querySelector(".review-empty")).toBeNull();
    expect(notices).toEqual([]);
  });

  it("stages every changed file on Accept all (tracker #3381)", async () => {
    const git = windowGit();
    const { notices } = await showPane();
    await vi.waitFor(() => expect(files()).toEqual(["a.txt", "b.txt"]));
    await click(button(".review-all", "Accept all"));
    expect(git.of("git/stage")).toEqual([{ type: "git/stage", root: ROOT, paths: ["a.txt", "b.txt"] }]);
    // Nothing is left unstaged, and both files are in the Staged scope.
    await vi.waitFor(() => expect(emptyHeading()).toBe("Nothing to review"));
    expect(host.querySelector(".review-empty p")?.textContent).toBe("No changes.");
    await click(button(".review-scopes", "Staged"));
    await vi.waitFor(() => expect(files()).toEqual(["a.txt", "b.txt"]));
    expect(addedLines()).toEqual(["first change", "second change"]);
    expect(notices).toEqual([]);
  });

  it("unstages every file on Unstage all, leaving the index empty (tracker #3387)", async () => {
    const git = windowGit();
    git.index.add("a.txt");
    git.index.add("b.txt");
    const { notices } = await showPane();
    await vi.waitFor(() => expect(emptyHeading()).toBe("Nothing to review"));
    await click(button(".review-scopes", "Staged"));
    await vi.waitFor(() => expect(files()).toEqual(["a.txt", "b.txt"]));
    await click(button(".review-all", "Unstage all"));
    expect(git.of("git/unstage")).toEqual([{ type: "git/unstage", root: ROOT, paths: ["a.txt", "b.txt"] }]);
    // The index is empty: nothing is left in the Staged scope, and both files are back among the unstaged ones.
    await vi.waitFor(() => expect(files()).toEqual([]));
    expect(emptyHeading()).toBe("Nothing to review");
    expect(host.querySelector(".review-empty p")?.textContent).toBe("No changes.");
    await click(button(".review-scopes", "Unstaged"));
    await vi.waitFor(() => expect(files()).toEqual(["a.txt", "b.txt"]));
    expect(notices).toEqual([]);
  });

  it("drops every comment on Discard, so that none of them goes to the composer (tracker #3391)", async () => {
    windowGit();
    const { sent, notices } = await showPane();
    await vi.waitFor(() => expect(files()).toEqual(["a.txt", "b.txt"]));
    await comment("first change", "the first note");
    await comment("second change", "the second note");
    expect(host.querySelectorAll(".review-comment")).toHaveLength(2);
    expect(host.querySelector(".review-send span")?.textContent).toBe("2 comments");
    await click(button(".review-send", "Discard"));
    expect(host.querySelector(".review-send")).toBeNull();
    expect(host.querySelectorAll(".review-comment")).toHaveLength(0);
    expect(sent).toEqual([]);
    // What is written after that is sent alone.
    await comment("first change", "the later note");
    await click(button(".review-send", "Send to the composer"));
    expect(sent).toEqual([commentsMessage([{ path: "a.txt", line: 2, side: "new", quote: "first change", text: "the later note" }])]);
    expect(notices).toEqual([]);
  });
});

it("lists an unmerged file even with no ordinary hunks (bug #5914)", async () => {
  windowGit([], ["conflicted.txt"]);
  await showPane();
  await vi.waitFor(() => expect(host.textContent).toContain("Unmerged"));
  expect(host.textContent).toContain("conflicted.txt");
  expect(emptyHeading()).toBeUndefined();
});
