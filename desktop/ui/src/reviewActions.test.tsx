// @vitest-environment happy-dom
// The review pane's own buttons against real repositories (tracker #3371, #3375, #3384, #3399, #3560): the pane is
// rendered as the desktop window renders it and its bridge calls go to the main process's git code (electron/src/git.ts)
// on scratch repositories in temporary folders with their own HOME, so a click is tested down to the file on disk or
// the commit that reached the remote. Nothing outside the temporary folders is read or written.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { act, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import * as realGit from "../../electron/src/git";
import { inflight, installMain, settled, sent } from "./desktopMain.testkit";
import { ReviewPane } from "./ReviewPane";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-review-home-"));
const saved = { HOME: process.env.HOME, GIT_CONFIG_GLOBAL: process.env.GIT_CONFIG_GLOBAL, GIT_CONFIG_NOSYSTEM: process.env.GIT_CONFIG_NOSYSTEM };
beforeAll(() => {
  process.env.HOME = scratchHome;
  process.env.GIT_CONFIG_GLOBAL = path.join(scratchHome, ".gitconfig");
  process.env.GIT_CONFIG_NOSYSTEM = "1";
  fs.writeFileSync(process.env.GIT_CONFIG_GLOBAL, "[user]\n\tname = Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n");
});
afterAll(() => {
  for (const [key, value] of Object.entries(saved)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  fs.rmSync(scratchHome, { recursive: true, force: true });
});

const run = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, encoding: "utf8", env: realGit.gitEnv() });
const LINES = Array.from({ length: 40 }, (_, index) => `line ${index + 1}`);
const read = (root: string, name: string) => fs.readFileSync(path.join(root, name), "utf8");
const noop = () => undefined;
/** The window's confirm box, answered with `answer` (happy-dom has none). */
const confirming = (answer: boolean) => { const box = vi.fn(() => answer); window.confirm = box; return box; };

/** One committed 40-line file a.txt and a second committed file b.txt. */
function repo(): string {
  const root = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-review-")));
  run(root, "init", "-q");
  fs.writeFileSync(path.join(root, "a.txt"), LINES.join("\n") + "\n");
  fs.writeFileSync(path.join(root, "b.txt"), "bee\n");
  run(root, "add", ".");
  run(root, "commit", "-q", "-m", "first");
  return root;
}
/** a.txt with its lines 2 and 36 changed (two hunks), b.txt changed too. */
function edit(root: string): { two: string } {
  const edited = [...LINES];
  edited[1] = "line 2 changed";
  edited[35] = "line 36 changed";
  fs.writeFileSync(path.join(root, "a.txt"), edited.join("\n") + "\n");
  fs.writeFileSync(path.join(root, "b.txt"), "bee changed\n");
  return { two: edited.join("\n") + "\n" };
}

let host: HTMLDivElement;
let root: Root;
const dirs: string[] = [];
const scratch = (dir: string) => (dirs.push(dir), dir);
beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  window.ragonWindowType = "electron";
  // The page's own bridge (bridge.ts) sends to the main process; the stand-in for it answers from the real git code.
  installMain(null);
});
afterEach(async () => {
  act(() => root.unmount());
  await settled();
  host.remove();
  vi.restoreAllMocks();
  Reflect.deleteProperty(window, "ragonWindowType");
  Reflect.deleteProperty(window, "electronBridge");
  sent.length = 0;
  for (const dir of dirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true });
});

/** Polls `ready` (no fixed wait) until it holds, a moment at a time, for at most 20 s. */
const until = async (ready: () => boolean, what: string) => {
  const end = Date.now() + 20_000;
  while (!ready()) {
    if (Date.now() > end) throw new Error(`never happened: ${what}; the pane shows: ${host.textContent}`);
    await act(async () => { await new Promise((done) => setTimeout(done, 5)); });
  }
};
/** How many reads of the diff the pane has asked for and had answered. */
const reads = () => sent.filter((message) => message.type === "git/diff").length;
const show = async (cwd: string, notice: (error: unknown) => void = noop, extra: Partial<Parameters<typeof ReviewPane>[0]> = {}) => {
  const element: ReactElement = (
    <ReviewPane cwd={cwd} threadId={null} turnDiff={null} airgapOn={false} layout="unified" setLayout={noop} editor={null} setEditor={noop} refreshKey={0}
      onComments={noop} onRevertTurn={null} generateMessage={async () => ""} forcePushDefault={false} notice={notice} onOpenFile={null} {...extra} />
  );
  act(() => root.render(element));
  await until(() => !host.textContent!.includes("Reading this folder") && host.querySelector(".review-file, .review-empty, .hunk-header, .commit-box") !== null, "the pane shows the repository");
};
const buttons = (text: string, within: ParentNode = host) => [...within.querySelectorAll<HTMLButtonElement>("button")].filter((button) => button.textContent === text);
/** Clicks, and when `reloads`, waits until the step ran and the pane read the repository again and drew it. */
const press = async (button: HTMLButtonElement | undefined, reloads = true) => {
  expect(button, `the button is on screen: ${host.textContent}`).toBeDefined();
  const before = reads();
  await act(async () => { button!.click(); });
  if (!reloads) return;
  await until(() => reads() > before, "the pane read the repository again");
  // The read has been asked for; its answer is drawn once the pane has had the main process's reply and a turn.
  await until(() => inflight() === 0 && !host.textContent!.includes("Pushing…") && !host.textContent!.includes("Reading"), "the step ended and the pane drew the answer");
  for (let turn = 0; turn < 3; turn++) await act(async () => { await new Promise((done) => setTimeout(done, 0)); });

};

describe("Undo one file, one hunk, or all unstaged changes", { timeout: 60_000 }, () => {
  it("Undo puts only that file back to HEAD after the confirm, and Cancel changes nothing (#3371)", async () => {
    const dir = scratch(repo());
    const { two } = edit(dir);
    await show(dir);
    const confirm = confirming(false);
    const undo = buttons("Undo").filter((button) => button.closest(".review-all") === null);
    expect(undo).toHaveLength(2);
    await press(undo[0], false);
    expect(confirm).toHaveBeenCalledWith("Throw away the changes to a.txt? This cannot be undone from here.");
    expect(read(dir, "a.txt")).toBe(two);
    expect(read(dir, "b.txt")).toBe("bee changed\n");
    confirm.mockReturnValue(true);
    await press(buttons("Undo").filter((button) => button.closest(".review-all") === null)[0]);
    expect(read(dir, "a.txt")).toBe(LINES.join("\n") + "\n");
    expect(read(dir, "b.txt")).toBe("bee changed\n");
    expect(run(dir, "status", "--porcelain").trim()).toBe("M b.txt");
  });

  it("Revert hunk takes back the first of two hunks and keeps the second edit (#3375)", async () => {
    const dir = scratch(repo());
    fs.writeFileSync(path.join(dir, "a.txt"), LINES.map((line, index) => (index === 1 ? "line 2 changed" : index === 35 ? "line 36 changed" : line)).join("\n") + "\n");
    await show(dir);
    confirming(true);
    expect(buttons("Revert hunk")).toHaveLength(2);
    await press(buttons("Revert hunk")[0]);
    const now = read(dir, "a.txt").split("\n");
    expect(now[1]).toBe("line 2");
    expect(now[35]).toBe("line 36 changed");
    expect(buttons("Revert hunk")).toHaveLength(1);
  });

  it("Undo all asks first, leaves everything when the confirm is dismissed and returns every file to HEAD when accepted (#3384)", async () => {
    const dir = scratch(repo());
    const { two } = edit(dir);
    await show(dir);
    const confirm = confirming(false);
    await press(buttons("Undo all")[0], false);
    expect(confirm).toHaveBeenCalledWith("Throw away every unstaged change? This cannot be undone from here.");
    expect(read(dir, "a.txt")).toBe(two);
    expect(read(dir, "b.txt")).toBe("bee changed\n");
    confirm.mockReturnValue(true);
    await press(buttons("Undo all")[0]);
    expect(read(dir, "a.txt")).toBe(LINES.join("\n") + "\n");
    expect(read(dir, "b.txt")).toBe("bee\n");
    expect(run(dir, "status", "--porcelain").trim()).toBe("");
  });
});

describe("Push and the Force box", { timeout: 60_000 }, () => {
  /** A bare remote with the branch pushed once, a clone of it on the pane's side with one more commit, amended after. */
  function pushed(): { dir: string; remote: string } {
    const remote = scratch(fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-review-remote-"))));
    run(remote, "init", "-q", "--bare");
    const dir = scratch(repo());
    run(dir, "remote", "add", "origin", remote);
    run(dir, "push", "-q", "-u", "origin", "main");
    return { dir, remote };
  }

  it("Push sends the new commit to the remote (#3399)", async () => {
    const { dir, remote } = pushed();
    fs.writeFileSync(path.join(dir, "b.txt"), "bee two\n");
    run(dir, "commit", "-q", "-am", "second");
    await show(dir);
    expect(run(remote, "rev-parse", "main").trim()).not.toBe(run(dir, "rev-parse", "HEAD").trim());
    await press(buttons("Push")[0]);
    expect(run(remote, "rev-parse", "main").trim()).toBe(run(dir, "rev-parse", "HEAD").trim());
    expect(run(remote, "log", "-1", "--format=%s", "main").trim()).toBe("second");
  });

  it("Force is a lease: a push that would overwrite a commit the pane never fetched is refused even with Force ticked (#3560)", async () => {
    const { dir, remote } = pushed();
    const other = scratch(fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-review-other-"))));
    run(other, "clone", "-q", remote, ".");
    fs.writeFileSync(path.join(other, "b.txt"), "someone else's work\n");
    run(other, "commit", "-q", "-am", "theirs");
    run(other, "push", "-q", "origin", "main");
    const theirs = run(remote, "rev-parse", "main").trim();
    fs.writeFileSync(path.join(dir, "b.txt"), "mine\n");
    run(dir, "commit", "-q", "--amend", "-am", "mine, rewritten");
    const notices: unknown[] = [];
    await show(dir, (error) => notices.push(error));
    const force = host.querySelector<HTMLInputElement>('label[title="git push --force-with-lease"] input')!;
    await act(async () => { force.click(); });
    await press(buttons("Push")[0]);
    expect(sent.filter((message) => message.type === "git/push").map((message) => message.force)).toEqual([true]);
    expect(notices).toHaveLength(1);
    expect(run(remote, "rev-parse", "main").trim()).toBe(theirs);
  });

  it("Push alone is refused after the history was rewritten, and with Force ticked the rewritten commit reaches the remote (#3560)", async () => {
    const { dir, remote } = pushed();
    const old = run(dir, "rev-parse", "HEAD").trim();
    run(dir, "commit", "-q", "--amend", "-m", "first, reworded");
    const rewritten = run(dir, "rev-parse", "HEAD").trim();
    const notices: unknown[] = [];
    await show(dir, (error) => notices.push(error));
    await press(buttons("Push")[0]);
    expect(notices).toHaveLength(1);
    expect(run(remote, "rev-parse", "main").trim()).toBe(old);
    const force = [...host.querySelectorAll<HTMLInputElement>('label[title="git push --force-with-lease"] input')][0];
    expect(force.checked).toBe(false);
    await act(async () => { force.click(); });
    expect(force.checked).toBe(true);
    await press(buttons("Push")[0]);
    expect(run(remote, "rev-parse", "main").trim()).toBe(rewritten);
    expect(sent.filter((message) => message.type === "git/push").map((message) => message.force)).toEqual([false, true]);
  });
});


it("#5880 offers only file actions for an omitted large-file preview", async () => {
  const dir = scratch(repo());
  const file = "large.txt";
  const original = "a real line\n".repeat(100_000);
  fs.writeFileSync(path.join(dir, file), original);
  await show(dir);
  const card = host.querySelector(".review-file")!;
  expect(card.textContent).toContain("larger than 1 MB");
  expect(buttons("Stage hunk", card)).toHaveLength(0);
  expect(buttons("Edit", card)).toHaveLength(0);
  expect(buttons("Revert hunk", card)).toHaveLength(0);
  await press(buttons("Accept", card)[0]);
  expect(await realGit.git(dir, ["show", `:${file}`])).toBe(original);
});

it("#5883 unstages both paths of a recognized rename", async () => {
  const dir = scratch(repo());
  const destination = "new café.txt";
  run(dir, "mv", "a.txt", destination);
  const original = LINES.join("\n") + "\n";
  const edited = original.replace("line 2\n", "line 2 edited\n");
  fs.writeFileSync(path.join(dir, destination), edited);
  run(dir, "add", destination);
  await show(dir);
  await press(buttons("Staged")[0]);
  const cards = host.querySelectorAll(".review-file");
  expect(cards).toHaveLength(1);
  expect(cards[0].querySelector(".file-name")?.textContent).toBe(`a.txt → ${destination}`);
  await press(buttons("Unstage hunk", cards[0])[0]);
  expect(run(dir, "show", `:${destination}`)).toBe(original);
  expect(run(dir, "diff", "--cached", "--name-status", "-M")).toContain("R100");
  await press(buttons("Unstage", host.querySelector(".review-file")!)[0]);
  expect(run(dir, "diff", "--cached", "--name-only")).toBe("");
  expect(read(dir, destination)).toBe(edited);
});

it.fails("#5885 keeps an inline comment with its code after a hunk edit", async () => {
  const dir = scratch(repo());
  fs.writeFileSync(path.join(dir, "a.txt"), LINES.map((line, index) => index === 1 ? "comment target" : line).join("\n") + "\n");
  const onComments = vi.fn();
  await show(dir, noop, { onComments });
  const code = [...host.querySelectorAll(".code.add")].find((cell) => cell.textContent?.endsWith("comment target"))!;
  await press(code.querySelector<HTMLButtonElement>(".add-comment")!, false);
  const type = async (field: HTMLTextAreaElement, value: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, value);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  };
  await type(host.querySelector(".comment-draft textarea")!, "Please explain");
  await press(buttons("Add comment")[0], false);

  const editHunk = async (replace: (text: string) => string) => {
    await press(buttons("Edit")[0], false);
    const field = host.querySelector<HTMLTextAreaElement>(".hunk-editor textarea")!;
    await type(field, replace(field.value));
    await press(buttons("Save")[0]);
  };
  await editHunk((text) => text.replace("comment target", "inserted before\ncomment target"));
  const inline = host.querySelector(".review-file .review-comment");
  expect(inline?.closest("tr")?.previousElementSibling?.textContent).toContain("comment target");
  expect(inline?.textContent).toContain("Please explain");

  await editHunk((text) => text.replace("comment target", "different code"));
  const orphan = host.querySelector('[aria-label="Comments outside this diff"] .review-comment');
  expect(orphan?.textContent).toContain("Please explain");
  expect(buttons("Send to the composer")[0].disabled).toBe(true);
  await press(orphan?.querySelector<HTMLButtonElement>('button[aria-label="Remove the comment"]') ?? undefined, false);
  expect(host.querySelector(".review-send")).toBeNull();
  expect(onComments).not.toHaveBeenCalled();
});
