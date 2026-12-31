// @vitest-environment happy-dom
// The review pane's Accept, Unstage and Unstage hunk in the desktop app (DESKTOP_PARITY §2.5), from the control to the
// request the main process receives and the index it leaves. The main process is a stand-in with an index of its own.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GitScope } from "./bridge";
import { ReviewPane, type ReviewScope } from "./ReviewPane";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

/** A changed file: its path, the `index` line git prints for it, and its hunks, each as `git diff` prints it from its `@@` line on. */
type Change = { path: string; index: string; hunks: string[] };

/** What the pane's git sends over the bridge, as far as the stand-in answers it. */
type Message =
  | { type: "git/missing" }
  | { type: "git/repos"; cwd: string }
  | { type: "git/log" | "git/changes"; root: string }
  | { type: "editors/list" }
  | { type: "git/status"; root: string }
  | { type: "git/diff"; root: string; scope: GitScope; commit: string | null }
  | { type: "git/stage" | "git/unstage"; root: string; paths: string[] }
  | { type: "git/apply"; root: string; patch: string; cached?: boolean; reverse?: boolean; index?: boolean; zeroContext?: boolean };

/** The messages that change the repository; the rest only read it. */
const WRITES = ["git/stage", "git/unstage", "git/discard", "git/apply"];

const FIRST = "@@ -1,3 +1,4 @@\n one\n-two\n+TWO\n+2bis\n three";
const SECOND = "@@ -20,3 +21,4 @@\n twenty\n-twenty-one\n+TWENTY_ONE\n+21bis\n twenty-two";
const A_TXT: Change = { path: "src/a.txt", index: "index 0000000..1111111 100644", hunks: ["@@ -1,3 +1,3 @@\n one\n-two\n+TWO\n three"] };
const B_TXT: Change = { path: "src/b.txt", index: "index 2222222..3333333 100644", hunks: ["@@ -10,3 +10,4 @@\n ten\n-eleven\n+ELEVEN\n+eleven and a half\n twelve"] };
const APP_TS: Change = { path: "src/app.ts", index: "index 1a2b3c4..5d6e7f8 100644", hunks: [FIRST, SECOND] };
/** The second hunk of `src/app.ts` as a patch of its own: what Unstage hunk hands to `git apply --cached --reverse`. */
const SECOND_PATCH = `diff --git a/${APP_TS.path} b/${APP_TS.path}\n${APP_TS.index}\n--- a/${APP_TS.path}\n+++ b/${APP_TS.path}\n${SECOND}\n`;

/** The hunks of a patch, each from its `@@` line to the line before the next. */
const hunksOf = (patch: string) => {
  const hunks: string[] = [];
  for (const line of patch.replace(/\n$/, "").split("\n")) {
    if (line.startsWith("@@ ")) hunks.push(line);
    else if (hunks.length > 0) hunks[hunks.length - 1] += `\n${line}`;
  }
  return hunks;
};

/**
 * The main process behind the pane's git, with a repository of its own: each file's hunks are in the work
 * tree, and the index holds those of the `staged` paths. It answers the reads from these, does to the index
 * and the work tree what stage, unstage and apply do, and keeps every message it is sent. The `unborn`
 * repositories stand beside it, with the same files and no commit yet.
 */
function fakeMain(changes: Change[], staged: string[] = [], head: string | null = "1a2b3c4", unborn: string[] = []) {
  // Its own copy of `changes`: what apply does to a file stays in this repository, not in the caller's.
  const tree = changes.map((file): Change => ({ ...file, hunks: [...file.hunks] }));
  const index = new Map<string, Set<string>>(tree.filter((file) => staged.includes(file.path)).map((file): [string, Set<string>] => [file.path, new Set(file.hunks)]));
  const sent: Message[] = [];
  const stagedOf = (file: Change) => index.get(file.path) ?? new Set<string>();
  const patch = (file: Change, hunks: string[]) => (hunks.length > 0 ? [`diff --git a/${file.path} b/${file.path}`, file.index, `--- a/${file.path}`, `+++ b/${file.path}`, ...hunks].join("\n") + "\n" : "");
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      sent.push(message);
      switch (message.type) {
        case "git/missing": return null;
        case "git/repos": return ["/w", ...unborn];
        case "git/log": return [{ sha: "1a2b3c4", subject: "first" }];
        case "git/changes": return { added: 0, removed: 0 };
        case "editors/list": return [];
        case "git/status":
          return {
            root: message.root, branch: "main", head: unborn.includes(message.root) ? null : head, upstream: "origin/main", ahead: 0, behind: 0,
            files: tree.map((file) => ({ path: file.path, staged: stagedOf(file).size > 0 ? "M" : ".", unstaged: file.hunks.length > stagedOf(file).size ? "M" : ".", from: null })),
          };
        case "git/diff": {
          const { scope } = message;
          const shown = (file: Change) => file.hunks.filter((hunk) => (scope === "staged" ? stagedOf(file).has(hunk) : scope === "unstaged" ? !stagedOf(file).has(hunk) : true));
          return { scope, diff: tree.map((file) => patch(file, shown(file))).join(""), against: scope === "staged" || scope === "unstaged" ? null : "main" };
        }
        case "git/stage":
          for (const path of message.paths) index.set(path, new Set(tree.find((file) => file.path === path)?.hunks));
          return null;
        case "git/unstage":
          for (const path of message.paths) index.delete(path);
          return null;
        case "git/apply": {
          // As `git apply` does: `--cached` the index, `--index` the index and the work tree, neither the work tree alone; `--reverse` takes out.
          const path = /^\+\+\+ b\/(.+)$/m.exec(message.patch)?.[1] ?? "";
          const file = tree.find((entry) => entry.path === path);
          const toIndex = message.cached === true || message.index === true;
          const toTree = message.index === true || !toIndex;
          for (const hunk of hunksOf(message.patch)) {
            if (toIndex) {
              const kept = index.get(path) ?? new Set<string>();
              if (message.reverse) kept.delete(hunk); else kept.add(hunk);
              index.set(path, kept);
            }
            if (toTree && file) file.hunks = message.reverse ? file.hunks.filter((entry) => entry !== hunk) : [...file.hunks, hunk];
          }
          return null;
        }
      }
    },
  } as unknown as typeof window.electronBridge;
  return {
    /** The messages that change the repository. */
    writes: () => sent.filter((message) => WRITES.includes(message.type)),
    /** The scopes a repository's diff was asked for. */
    asked: (root: string) => sent.flatMap((message) => (message.type === "git/diff" && message.root === root ? [message.scope] : [])),
    /** The index: each path with staged changes, and the `@@` line of each of its staged hunks. */
    staged: () => Object.fromEntries([...index].filter(([, hunks]) => hunks.size > 0).map(([path, hunks]): [string, string[]] => [path, [...hunks].map((hunk) => hunk.split("\n")[0])])),
  };
}

const noop = () => undefined;
let host: HTMLDivElement;
let root: Root;
let notice: ReturnType<typeof vi.fn<(error: unknown) => void>>;

beforeEach(() => {
  window.ragonWindowType = "electron";
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  notice = vi.fn();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
});

async function mount(initialScope?: ReviewScope) {
  await act(async () => {
    root.render(<ReviewPane initialScope={initialScope} cwd="/w" threadId="thread-1" turnDiff={null} airgapOn={false} layout="unified" setLayout={noop} editor={null} setEditor={noop} refreshKey={0} onComments={noop} onRevertTurn={null} generateMessage={async () => ""} forcePushDefault={false} notice={notice} onOpenFile={null} />);
  });
}

const button = (within: Element | null | undefined, label: string) => [...(within?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((entry) => entry.textContent === label);
const scope = (label: string) => button(host.querySelector(".review-scopes"), label);
const file = (path: string) => [...host.querySelectorAll(".review-file")].find((section) => section.querySelector(".file-name")?.textContent === path);
const hunk = (at: number) => host.querySelectorAll(".review-hunk")[at];
const fileNames = () => [...host.querySelectorAll(".review-file .file-name")].map((node) => node.textContent);
const hunkHeaders = () => [...host.querySelectorAll(".review-hunk .hunk-header code")].map((node) => node.textContent);
/** Waits until the pane lists just these files, as a user watches it read the repository again. */
const shows = (paths: string[]) => vi.waitFor(() => expect(fileNames()).toEqual(paths));

/** Presses a button once it is on screen: the pane may still be reading the repository. */
async function press(find: () => HTMLButtonElement | undefined) {
  await vi.waitFor(() => expect(find()).toBeDefined());
  await act(async () => find()!.click());
}

describe("Accept, Unstage and Unstage hunk in the desktop app", () => {
  it("keeps commit-dependent actions disabled before the first commit (#5920)", async () => {
    fakeMain([A_TXT], [A_TXT.path], null);
    await mount();
    await press(() => scope("Staged"));
    await shows([A_TXT.path]);
    expect(button(host, "Push")?.disabled).toBe(true);
    expect(button(host, "Pull request")?.disabled).toBe(true);
    expect(scope("Commit")?.disabled).toBe(true);
  });

  it("leaves Commit and Branch when the repository chosen has no commit yet (#5920)", async () => {
    const main = fakeMain([A_TXT], [], "1a2b3c4", ["/new"]);
    await mount();
    for (const label of ["Commit", "Branch"]) {
      await vi.waitFor(() => expect(scope(label)?.disabled).toBe(false));
      await press(() => scope(label));
      const chooser = host.querySelector<HTMLSelectElement>('select[aria-label="Repository"]')!;
      const choose = (repo: string) => act(async () => {
        chooser.value = repo;
        chooser.dispatchEvent(new Event("change", { bubbles: true }));
      });
      await choose("/new");
      await vi.waitFor(() => expect(scope("Unstaged")?.getAttribute("aria-pressed")).toBe("true"));
      expect(scope(label)?.disabled).toBe(true);
      await shows([A_TXT.path]);
      await choose("/w");
    }
    expect(new Set(main.asked("/new"))).toEqual(new Set(["unstaged"]));
  });

  it("offers Commit and Branch from Last turn once the repository has a commit (#5920)", async () => {
    fakeMain([A_TXT]);
    await mount("turn");
    await vi.waitFor(() => expect(scope("Commit")?.disabled).toBe(false));
    expect(scope("Branch")?.disabled).toBe(false);
    expect(scope("Last turn")?.getAttribute("aria-pressed")).toBe("true");
  });

  it("stages only the file whose Accept was pressed, of two changed files (test gap #3369)", async () => {
    const main = fakeMain([A_TXT, B_TXT]);
    await mount();
    await shows(["src/a.txt", "src/b.txt"]);
    await press(() => button(file("src/b.txt"), "Accept"));
    await shows(["src/a.txt"]);
    expect(main.writes()).toEqual([{ type: "git/stage", root: "/w", paths: ["src/b.txt"] }]);
    expect(main.staged()).toEqual({ "src/b.txt": ["@@ -10,3 +10,4 @@"] });
    // The Staged scope, read from the index, lists that file and only that one.
    await press(() => scope("Staged"));
    await shows(["src/b.txt"]);
    expect(main.writes()).toHaveLength(1);
    expect(notice).not.toHaveBeenCalled();
  });

  it("in the Staged scope, takes only that file out of the index when Unstage is pressed (test gap #3373)", async () => {
    const main = fakeMain([A_TXT, B_TXT], ["src/a.txt", "src/b.txt"]);
    await mount();
    await press(() => scope("Staged"));
    await press(() => button(file("src/b.txt"), "Unstage"));
    await shows(["src/a.txt"]);
    expect(main.writes()).toEqual([{ type: "git/unstage", root: "/w", paths: ["src/b.txt"] }]);
    expect(main.staged()).toEqual({ "src/a.txt": ["@@ -1,3 +1,3 @@"] });
    expect(notice).not.toHaveBeenCalled();
  });

  it("takes one staged hunk out of the index, and leaves the file's other hunk staged (test gap #3378)", async () => {
    const main = fakeMain([APP_TS], ["src/app.ts"]);
    await mount();
    await press(() => scope("Staged"));
    await vi.waitFor(() => expect(hunkHeaders()).toEqual(["@@ -1,3 +1,4 @@", "@@ -20,3 +21,4 @@"]));
    await press(() => button(hunk(1), "Unstage hunk"));
    await vi.waitFor(() => expect(hunkHeaders()).toEqual(["@@ -1,3 +1,4 @@"]));
    expect(main.writes()).toEqual([{ type: "git/apply", root: "/w", patch: SECOND_PATCH, cached: true, reverse: true }]);
    expect(main.staged()).toEqual({ "src/app.ts": ["@@ -1,3 +1,4 @@"] });
    expect(notice).not.toHaveBeenCalled();
  });
});
