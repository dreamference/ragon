import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

import { listSnapshots, undo, undoArguments, vetFolder } from "./desk-undo";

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
  fs.writeFileSync(ragon, `#!/bin/sh\nprintf '%s\\n' "$@" > '${log}'\nprintf 'HOME=%s\\nPWD=%s\\n' "$CODEX_HOME" "$PWD" >> '${log}'\ncase \" $* \" in *\" --list \"*) printf '%s' '${listed}';; *) printf '%s' '${stdout}';; esac\nprintf '%s' '${stderr}' >&2\nexit ${code}\n`, { mode: 0o755 });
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
  it("are fixed words, the folder and a number, never a shell string", () => {
    expect(undoArguments(folder, { dir: folder, action: "list" })).toEqual(["desk", "undo", "-C", folder, "--list", "--json"]);
    expect(undoArguments(folder, { dir: folder, action: "task" })).toEqual(["desk", "undo", "-C", folder, "--task", "--json"]);
    expect(undoArguments(folder, { dir: folder, action: "change", change: 7 })).toEqual(["desk", "undo", "-C", folder, "--change", "7", "--json"]);
  });
  it("without a change number name no snapshot", () => {
    expect(undoArguments(folder, { dir: folder, action: "change" })).toEqual(["desk", "undo", "-C", folder, "--json"]);
  });
  it("refuse a change that is not a whole number above zero", () => {
    for (const bad of ["7", "7; rm -rf /", -1, 0, 1.5, NaN, Infinity, null, {}]) {
      expect(() => undoArguments(folder, { dir: folder, action: "change", change: bad })).toThrow("that change is not known");
    }
  });
});

describe.skipIf(process.platform === "win32")("running ragon desk undo", () => {
  it("lists the snapshots in the folder, with CODEX_HOME passed on", async () => {
    const fake = fakeRagon("", 0, "", '[{"id":1,"kind":"before_change","task_id":"t","created_at":5}]');
    const work = path.join(fake.dir, "Work");
    fs.mkdirSync(work);
    const records = await listSnapshots(fake.ragon, work, HOME, { ...process.env, CODEX_HOME: "/tmp/ragon-home" });
    expect(records).toEqual([{ id: 1, kind: "before_change", task_id: "t", created_at: 5 }]);
    const lines = fs.readFileSync(fake.log, "utf8").trim().split("\n");
    expect(lines.slice(0, 6)).toEqual(["desk", "undo", "-C", work, "--list", "--json"]);
    expect(lines).toContain("HOME=/tmp/ragon-home");
  });
  it("gives no snapshots when the folder has none", async () => {
    const fake = fakeRagon("", 0, "", "No snapshots recorded for this folder.\n");
    fs.mkdirSync(path.join(fake.dir, "Work"));
    expect(await listSnapshots(fake.ragon, path.join(fake.dir, "Work"), HOME)).toEqual([]);
  });
  it("undoes the whole task with --task", async () => {
    const fake = fakeRagon('{"restored":{"id":1},"saved_present":{"id":4},"preserved_oversized":[]}');
    const work = path.join(fake.dir, "Work");
    fs.mkdirSync(work);
    expect(await undo(fake.ragon, { dir: work, action: "task" }, HOME)).toEqual({ restored: 1, savedPresent: 4 });
    expect(fs.readFileSync(fake.log, "utf8")).toContain("--task");
  });
  it("undoes a named change", async () => {
    const fake = fakeRagon('{"restored":{"id":3},"saved_present":{"id":5}}');
    const work = path.join(fake.dir, "Work");
    fs.mkdirSync(work);
    await undo(fake.ragon, { dir: work, action: "change", change: 3 }, HOME);
    expect(fs.readFileSync(fake.log, "utf8")).toContain("--change\n3\n");
  });
  it("without a number undoes the newest snapshot, so a second press brings the change back", async () => {
    const fake = fakeRagon('{"restored":{"id":2},"saved_present":{"id":3}}');
    await undo(fake.ragon, { dir: path.join(fake.dir, "w"), action: "change" }, HOME);
    const lines = fs.readFileSync(fake.log, "utf8").trim().split("\n");
    expect(lines.slice(0, 5)).toEqual(["desk", "undo", "-C", path.join(fake.dir, "w"), "--json"]);
    expect(lines).not.toContain("--change");
  });
  it("refuses a folder Ragon has no snapshot of", async () => {
    const none = fakeRagon("", 0, "", "[]");
    await expect(undo(none.ragon, { dir: path.join(none.dir, "w"), action: "change" }, HOME)).rejects.toThrow("There is nothing to undo yet");
    await expect(undo(none.ragon, { dir: path.join(none.dir, "w"), action: "task" }, HOME)).rejects.toThrow("There is nothing to undo yet");
  });
  it("passes the program's own sentence on when it fails", async () => {
    const fake = fakeRagon("", 1, "the folder is not a task folder\nmore");
    await expect(undo(fake.ragon, { dir: path.join(fake.dir, "w"), action: "task" }, HOME)).rejects.toThrow("the folder is not a task folder");
  });
  it("says so when the folder is gone", async () => {
    const fake = fakeRagon("[]");
    await expect(undo(fake.ragon, { dir: path.join(fake.dir, "gone"), action: "task" }, HOME)).rejects.toThrow("that folder is not there");
  });
  it("refuses a bad folder before starting anything", async () => {
    const fake = fakeRagon("[]");
    await expect(undo(fake.ragon, { dir: "relative", action: "task" }, HOME)).rejects.toThrow("full path");
    expect(fs.existsSync(fake.log)).toBe(false);
  });
});
