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
import { setUserFs } from "../../electron/src/userfs";
import { inflight, installMain, settled, sent } from "./desktopMain.testkit";
import { ReviewPane } from "./ReviewPane";

// The start and the end of each program the main process's git code runs, for a test that saves a file at that moment.
const programs = vi.hoisted(() => ({ on: null as ((args: readonly string[], when: "start" | "end") => void) | null }));
vi.mock("../../shared/server", async (original) => {
  const real = await original<typeof import("../../shared/server")>();
  const runProgram: typeof real.runProgram = (file, args, options, callback) => {
    programs.on?.(args, "start");
    real.runProgram(file, args, options, (error, stdout, stderr) => {
      programs.on?.(args, "end");
      callback(error, stdout, stderr);
    });
  };
  return { ...real, runProgram };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const scratchHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-review-home-"));
const saved = { HOME: process.env.HOME, GIT_CONFIG_GLOBAL: process.env.GIT_CONFIG_GLOBAL, GIT_CONFIG_NOSYSTEM: process.env.GIT_CONFIG_NOSYSTEM };
beforeAll(() => {
  process.env.HOME = scratchHome;
  process.env.GIT_CONFIG_GLOBAL = path.join(scratchHome, ".gitconfig");
  process.env.GIT_CONFIG_NOSYSTEM = "1";
  fs.writeFileSync(process.env.GIT_CONFIG_GLOBAL, "[user]\n\tname = Test\n\temail = test@example.invalid\n[init]\n\tdefaultBranch = main\n[maintenance]\n\tauto = false\n[gc]\n\tauto = 0\n");
});
afterAll(() => {
  for (const [key, value] of Object.entries(saved)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  fs.rmSync(scratchHome, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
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
  for (const dir of dirs.splice(0)) fs.rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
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
  it.each([
    { action: "Undo", file: "a.txt", staged: false },
    { action: "Undo all", file: "b.txt", staged: false },
    { action: "Undo all", file: "new.bin", staged: false },
    { action: "Revert hunk", file: "a.txt", staged: false },
    { action: "Revert hunk", file: "a.txt", staged: true },
  ])("bug #5879: $action preserves edits written after Review loaded ($file, staged=$staged)", async ({ action, file, staged }) => {
    const dir = scratch(repo());
    const { two } = edit(dir);
    const binary = file === "new.bin";
    if (binary) fs.writeFileSync(path.join(dir, file), Buffer.from([0, 1, 2]));
    if (staged) run(dir, "add", "a.txt");
    const notice = vi.fn();
    await show(dir, notice);
    if (staged) await press(buttons("Staged")[0]);

    const previous = fs.readFileSync(path.join(dir, file));
    const later = Buffer.concat([previous, binary ? Buffer.from([0, 3]) : Buffer.from("edit made after Review loaded\n")]);
    fs.writeFileSync(path.join(dir, file), later);
    if (staged) run(dir, "add", file);

    confirming(true);
    await press(buttons(action)[0]);

    expect(fs.existsSync(path.join(dir, file)), "the newer edit survives").toBe(true);
    expect(fs.readFileSync(path.join(dir, file)), "the newer edit survives").toEqual(later);
    if (file !== "a.txt") expect(read(dir, "a.txt")).toBe(two);
    expect(notice).toHaveBeenCalledWith(expect.objectContaining({ message: expect.stringMatching(/changed.*review/i) }));
    if (!binary) expect(host.textContent).toContain("edit made after Review loaded");
  });

  // A look is the start of a status or diff, and each side of a read of the untracked file. The save comes at the first
  // look, then in a new repository at the second, and so on until an Undo ends with no save made.
  it.each([
    { action: "Undo all", button: 0, undone: ["a.txt", "new.txt"] },
    { action: "Undo", button: 0, undone: ["a.txt"] },
    { action: "Undo", button: 1, undone: ["new.txt"] },
  ])("bug #5879: $action of $undone keeps a line saved in a.txt at any look the check takes", async ({ action, button, undone }) => {
    let looks = 0;
    for (let at = 1; ; at++) {
      const dir = scratch(repo());
      const { two } = edit(dir);
      fs.writeFileSync(path.join(dir, "b.txt"), "bee\n");
      fs.writeFileSync(path.join(dir, "new.txt"), "hello\n");
      let checking = false;
      let seen = 0;
      const look = () => {
        if (checking && ++seen === at) fs.appendFileSync(path.join(dir, "a.txt"), "saved during the check\n");
      };
      installMain(null, undefined, (message) => { checking = message.type === "git/discard"; });
      setUserFs({ lstat: (place) => { if (place === path.join(dir, "new.txt")) look(); return fs.promises.lstat(place); } });
      programs.on = (args, when) => {
        if (when === "start" ? args.includes("status") || args.includes("diff") : args.includes("diff") && args.includes("new.txt")) look();
      };
      try {
        const notice = vi.fn();
        await show(dir, notice);
        confirming(true);
        await press(buttons(action)[button]);
        if (seen < at) {
          expect(notice).not.toHaveBeenCalled();
          expect(read(dir, "a.txt")).toBe(undone.includes("a.txt") ? LINES.join("\n") + "\n" : two);
          expect(fs.existsSync(path.join(dir, "new.txt"))).toBe(!undone.includes("new.txt"));
          break;
        }
        looks = at;
        expect(read(dir, "a.txt"), `the line saved at look ${at} survives`).toBe(two + "saved during the check\n");
        expect(host.textContent).toContain("saved during the check");
        if (undone.includes("a.txt")) {
          expect(notice, `the save at look ${at} is reported`).toHaveBeenCalledWith(expect.objectContaining({ message: expect.stringMatching(/diff changed/i) }));
          expect(read(dir, "new.txt")).toBe("hello\n");
        }
      } finally {
        programs.on = null;
        setUserFs(null);
      }
      act(() => root.unmount());
      root = createRoot(host);
    }
    expect(looks, "the check looked").toBeGreaterThanOrEqual(2);
  });

  it.each([
    { what: "removes a line starting with two dashes", name: "q.sql", before: "-- old note\nselect 1;\n", after: "select 1;\n" },
    { what: "adds a line starting with two pluses", name: "q.txt", before: "one\n", after: "one\n++ ../new note\n" },
    { what: "is in a file with a non-ASCII name", name: "caf\u00e9.txt", before: "one\n", after: "two\n" },
    { what: "is in a file with a space in its name", name: "my file.txt", before: "one\n", after: "two\n" },
    // Windows allows no quote sign in a name.
    ...(process.platform === "win32" ? [] : [{ what: "is in a file with a quote sign in its name", name: 'a "b".txt', before: "one\n", after: "two\n" }]),
  ])("bug #5879: Revert hunk takes back a hunk that $what", async ({ name, before, after }) => {
    const dir = scratch(repo());
    fs.writeFileSync(path.join(dir, name), before);
    run(dir, "add", ".");
    run(dir, "commit", "-q", "-m", "second");
    fs.writeFileSync(path.join(dir, name), after);
    const notice = vi.fn();
    await show(dir, notice);
    confirming(true);
    await press(buttons("Revert hunk")[0]);
    expect(notice).not.toHaveBeenCalled();
    expect(read(dir, name)).toBe(before);
  });

  it("bug #5879: Revert hunk takes back an edit in a renamed file and leaves the rename", async () => {
    const dir = scratch(repo());
    run(dir, "mv", "a.txt", "moved.txt");
    fs.writeFileSync(path.join(dir, "moved.txt"), LINES.join("\n").replace("line 2\n", "line 2 changed\n") + "\n");
    const notice = vi.fn();
    await show(dir, notice);
    confirming(true);
    await press(buttons("Revert hunk")[0]);
    expect(notice).not.toHaveBeenCalled();
    expect(read(dir, "moved.txt")).toBe(LINES.join("\n") + "\n");
    expect(run(dir, "status", "--porcelain").trim()).toBe("R  a.txt -> moved.txt");
  });

  // The pane reads diffs without rename detection, so a patch that names two files goes to the git code directly.
  it("bug #5879: a patch that renames and edits a file inside the project is taken back", async () => {
    const dir = scratch(repo());
    run(dir, "mv", "a.txt", "moved.txt");
    fs.writeFileSync(path.join(dir, "moved.txt"), LINES.join("\n").replace("line 2\n", "line 2 changed\n") + "\n");
    run(dir, "add", "moved.txt");
    const patch = run(dir, "diff", "--cached", "--find-renames");
    expect(patch).toContain("rename from a.txt\nrename to moved.txt\n");
    await realGit.apply(dir, patch, { index: true, reverse: true, expectedDiff: (await realGit.diff(dir, "staged")).diff });
    expect(read(dir, "a.txt")).toBe(LINES.join("\n") + "\n");
    expect(run(dir, "status", "--porcelain")).toBe("");
  });

  it.each([
    { kind: "rename", reverse: false },
    { kind: "rename", reverse: true },
    { kind: "copy", reverse: false },
    { kind: "copy", reverse: true },
  ])("bug #5879: a $kind whose source is outside the project is refused and writes nothing (reverse=$reverse)", async ({ kind, reverse }) => {
    const dir = scratch(repo());
    const outside = scratch(fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-review-outside-"))));
    const source = `../${path.basename(outside)}/source.txt`;
    // The side the patch starts from exists, so the names alone can stop it.
    if (reverse) fs.writeFileSync(path.join(dir, "taken.txt"), "changed\n");
    else fs.writeFileSync(path.join(outside, "source.txt"), "secret\n");
    const patch = [`diff --git a/${source} b/taken.txt`, "similarity index 50%", `${kind} from ${source}`, `${kind} to taken.txt`,
      `--- a/${source}`, "+++ b/taken.txt", "@@ -1 +1 @@", "-secret", "+changed", ""].join("\n");
    const refused = await realGit.apply(dir, patch, { reverse }).then(() => null, (error: Error) => error.message);
    expect(fs.readdirSync(outside)).toEqual(reverse ? [] : ["source.txt"]);
    expect(fs.readdirSync(dir).sort()).toEqual([".git", "a.txt", "b.txt", ...(reverse ? ["taken.txt"] : [])]);
    if (reverse) expect(read(dir, "taken.txt")).toBe("changed\n");
    else expect(read(outside, "source.txt")).toBe("secret\n");
    expect(refused).toContain("outside the repository");
  });

  it("bug #5879: Undo of one file works while another has a merge conflict", async () => {
    const dir = scratch(repo());
    run(dir, "checkout", "-q", "-b", "other");
    fs.writeFileSync(path.join(dir, "b.txt"), "other\n");
    run(dir, "commit", "-q", "-am", "other");
    run(dir, "checkout", "-q", "-");
    fs.writeFileSync(path.join(dir, "b.txt"), "ours\n");
    run(dir, "commit", "-q", "-am", "ours");
    expect(() => run(dir, "merge", "other")).toThrow();
    const conflict = read(dir, "b.txt");
    expect(conflict).toContain("<<<<<<<");
    fs.writeFileSync(path.join(dir, "a.txt"), "changed\n");
    const notice = vi.fn();
    await show(dir, notice);
    confirming(true);
    // Git lists the conflict first.
    const section = [...host.querySelectorAll(".review-file")].find((entry) => entry.querySelector(".file-name")?.textContent === "a.txt");
    await press(buttons("Undo", section)[0]);
    expect(notice).not.toHaveBeenCalled();
    expect(read(dir, "a.txt")).toBe(LINES.join("\n") + "\n");
    expect(read(dir, "b.txt")).toBe(conflict);
  });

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
  it("bug #5967: Undo all explains why submodule edits remain", async () => {
    const dir = scratch(repo());
    const child = scratch(repo());
    run(dir, "-c", "protocol.file.allow=always", "submodule", "add", "-q", child, "module");
    run(dir, "commit", "-qm", "add submodule");
    const { two } = edit(dir);
    expect(read(dir, "a.txt")).toBe(two);
    fs.writeFileSync(path.join(dir, "new.txt"), "new\n");
    fs.writeFileSync(path.join(dir, "module", "b.txt"), "submodule change\n");

    await show(dir);
    confirming(true);
    await press(buttons("Undo all")[0]);

    expect(read(dir, "b.txt")).toBe("bee\n");
    expect(fs.existsSync(path.join(dir, "new.txt"))).toBe(false);
    expect(read(dir, "module/b.txt")).toBe("submodule change\n");
    expect(host.textContent).toContain("Undo all applies to this checkout. Changes inside submodules are kept.");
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
}, 60_000); // As the cases above, which run Git too: 5,266 ms on GitHub's Windows machine for Arm (#6978).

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

it("#5885 keeps an inline comment with its code after a hunk edit", async () => {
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

describe("an edit of a hunk whose file changes meanwhile", () => {
  /** a.txt with the given lines (counted from 1) replaced. */
  const withLines = (changes: Record<number, string>) => LINES.map((line, index) => changes[index + 1] ?? line).join("\n") + "\n";
  const box = () => host.querySelector<HTMLTextAreaElement>(".hunk-editor textarea");
  /** Presses Edit on the pane's hunk `index` and types over it. */
  const draft = async (index: number, from: string, to: string) => {
    await press(buttons("Edit")[index], false);
    const text = box()!.value.replace(from, to);
    expect(text).toContain(to);
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(box()!, text);
      box()!.dispatchEvent(new Event("input", { bubbles: true }));
    });
    return text;
  };
  /** A turn ends: the pane reads the repository again. */
  const turnEnds = async (dir: string) => {
    const before = reads();
    await show(dir, noop, { refreshKey: 1 });
    await until(() => reads() > before && inflight() === 0, "the pane read the repository again");
    for (let turn = 0; turn < 3; turn++) await act(async () => { await new Promise((done) => setTimeout(done, 0)); });
  };
  /** Presses the draft's Save, where it is offered. */
  const save = async () => { if (buttons("Save")[0]) await press(buttons("Save")[0]); };

  it("bug #6703: does not save the draft over lines changed after Edit was pressed", async () => {
    const dir = scratch(repo());
    fs.writeFileSync(path.join(dir, "a.txt"), withLines({ 2: "two" }));
    await show(dir);
    const typed = await draft(0, "two", "two, mine");
    const newer = withLines({ 2: "two", 3: "three, by the agent" });
    fs.writeFileSync(path.join(dir, "a.txt"), newer);
    await turnEnds(dir);
    await save();
    expect(read(dir, "a.txt")).toBe(newer);
    expect(box()?.value).toBe(typed);
    // The kept draft is not lost to an Edit of the new lines, only to its own Close.
    expect(buttons("Edit").map((button) => button.disabled)).toEqual([true]);
    await press(buttons("Close")[0], false);
    expect(box()).toBeNull();
    expect(buttons("Edit").map((button) => button.disabled)).toEqual([false]);
  });

  it("bug #6703: keeps the draft with its own hunk when a hunk before it is staged", async () => {
    const dir = scratch(repo());
    fs.writeFileSync(path.join(dir, "a.txt"), withLines({ 2: "two", 20: "twenty", 36: "thirty-six" }));
    await show(dir);
    await draft(1, "twenty", "twenty, mine");
    await press(buttons("Stage hunk")[0]);
    await save();
    expect(read(dir, "a.txt")).toBe(withLines({ 2: "two", 20: "twenty, mine", 36: "thirty-six" }));
    expect(box()).toBeNull();
  });

  it("bug #6703: keeps the draft on screen when its hunk left the diff", async () => {
    const dir = scratch(repo());
    fs.writeFileSync(path.join(dir, "a.txt"), withLines({ 2: "two" }));
    await show(dir);
    const typed = await draft(0, "two", "two, mine");
    fs.writeFileSync(path.join(dir, "a.txt"), withLines({}));
    await turnEnds(dir);
    expect(box()?.value).toBe(typed);
    expect(buttons("Save")).toHaveLength(0);
    expect(read(dir, "a.txt")).toBe(withLines({}));
  });

  it("bug #6703: keeps the draft when git refuses it because the file changed since the diff was read", async () => {
    const dir = scratch(repo());
    fs.writeFileSync(path.join(dir, "a.txt"), withLines({ 2: "two" }));
    const notice = vi.fn();
    await show(dir, notice);
    const typed = await draft(0, "two", "two, mine");
    const newer = withLines({ 2: "two, by the agent" });
    fs.writeFileSync(path.join(dir, "a.txt"), newer);
    await save();
    expect(notice).toHaveBeenCalledTimes(1);
    expect(read(dir, "a.txt")).toBe(newer);
    expect(box()?.value).toBe(typed);
  });

  describe("in a file whose first 14 lines come again after 20 others", { timeout: 60_000 }, () => {
    const block = LINES.slice(0, 14);
    const text = (first: string[], second: string[], top: string[] = []) => [...top, ...first, ...LINES.slice(14, 34), ...second].join("\n") + "\n";
    const eight = (line: string) => block.map((old, index) => (index === 7 ? line : old));
    const twice = async (first: string[], second: string[]) => {
      const dir = scratch(repo());
      fs.writeFileSync(path.join(dir, "a.txt"), text(block, block));
      run(dir, "commit", "-q", "-a", "-m", "twice");
      fs.writeFileSync(path.join(dir, "a.txt"), text(first, second));
      await show(dir);
      return dir;
    };
    const keptReadOnly = async (dir: string, typed: string, newer: string) => {
      expect(buttons("Stage hunk").length).toBeGreaterThan(1);
      await save();
      expect(read(dir, "a.txt")).toBe(newer);
      expect(box()?.value).toBe(typed);
      expect(box()?.readOnly).toBe(true);
      expect(buttons("Save")).toHaveLength(0);
    };

    it("bug #6716: does not carry the draft to a distant hunk that now has its former lines", async () => {
      const dir = await twice(eight("eight"), block);
      const typed = await draft(0, "eight", "eight, mine");
      const newer = text(eight("eight, by the agent"), eight("eight"));
      fs.writeFileSync(path.join(dir, "a.txt"), newer);
      await turnEnds(dir);
      await keptReadOnly(dir, typed, newer);
    });

    it("bug #6716: does not carry the draft to a hunk that took the line number its own had", async () => {
      const dir = await twice(block, eight("eight"));
      const typed = await draft(0, "eight", "eight, mine");
      // 34 lines on top move the first copy to where the second one was.
      const newer = text(eight("eight"), eight("eight"), Array.from({ length: 34 }, (_, index) => `top ${index + 1}`));
      fs.writeFileSync(path.join(dir, "a.txt"), newer);
      await turnEnds(dir);
      await keptReadOnly(dir, typed, newer);
    });
  });

  it("bug #6716: keeps the draft with its hunk when one before it is staged and lines are then added above", async () => {
    const dir = scratch(repo());
    fs.writeFileSync(path.join(dir, "a.txt"), withLines({ 2: "two\nand a half", 20: "twenty", 36: "thirty-six" }));
    await show(dir);
    await draft(1, "twenty", "twenty, mine");
    await press(buttons("Stage hunk")[0]);
    const above = { 2: "two\nand a half", 10: "ten\nand a half" };
    fs.writeFileSync(path.join(dir, "a.txt"), withLines({ ...above, 20: "twenty", 36: "thirty-six" }));
    await turnEnds(dir);
    await save();
    expect(read(dir, "a.txt")).toBe(withLines({ ...above, 20: "twenty, mine", 36: "thirty-six" }));
    expect(box()).toBeNull();
  });
});
