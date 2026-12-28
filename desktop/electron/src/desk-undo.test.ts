import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { runDeskUndo } from "../../ui/src/desk-undo";
import { isWorkingFolder, listSnapshots, requireDeskWork, resolveFolder, undo, undoArguments, vetFolder } from "./desk-undo";

const HOME = path.join(os.tmpdir(), "a-user-home");
const folders: string[] = [];
afterEach(() => {
  for (const folder of folders.splice(0)) fs.rmSync(folder, { recursive: true, force: true });
});

/** A `ragon` that writes its arguments and `$CODEX_HOME` to a file and prints what the test says. */
function fakeRagon(stdout: string, code = 0, stderr = "", listed = '[{"id":1,"kind":"before_change"}]'): { ragon: string; log: string; dir: string } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "desk-undo-"));
  folders.push(dir);
  fs.mkdirSync(path.join(dir, "w"));
  const log = path.join(dir, "log");
  const ragon = path.join(dir, "ragon");
  fs.writeFileSync(ragon, `#!/bin/sh\nprintf '%s\\n' "$@" > '${log}'\nprintf 'HOME=%s\\nPWD=%s\\n' "$CODEX_HOME" "$PWD" >> '${log}'\ncase \" $* \" in *\" --list \"*) printf '%s' '${listed}'; exit 0;; *) printf '%s' '${stdout}';; esac\nprintf '%s' '${stderr}' >&2\nexit ${code}\n`, { mode: 0o755 });
  return { ragon, log, dir };
}

describe("the folder", () => {
  it("must be a full path to something that is not a disk root or the home folder", () => {
    expect(vetFolder(path.join(HOME, "Documents", "Ragon"), HOME)).toBe(path.join(HOME, "Documents", "Ragon"));
    for (const bad of [undefined, 3, "", "relative/dir", "a\0b", path.parse(process.cwd()).root, HOME, "x".repeat(5000)]) expect(() => vetFolder(bad, HOME)).toThrow();
  });
  it("is normalised before it is passed on", () => {
    expect(vetFolder(path.join(HOME, "Documents", "..", "Work"), HOME)).toBe(path.join(HOME, "Work"));
  });
});

describe("the arguments", () => {
  const folder = path.join(HOME, "Work");
  it("uses fixed arguments to list snapshots or restore a numbered snapshot", () => {
    expect(undoArguments(folder)).toEqual(["desk", "undo", "-C", folder, "--list", "--json"]);
    expect(undoArguments(folder, 7)).toEqual(["desk", "undo", "-C", folder, "--change", "7", "--json"]);
  });
  it("refuses a change that is not a whole number above zero", () => {
    for (const bad of ["7", -1, 0, 1.5, NaN, Infinity, null, {}]) {
      expect(() => undoArguments(folder, bad)).toThrow("that change is not known");
    }
  });
});

describe("the Desk work switch", () => {
  it("keeps Undo off for absent, disabled, or invalid configuration", async () => {
    const { dir } = fakeRagon("");
    const config = path.join(dir, "config.toml");
    await expect(requireDeskWork(dir)).rejects.toThrow("Desk work is off");
    for (const contents of ["[features]\ndesk_work = false", '[features]\ndesk_work = "true"', "[features"]) {
      fs.writeFileSync(config, contents);
      await expect(requireDeskWork(dir)).rejects.toThrow("Desk work is off");
    }
  });
  it("allows Undo with Desk work explicitly enabled", async () => {
    const { dir } = fakeRagon("");
    fs.writeFileSync(path.join(dir, "config.toml"), "[features]\ndesk_work = true");
    await expect(requireDeskWork(dir)).resolves.toBeUndefined();
  });
  it("allows Undo when the config starts with a byte order mark", async () => {
    const { dir } = fakeRagon("");
    fs.writeFileSync(path.join(dir, "config.toml"), "\uFEFF[features]\ndesk_work = true");
    await expect(requireDeskWork(dir)).resolves.toBeUndefined();
  });
});

/** A store the way `ragon desk undo` keeps it, for the real path of `work`: listing starts nothing without one. */
function seed(codexHome: string, work: string): void {
  const store = path.join(codexHome, "desk", "undo", createHash("sha256").update(fs.realpathSync(work)).digest("hex"));
  fs.mkdirSync(store, { recursive: true });
  fs.writeFileSync(path.join(store, "snapshots.json"), "[]");
}
const envOf = (fake: { dir: string }) => ({ ...process.env, CODEX_HOME: path.join(fake.dir, "ch") });

describe.skipIf(process.platform === "win32")("running ragon desk undo", () => {
  it("lists the snapshots in the folder, with CODEX_HOME passed on", async () => {
    const fake = fakeRagon("", 0, "", '[{"id":1,"kind":"before_change","task_id":"t","created_at":5}]');
    const work = path.join(fake.dir, "Work");
    fs.mkdirSync(work);
    seed(path.join(fake.dir, "ch"), work);
    const records = await listSnapshots(fake.ragon, work, HOME, envOf(fake));
    expect(records).toEqual([{ id: 1, kind: "before_change", task_id: "t", created_at: 5 }]);
    const lines = fs.readFileSync(fake.log, "utf8").trim().split("\n");
    expect(lines.slice(0, 6)).toEqual(["desk", "undo", "-C", fs.realpathSync(work), "--list", "--json"]);
    expect(lines).toContain(`HOME=${path.join(fake.dir, "ch")}`);
  });
  it("gives no snapshots when the folder has none", async () => {
    const fake = fakeRagon("", 0, "", "No snapshots recorded for this folder.\n");
    fs.mkdirSync(path.join(fake.dir, "Work"));
    seed(path.join(fake.dir, "ch"), path.join(fake.dir, "Work"));
    expect(await listSnapshots(fake.ragon, path.join(fake.dir, "Work"), HOME, envOf(fake))).toEqual([]);
  });
  it("starts nothing for a folder with no store, so listing never makes folders on disk", async () => {
    const fake = fakeRagon("", 0, "", '[{"id":1,"kind":"before_change","task_id":"t","created_at":5}]');
    const work = path.join(fake.dir, "Work");
    fs.mkdirSync(work);
    expect(await listSnapshots(fake.ragon, work, HOME, envOf(fake))).toEqual([]);
    expect(fs.existsSync(fake.log)).toBe(false);
    expect(fs.existsSync(path.join(fake.dir, "ch"))).toBe(false);
  });
  it("undoes the whole task to its starting snapshot", async () => {
    const fake = fakeRagon('{"restored":{"id":1},"saved_present":{"id":4},"preserved_oversized":[]}', 0, "", '[{"id":1,"kind":"before_change","task_id":"t","created_at":5,"task_start":true}]');
    const work = path.join(fake.dir, "Work");
    fs.mkdirSync(work);
    seed(path.join(fake.dir, "ch"), work);
    expect(await undo(fake.ragon, work, "t", "task", HOME, envOf(fake))).toEqual({ restored: 1, savedPresent: 4 });
    expect(fs.readFileSync(fake.log, "utf8")).toContain("--change\n1\n");
  });
  it.each(["task", "back"] as const)("asks the launcher to check task ownership for %s (#5936)", async (target) => {
    const listed = target === "task"
      ? '[{"id":1,"kind":"before_change","task_id":"t","task_start":true}]'
      : '[{"id":1,"kind":"before_undo","task_id":"t","stepped_to":0}]';
    const fake = fakeRagon('{"restored":{"id":1}}', 0, "", listed);
    const work = path.join(fake.dir, "Work");
    fs.mkdirSync(work);
    seed(path.join(fake.dir, "ch"), work);

    await undo(fake.ragon, work, "t", target, HOME, envOf(fake));
    expect(fs.readFileSync(fake.log, "utf8")).toContain("--for-task\nt\n");
  });
  it("names files left in place after a successful undo (#4695)", async () => {
    const note = "Note: large report.zip is over 200 MiB and was left in place.";
    const fake = fakeRagon(
      '{"restored":{"id":1},"saved_present":{"id":2},"preserved_oversized":["large report.zip"]}',
      0, note + "\n", '[{"id":1,"kind":"before_change","task_id":"t","created_at":5}]',
    );
    const work = path.join(fake.dir, "w");
    seed(path.join(fake.dir, "ch"), work);
    const perform = (dir: string) => undo(fake.ragon, dir, "t", "change", HOME, envOf(fake));
    const api = { list: async () => [], change: perform, task: perform, back: perform };

    const outcome = await runDeskUndo("change", work, api, () => undefined);
    expect(outcome).toEqual({ ok: true, message: `The change was undone. Press it again to go one change further back. ${note}` });
  });
  it("undoes the last change of the active task", async () => {
    const fake = fakeRagon('{"restored":{"id":3},"saved_present":{"id":5}}', 0, "", '[{"id":3,"kind":"before_change","task_id":"t","created_at":5}]');
    const work = path.join(fake.dir, "Work");
    fs.mkdirSync(work);
    seed(path.join(fake.dir, "ch"), work);
    await undo(fake.ragon, work, "t", "change", HOME, envOf(fake));
    expect(fs.readFileSync(fake.log, "utf8")).toContain("--latest-for-task\nt\n");
  });
  const undone = '{"id":2,"kind":"before_undo","task_id":"t","created_at":5,"stepped_to":1}';
  function back(listed: string) {
    const fake = fakeRagon('{"restored":{"id":2},"saved_present":{"id":3}}', 0, "", listed);
    const work = path.join(fake.dir, "w");
    seed(path.join(fake.dir, "ch"), work);
    return { fake, result: undo(fake.ragon, work, "t", "back", HOME, envOf(fake)) };
  }
  it("brings back what the last undo of a change undid, and nothing else", async () => {
    const { fake, result } = back(`[${undone}]`);
    expect(await result).toEqual({ restored: 2, savedPresent: 3 });
    expect(fs.readFileSync(fake.log, "utf8")).toContain("--change\n2\n");
  });
  it.each([
    ["the same task took a newer snapshot", '{"id":3,"kind":"before_change","task_id":"t","created_at":6}'],
    ["another task took a newer snapshot", '{"id":3,"kind":"before_undo","task_id":"other","created_at":6,"stepped_to":2}'],
  ])("refuses to bring a change back when %s", async (_scenario, newer) => {
    await expect(back(`[${undone},${newer}]`).result).rejects.toThrow("There is nothing to bring back");
  });
  it("lets the task-scoped restore choose the snapshot after a whole-task undo", async () => {
    const fake = fakeRagon('{"restored":{"id":2},"saved_present":{"id":3}}', 0, "", '[{"id":2,"kind":"before_undo","task_id":"t","created_at":5}]');
    seed(path.join(fake.dir, "ch"), path.join(fake.dir, "w"));
    await undo(fake.ragon, path.join(fake.dir, "w"), "t", "change", HOME, envOf(fake));
    const lines = fs.readFileSync(fake.log, "utf8").trim().split("\n");
    expect(lines.slice(0, 7)).toEqual(["desk", "undo", "-C", fs.realpathSync(path.join(fake.dir, "w")), "--latest-for-task", "t", "--json"]);
  });
  it("refuses Undo when a different task took the latest snapshot", async () => {
    const fake = fakeRagon("{}", 0, "", '[{"id":1,"kind":"before_change","task_id":"t","task_start":true},{"id":2,"kind":"before_change","task_id":"other","task_start":true}]');
    const work = path.join(fake.dir, "w");
    seed(path.join(fake.dir, "ch"), work);
    await expect(undo(fake.ragon, work, "t", "task", HOME, envOf(fake))).rejects.toThrow("There is nothing to undo yet");
    expect(fs.readFileSync(fake.log, "utf8")).toContain("--list");
  });
  it("refuses a folder Ragon has no snapshot of", async () => {
    const none = fakeRagon("", 0, "", "[]");
    seed(path.join(none.dir, "ch"), path.join(none.dir, "w"));
    await expect(undo(none.ragon, path.join(none.dir, "w"), "t", "change", HOME, envOf(none))).rejects.toThrow("There is nothing to undo yet");
    await expect(undo(none.ragon, path.join(none.dir, "w"), "t", "task", HOME, envOf(none))).rejects.toThrow("There is nothing to undo yet");
  });
  it("passes the program's own sentence on when it fails", async () => {
    const fake = fakeRagon("", 1, "the folder is not a task folder\nmore", '[{"id":1,"kind":"before_change","task_id":"t","created_at":5,"task_start":true}]');
    seed(path.join(fake.dir, "ch"), path.join(fake.dir, "w"));
    await expect(undo(fake.ragon, path.join(fake.dir, "w"), "t", "task", HOME, envOf(fake))).rejects.toThrow("the folder is not a task folder");
  });
  it("reports when the current folder already matches the available undo state", async () => {
    const message = "There is no saved change to undo.";
    const fake = fakeRagon("", 1, message, '[{"id":2,"kind":"before_change","task_id":"t","created_at":5}]');
    seed(path.join(fake.dir, "ch"), path.join(fake.dir, "w"));
    await expect(undo(fake.ragon, path.join(fake.dir, "w"), "t", "change", HOME, envOf(fake))).rejects.toThrow(message);
  });
  it("says so when the folder is gone", async () => {
    const fake = fakeRagon("[]");
    await expect(undo(fake.ragon, path.join(fake.dir, "gone"), "t", "task", HOME, envOf(fake))).rejects.toThrow("that folder is not there");
  });
  it("refuses a bad folder before starting anything", async () => {
    const fake = fakeRagon("[]");
    await expect(undo(fake.ragon, "relative", "t", "task", HOME)).rejects.toThrow("full path");
    expect(fs.existsSync(fake.log)).toBe(false);
  });
});

describe.skipIf(process.platform === "win32")("the folder as the file system has it", () => {
  it("refuses a link to a disk root or to the home folder", async () => {
    const fake = fakeRagon("[]");
    const home = path.join(fake.dir, "home");
    fs.mkdirSync(home);
    fs.symlinkSync(path.parse(fake.dir).root, path.join(fake.dir, "toroot"));
    fs.symlinkSync(home, path.join(fake.dir, "tohome"));
    await expect(resolveFolder(path.join(fake.dir, "toroot"), home)).rejects.toThrow("whole disk");
    await expect(resolveFolder(path.join(fake.dir, "tohome"), home)).rejects.toThrow("home folder");
    expect(fs.existsSync(fake.log)).toBe(false);
  });
  it("refuses CODEX_HOME, what is inside it and what holds it", async () => {
    const fake = fakeRagon("[]");
    const ch = path.join(fake.dir, "ch");
    fs.mkdirSync(path.join(ch, "desk"), { recursive: true });
    fs.symlinkSync(ch, path.join(fake.dir, "alias"));
    const env = { ...process.env, CODEX_HOME: ch };
    for (const bad of [ch, path.join(ch, "desk"), path.join(fake.dir, "alias"), fake.dir]) await expect(resolveFolder(bad, HOME, env)).rejects.toThrow("Ragon's own folder");
    const other = path.join(os.tmpdir(), "unrelated-folder-for-undo");
    fs.mkdirSync(other, { recursive: true });
    folders.push(other);
    expect(await resolveFolder(other, HOME, env)).toBe(fs.realpathSync(other));
  });
});

describe("the folders Undo may work in", () => {
  it("are only those a thread or a window works in", async () => {
    const fake = fakeRagon("[]");
    const work = path.join(fake.dir, "w");
    expect(await isWorkingFolder([work], work)).toBe(true);
    expect(await isWorkingFolder([work], path.join(fake.dir, "ch"))).toBe(false);
    expect(await isWorkingFolder([], work)).toBe(false);
    expect(await isWorkingFolder([work], 3)).toBe(false);
    expect(await isWorkingFolder([work], "/etc")).toBe(false);
  });
});
