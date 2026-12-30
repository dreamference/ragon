// @vitest-environment happy-dom
// The review pane's file controls (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.5), driven as the user
// reaches them in the desktop app: a file folded and unfolded, its name opened in the editor, a line
// Ctrl+clicked open at its line, a file opened in a tab, the viewed mark that holds until the file
// changes, and a review finding's Open the file. Two stand-ins, for what is not the pane's: the window's
// bridge for the main process (git is read and the editor opened by the message the pane really sends)
// and the pane's `onOpenFile` for the app's tab (by the call the pane makes) (tracker #3395, #3397,
// #3557, #3393, #3554).
import { act, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Finding } from "./findings";
import { ReviewPane } from "./ReviewPane";
import { resetChatRepos } from "./repos";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const ROOT = "/w";

/** `src/app.ts`, modified: ` import x` (10), `-old` (11), `+added` (11), ` ctx` (12). */
const changed = (added: string) =>
  ["diff --git a/src/app.ts b/src/app.ts", "index 1111111..2222222 100644", "--- a/src/app.ts", "+++ b/src/app.ts", "@@ -10,3 +10,3 @@", " import x", "-old", `+${added}`, " ctx"].join("\n");
/** `src/util.ts`, modified: ` keep` (1), `+extra` (2). */
const OTHER = ["diff --git a/src/util.ts b/src/util.ts", "index 4444444..5555555 100644", "--- a/src/util.ts", "+++ b/src/util.ts", "@@ -1,1 +1,2 @@", " keep", "+extra"].join("\n");
/** `gone.txt`, deleted: `-byee` (1). */
const REMOVED = ["diff --git a/gone.txt b/gone.txt", "deleted file mode 100644", "index 3333333..0000000", "--- a/gone.txt", "+++ /dev/null", "@@ -1,1 +0,0 @@", "-byee"].join("\n");
const diffOf = (added: string) => [changed(added), OTHER, REMOVED].join("\n");

/** A message the pane sent to the main process. */
type Message = { type: string } & Record<string, unknown>;

let host: HTMLDivElement;
let root: Root;
let sent: Message[];
let notices: unknown[];
/** What the repository's top is (what `git/repos` answers). */
let repos: string[];
/** What `git/diff` answers: the folder's diff as git prints it. */
let diff: string;

beforeEach(() => {
  window.ragonWindowType = "electron";
  sent = [];
  notices = [];
  repos = [ROOT];
  diff = diffOf("new");
  Object.defineProperty(window, "electronBridge", {
    configurable: true,
    value: {
      sendMessageFromView: async (message: Message) => {
        sent.push(message);
        switch (message.type) {
          case "git/repos": return repos;
          case "git/missing": return null;
          case "git/status": return { root: ROOT, branch: "main", head: "1a2b3c4", upstream: null, ahead: 0, behind: 0, files: [] };
          case "git/diff": return { scope: message.scope, diff, against: null };
          case "editors/list": return [{ id: "vscode", name: "Visual Studio Code", command: "code" }];
          default: return null;
        }
      },
    },
  });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Reflect.deleteProperty(window, "electronBridge");
  Reflect.deleteProperty(window, "ragonWindowType");
  resetChatRepos();
  vi.unstubAllGlobals();
});

type PaneProps = ComponentProps<typeof ReviewPane>;
const noop = () => undefined;
/** What the pane raised, for the test to see: nothing, when all went well. */
const notice = (error: unknown) => notices.push(error);
/** The messages of one kind the pane sent, in order. */
const asked = (type: string) => sent.filter((message) => message.type === type);
/** The pane's block for one changed file. */
const fileBlock = (path: string) => [...host.querySelectorAll<HTMLElement>(".review-file")].find((entry) => entry.querySelector(".file-name")!.textContent === path)!;
/** The file's fold button, named for what a click does next. */
const foldButton = (path: string) => fileBlock(path).querySelector<HTMLButtonElement>("header > button[aria-label='Collapse'], header > button[aria-label='Expand']")!;
const diffTable = (path: string) => fileBlock(path).querySelector(".diff-table");
/** The file's button that opens it in a tab of its own. */
const tabButton = (path: string) => fileBlock(path).querySelector<HTMLButtonElement>('header > button[title="Open in a tab"]');
const click = (element: HTMLElement) => act(() => element.click());

function show(over: Partial<PaneProps> = {}): PaneProps {
  const props: PaneProps = {
    cwd: ROOT, threadId: "thread-1", turnDiff: null, airgapOn: false, layout: "unified", setLayout: noop,
    editor: "vscode", setEditor: noop, refreshKey: 0, onComments: noop, onRevertTurn: null,
    generateMessage: async () => "", forcePushDefault: false, notice, onOpenFile: null, ...over,
  };
  act(() => root.render(<ReviewPane {...props} />));
  return props;
}

/** The pane shown again after a turn ended, so it reads the repository again. */
const reread = (props: PaneProps, refreshKey: number) => act(() => root.render(<ReviewPane {...props} refreshKey={refreshKey} />));

/** Lets the pane's reads of the repository answer, then checks the pane raised nothing. */
const settle = async () => {
  await act(async () => { await new Promise((done) => setTimeout(done, 0)); });
  expect(notices).toEqual([]);
};

describe("large diffs in Web Review", () => {
  it.each([false, true])("shows a large file and its truncation notice outside diff lines (partial patch: %s, bug #5884)", async (partial) => {
    delete window.ragonWindowType;
    const cwd = "/work/chat-repos/team/tool/web-01234567";
    const path = "large.txt";
    const cut = "(cut: open the file to see all)";
    const patch = partial
      ? [`diff --git a/${path} b/${path}`, `--- a/${path}`, `+++ b/${path}`, "@@ -1,2 +1,3 @@", ` ${cut}`, "+visible change", cut].join("\n")
      : cut;
    const entries = [{ path, added: 10, removed: 1 }];
    const fetcher = vi.fn(async (url: string) => {
      if (url.startsWith("/api/repos/state?")) return Response.json({ branch: "main", uncommitted: entries });
      if (url.startsWith("/api/repos/diff?")) {
        return Response.json(url.includes("path=") ? { path, diff: patch } : entries);
      }
      return new Response("{}", { status: 404 });
    });
    vi.stubGlobal("fetch", fetcher);
    show({ cwd });
    await settle();
    expect(fetcher).toHaveBeenCalledWith(
      "/api/repos/diff?thread=01234567&scope=uncommitted&path=large.txt", undefined);
    const card = fileBlock(path);
    expect(card).toBeDefined();
    if (partial) {
      expect(diffTable(path)?.textContent).toContain("visible change");
      expect(diffTable(path)?.textContent).toContain(cut);
      expect([...diffTable(path)!.querySelectorAll("tr")]).toHaveLength(2);
    } else {
      expect(diffTable(path)).toBeNull();
    }
    expect(card.querySelector("p")?.textContent).toContain("Diff truncated");
  });
});

describe("a file folded and unfolded in the review pane", () => {
  it("hides the file's diff on Collapse and brings it back on Expand, leaving the other files as they are", async () => {
    show();
    await settle();
    expect(host.querySelectorAll(".review-file")).toHaveLength(3);
    expect(foldButton("src/app.ts").getAttribute("aria-label")).toBe("Collapse");
    expect(diffTable("src/app.ts")?.textContent).toContain("new");
    const reads = asked("git/diff").length;

    click(foldButton("src/app.ts"));
    expect(diffTable("src/app.ts")).toBeNull();
    expect(fileBlock("src/app.ts").querySelector(".review-hunk")).toBeNull();
    expect(foldButton("src/app.ts").getAttribute("aria-label")).toBe("Expand");
    expect(fileBlock("src/app.ts").querySelector(".file-name")!.textContent).toBe("src/app.ts");
    expect(diffTable("src/util.ts")).not.toBeNull();
    expect(diffTable("gone.txt")).not.toBeNull();

    click(foldButton("src/app.ts"));
    expect(diffTable("src/app.ts")?.textContent).toContain("new");
    expect(foldButton("src/app.ts").getAttribute("aria-label")).toBe("Collapse");
    // Folding is the pane's own: git was not asked again.
    expect(asked("git/diff")).toHaveLength(reads);
  });

  it("folds from the header's free space and unfolds from the header itself, but not from its line counts", async () => {
    show();
    await settle();

    click(fileBlock("src/app.ts").querySelector<HTMLElement>("header .spacer")!);
    expect(diffTable("src/app.ts")).toBeNull();
    expect(diffTable("src/util.ts")).not.toBeNull();

    click(fileBlock("src/app.ts").querySelector<HTMLElement>("header .diffstat")!);
    expect(diffTable("src/app.ts")).toBeNull();

    click(fileBlock("src/app.ts").querySelector<HTMLElement>("header")!);
    expect(diffTable("src/app.ts")).not.toBeNull();
  });
});

describe("a changed file opened in the editor", () => {
  it("opens the file at its top when its name is clicked, in the chosen editor", async () => {
    show({ editor: "vscode" });
    await settle();
    const name = fileBlock("src/app.ts").querySelector<HTMLButtonElement>("button.file-name")!;
    expect(name.textContent).toBe("src/app.ts");
    expect(name.getAttribute("title")).toBe("Open in the editor");
    expect(name.getAttribute("data-path")).toBe("/w/src/app.ts");
    click(name);
    expect(asked("editor/open")).toEqual([{ type: "editor/open", root: "/w", path: "src/app.ts", line: null, editor: "vscode" }]);
  });

  it.each(["ctrlKey", "metaKey"] as const)("opens it at that line when a line of its diff is %s+clicked, and not on a plain click", async (key) => {
    show({ editor: null });
    await settle();
    const added = fileBlock("src/app.ts").querySelector<HTMLElement>("td.code.add")!;
    expect(added.closest("tr")!.querySelectorAll("td.ln")[1].textContent).toBe("11");
    act(() => { added.dispatchEvent(new MouseEvent("click", { bubbles: true })); });
    expect(asked("editor/open")).toEqual([]);
    const modifiers: MouseEventInit = key === "ctrlKey" ? { ctrlKey: true } : { metaKey: true };
    act(() => { added.dispatchEvent(new MouseEvent("click", { bubbles: true, ...modifiers })); });
    expect(asked("editor/open")).toEqual([{ type: "editor/open", root: "/w", path: "src/app.ts", line: 11, editor: null }]);
  });
});

describe("a changed file opened in a tab", () => {
  it("opens the file under the repository's top in a tab of its own, at its top, and asks no editor", async () => {
    const openFile = vi.fn();
    show({ onOpenFile: openFile });
    await settle();
    expect(tabButton("src/app.ts")!.getAttribute("aria-label")).toBe("Open src/app.ts in a tab");
    click(tabButton("src/app.ts")!);
    expect(openFile).toHaveBeenCalledTimes(1);
    expect(openFile).toHaveBeenCalledWith("/w/src/app.ts", null);
    expect(asked("editor/open")).toEqual([]);
  });

  it("joins the top and the path with one separator when the top ends in one", async () => {
    repos = ["/w/"];
    const openFile = vi.fn();
    show({ onOpenFile: openFile });
    await settle();
    expect(fileBlock("src/app.ts").querySelector("button.file-name")!.getAttribute("data-path")).toBe("/w/src/app.ts");
    click(tabButton("src/app.ts")!);
    expect(openFile).toHaveBeenCalledWith("/w/src/app.ts", null);
  });

  it("offers no tab for a deleted file, and none at all without a tab to open it in", async () => {
    show({ onOpenFile: vi.fn() });
    await settle();
    expect(host.querySelectorAll(".review-file")).toHaveLength(3);
    expect(host.querySelectorAll('button[title="Open in a tab"]')).toHaveLength(2);
    expect(fileBlock("gone.txt").querySelector(".file-status")!.textContent).toBe("deleted");
    expect(tabButton("gone.txt")).toBeNull();
    show({ onOpenFile: null });
    expect(host.querySelectorAll(".review-file")).toHaveLength(3);
    expect(host.querySelectorAll('button[title="Open in a tab"]')).toHaveLength(0);
  });
});

describe("a file marked viewed", () => {
  /** The file's Viewed mark. */
  const viewedMark = (path: string) => fileBlock(path).querySelector<HTMLInputElement>(".viewed-mark input")!;
  const mark = (path: string) => act(async () => { viewedMark(path).click(); });

  it("folds the file, and unfolds it when the mark is taken off again", async () => {
    show();
    await settle();
    expect(viewedMark("src/app.ts").checked).toBe(false);
    expect(viewedMark("src/app.ts").closest("label")!.getAttribute("title")).toBe("Mark as viewed: folded until it changes");
    await mark("src/app.ts");
    expect(diffTable("src/app.ts")).toBeNull();
    expect(viewedMark("src/app.ts").checked).toBe(true);
    expect(fileBlock("src/app.ts").className).toBe("review-file viewed");
    expect(foldButton("src/app.ts").getAttribute("aria-label")).toBe("Expand");
    expect(viewedMark("src/util.ts").checked).toBe(false);
    await mark("src/app.ts");
    expect(diffTable("src/app.ts")?.textContent).toContain("new");
    expect(viewedMark("src/app.ts").checked).toBe(false);
    expect(fileBlock("src/app.ts").className).toBe("review-file");
    expect(foldButton("src/app.ts").getAttribute("aria-label")).toBe("Collapse");
  });

  it("keeps it folded while a read finds it unchanged, and shows it open and unmarked once it changes", async () => {
    const props = show();
    await settle();
    const reads = asked("git/diff").length;
    await mark("src/app.ts");
    expect(diffTable("src/app.ts")).toBeNull();
    expect(diffTable("src/util.ts")).not.toBeNull();

    // A turn ends; the file is as it was.
    reread(props, 1);
    await settle();
    expect(asked("git/diff")).toHaveLength(reads + 1);
    expect(diffTable("src/app.ts")).toBeNull();
    expect(viewedMark("src/app.ts").checked).toBe(true);
    expect(fileBlock("src/app.ts").className).toBe("review-file viewed");

    // A turn ends after the file changed.
    diff = diffOf("changed");
    reread(props, 2);
    await settle();
    expect(asked("git/diff")).toHaveLength(reads + 2);
    expect(diffTable("src/app.ts")?.textContent).toContain("changed");
    expect(viewedMark("src/app.ts").checked).toBe(false);
    expect(fileBlock("src/app.ts").className).toBe("review-file");
    expect(foldButton("src/app.ts").getAttribute("aria-label")).toBe("Collapse");
  });
});

describe("a review finding's Open the file", () => {
  /** On new lines 11 and 12 of `src/app.ts`, which the diff shows: its card stands under line 11. */
  const onShownLines: Finding = { title: "Close the handle", body: "The handle leaks on the error path.", path: "/w/src/app.ts", start: 11, end: 12 };
  /** On lines this diff does not show: listed above the files. */
  const offTheDiff: Finding = { title: "Name the constant", body: "", path: "/w/src/gone.txt", start: 40, end: 42 };
  const openTheFile = (card: Element) => [...card.querySelectorAll<HTMLButtonElement>(".buttons button")].find((button) => button.textContent === "Open the file");

  it("#5887 anchors a finding inline in a multi-repository last-turn diff", async () => {
    repos = ["/w/api", "/w/web"];
    const turnDiff = changed("new").replaceAll("src/app.ts", "web/src/app.ts");
    show({ initialScope: "turn", turnDiff, findings: [{ ...onShownLines, path: "/w/web/src/app.ts" }] });
    await settle();
    const repo = host.querySelector<HTMLSelectElement>('select[aria-label="Repository"]')!;
    expect(repo.options).toHaveLength(3);
    await act(async () => {
      repo.value = "/w/web";
      repo.dispatchEvent(new Event("change", { bubbles: true }));
    });
    const file = fileBlock("web/src/app.ts");
    expect(file).toBeDefined();
    expect(file.querySelector(".review-finding")?.closest("tr")?.previousElementSibling?.querySelectorAll("td.ln")[1]?.textContent).toBe("11");
  });

  it("opens the file the finding names, at its first line", async () => {
    const openFile = vi.fn();
    show({ onOpenFile: openFile, findings: [onShownLines] });
    await settle();
    const card = fileBlock("src/app.ts").querySelector(".review-finding")!;
    expect(card.className).toBe("review-finding");
    expect(card.querySelector(".review-finding-where")!.textContent).toBe("src/app.ts:11-12");
    // The card stands under the line it opens: the added line's row, numbered 11 on the new side.
    expect(card.closest("tr")!.previousElementSibling!.querySelectorAll("td.ln")[1].textContent).toBe("11");
    click(openTheFile(card)!);
    expect(openFile).toHaveBeenCalledTimes(1);
    expect(openFile).toHaveBeenCalledWith("/w/src/app.ts", 11);
    expect(asked("editor/open")).toEqual([]);
  });

  it("opens it from a finding on lines the diff does not show as well", async () => {
    const openFile = vi.fn();
    show({ onOpenFile: openFile, findings: [offTheDiff] });
    await settle();
    const card = host.querySelector(".review-findings-elsewhere .review-finding")!;
    expect(card.querySelector(".review-finding-where")!.textContent).toBe("src/gone.txt:40-42");
    click(openTheFile(card)!);
    expect(openFile).toHaveBeenCalledTimes(1);
    expect(openFile).toHaveBeenCalledWith("/w/src/gone.txt", 40);
  });

  it("has no Open the file when the app opened no tab to put it in", async () => {
    show({ findings: [onShownLines, offTheDiff] });
    await settle();
    expect(host.querySelectorAll(".review-finding")).toHaveLength(2);
    expect([...host.querySelectorAll(".review-finding .buttons button")].map((button) => button.textContent)).toEqual(["Send to the composer", "Send to the composer"]);
  });
});
