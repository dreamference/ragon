// What replacing a file keeps of writing over it (durable.ts).
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

import { replaceFile, replaceFileSync, saveChosenFile } from "./durable";
import { HISTORY_DIR, enableRecall, pruneRecall } from "./recall";
import { skipWithoutLinks } from "./symlink-support";

const scratch: string[] = [];
const folder = () => {
  const made = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-replace-"));
  scratch.push(made);
  return made;
};
afterEach(() => {
  vi.restoreAllMocks();
  for (const made of scratch.splice(0)) fs.rmSync(made, { recursive: true, force: true });
});
const onUnix = it.skipIf(process.platform === "win32");

describe("replacing a file (#6353)", () => {
  it("keeps the old content and leaves nothing beside it when the new one cannot be synced", async () => {
    const dir = folder();
    const file = path.join(dir, "state.json");
    fs.writeFileSync(file, "old");
    vi.spyOn(fs, "fsyncSync").mockImplementation(() => {
      throw new Error("no space");
    });
    const writeFile = fs.promises.writeFile.bind(fs.promises);
    vi.spyOn(fs.promises, "writeFile").mockImplementation(async (...args) => {
      await writeFile(...args);
      throw new Error("no space");
    });
    expect(() => replaceFileSync(file, "new", { through: true })).toThrow("no space");
    await expect(replaceFile(file, "new")).rejects.toThrow("no space");
    expect(fs.readFileSync(file, "utf8")).toBe("old");
    expect(fs.readdirSync(dir)).toEqual(["state.json"]);
  });

  onUnix("is done when only the folder cannot be synced", () => {
    const file = path.join(folder(), "state.json");
    const open = fs.openSync.bind(fs);
    vi.spyOn(fs, "openSync").mockImplementation((...args) => {
      if (args[1] === "r") throw new Error("not for folders");
      return open(...args);
    });
    expect(replaceFileSync(file, "new")).toBe(true);
    expect(fs.readFileSync(file, "utf8")).toBe("new");
  });

  it("leaves the file alone when it is held back", () => {
    const dir = folder();
    const file = path.join(dir, "state.json");
    fs.writeFileSync(file, "old");
    expect(replaceFileSync(file, "new", { unless: () => true })).toBe(false);
    expect(fs.readFileSync(file, "utf8")).toBe("old");
    expect(fs.readdirSync(dir)).toEqual(["state.json"]);
  });

  it("a skill that appears while Ragon writes its own stays", () => {
    const home = folder();
    const sync = fs.fsyncSync.bind(fs);
    let theirs = "";
    vi.spyOn(fs, "fsyncSync").mockImplementationOnce((descriptor) => {
      sync(descriptor);
      theirs = path.join(home, (fs.readdirSync(home, { recursive: true }) as string[]).find((name) => name.endsWith(".tmp"))!, "..", "SKILL.md");
      fs.writeFileSync(theirs, "the user's");
    });
    enableRecall(home);
    expect(fs.readFileSync(theirs, "utf8")).toBe("the user's");
    expect(fs.readdirSync(path.dirname(theirs))).toEqual(["SKILL.md"]);
  });

  it("tries again when Windows refuses the name for a moment, and not for ever", () => {
    const file = path.join(folder(), "state.json");
    const rename = fs.renameSync.bind(fs);
    const refusal = Object.assign(new Error("held open"), { code: "EPERM" });
    let refusals = 2;
    vi.spyOn(fs, "renameSync").mockImplementation((from, to) => {
      if (refusals-- > 0) throw refusal;
      rename(from, to);
    });
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    try {
      replaceFileSync(file, "new");
      expect(fs.readFileSync(file, "utf8")).toBe("new");
      refusals = 99;
      expect(() => replaceFileSync(file, "newer")).toThrow("held open");
    } finally {
      Object.defineProperty(process, "platform", platform);
    }
    expect(fs.readdirSync(path.dirname(file))).toEqual(["state.json"]);
  });

  it("writes through a link, also to a file that is not there yet", (context) => {
    skipWithoutLinks(context);
    const dir = folder();
    fs.mkdirSync(path.join(dir, "kept"));
    fs.symlinkSync("kept", path.join(dir, "way"));
    const link = path.join(dir, "link");
    fs.symlinkSync(path.join("way", "real"), link);
    for (const text of ["first", "second"]) {
      replaceFileSync(link, text, { through: true });
      expect(fs.lstatSync(link).isSymbolicLink()).toBe(true);
      expect(fs.readFileSync(path.join(dir, "kept", "real"), "utf8")).toBe(text);
    }
    expect(fs.readdirSync(path.join(dir, "kept"))).toEqual(["real"]);
  });

  onUnix("keeps the mode of a file it writes through to, before any data is in the new one", () => {
    const file = path.join(folder(), "state");
    fs.writeFileSync(file, "old");
    fs.chmodSync(file, 0o640);
    const modes: number[] = [];
    const write = fs.writeFileSync.bind(fs);
    vi.spyOn(fs, "writeFileSync").mockImplementation((...args) => {
      modes.push(fs.fstatSync(args[0] as number).mode & 0o777);
      write(...args);
    });
    replaceFileSync(file, "new", { mode: 0o600, through: true });
    expect([modes, fs.statSync(file).mode & 0o777]).toEqual([[0o640], 0o640]);
  });

  it.skipIf(process.platform === "win32" || process.getuid?.() === 0)("refuses to write through to a read-only file", () => {
    const file = path.join(folder(), "state");
    fs.writeFileSync(file, "old", { mode: 0o400 });
    expect(() => replaceFileSync(file, "new", { through: true })).toThrow(/EACCES/);
    expect(fs.readFileSync(file, "utf8")).toBe("old");
  });

  it("a question's copy that a killed app was writing goes with the next clean-up", () => {
    const home = folder();
    enableRecall(home);
    fs.writeFileSync(path.join(home, HISTORY_DIR, ".ragon-write-1.tmp"), "half a question");
    pruneRecall(home, []);
    expect(fs.readdirSync(path.join(home, HISTORY_DIR))).toEqual(["index.json"]);
  });
});

describe("writing a file the user chose (#6353)", () => {
  onUnix("keeps its mode and its access list", async (context) => {
    const mac = process.platform === "darwin";
    const file = path.join(folder(), "thread.md");
    fs.writeFileSync(file, "the earlier export, which is the longer one");
    fs.chmodSync(file, 0o600);
    const list = () => mac
      ? execFileSync("/bin/ls", ["-le", file], { encoding: "utf8" }).split("\n").slice(1).join("\n")
      : execFileSync("getfacl", ["-cpn", file], { encoding: "utf8" });
    const given = mac ? spawnSync("/bin/chmod", ["+a", "everyone allow read", file]) : spawnSync("setfacl", ["-m", "u:65534:r", file]);
    if (given.status !== 0) context.skip("this system sets no access lists here");
    const before = list();
    expect(before).toMatch(mac ? /everyone/ : /user:65534:r/);
    const mode = fs.statSync(file).mode;
    await saveChosenFile(file, "new");
    expect([fs.readFileSync(file, "utf8"), fs.statSync(file).mode, list()]).toEqual(["new", mode, before]);
  });

  it("writes through a link, also to a file that is not there yet", async (context) => {
    skipWithoutLinks(context);
    const dir = folder();
    fs.symlinkSync("real", path.join(dir, "link"));
    for (const text of ["first", "second"]) {
      await saveChosenFile(path.join(dir, "link"), text);
      expect(fs.lstatSync(path.join(dir, "link")).isSymbolicLink()).toBe(true);
      expect(fs.readFileSync(path.join(dir, "real"), "utf8")).toBe(text);
    }
    expect(fs.readdirSync(dir).sort()).toEqual(["link", "real"]);
  });

  onUnix("refuses a file whose owner or group the new one cannot have, and leaves it as it was", async () => {
    const dir = folder();
    const file = path.join(dir, "thread.md");
    fs.writeFileSync(file, "old");
    const stat = fs.promises.stat.bind(fs.promises);
    vi.spyOn(fs.promises, "stat").mockImplementation(async (place) => Object.assign(await stat(place), { gid: 65533 }) as never);
    await expect(saveChosenFile(file, "new")).rejects.toThrow("thread.md belongs to another account or group");
    expect(fs.readFileSync(file, "utf8")).toBe("old");
    expect(fs.readdirSync(dir)).toEqual(["thread.md"]);
  });
});
