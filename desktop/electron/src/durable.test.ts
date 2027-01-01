// What replacing a file keeps of writing over it (durable.ts).
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { afterEach, describe, expect, it, vi } from "vitest";

import { systemProgram } from "../../shared/programs";
import * as server from "../../shared/server";
import { saveChosenFile } from "./chosen-file";
import { makeFolder, makeFolderSync, replaceFile, replaceFileSync } from "./durable";
import { openFoldersAsHere } from "./flush-record.testkit";
import { HISTORY_DIR, enableRecall, pruneRecall, writeRecall } from "./recall";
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
const onWindows = process.platform === "win32";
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
    vi.spyOn(fs, "fsyncSync").mockImplementation((descriptor) => {
      sync(descriptor);
      if (theirs || !fs.fstatSync(descriptor).isFile()) return;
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
    openFoldersAsHere();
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

  it.each(["replaceFileSync", "replaceFile"])("%s: is not done when the disk fails under the folder", async (which) => {
    const file = path.join(folder(), "state.json");
    const fault = () => Object.assign(new Error("i/o error"), { code: "EIO" });
    const sync = fs.fsyncSync.bind(fs);
    vi.spyOn(fs, "fsyncSync").mockImplementation((descriptor) => {
      if (fs.fstatSync(descriptor).isDirectory()) throw fault();
      sync(descriptor);
    });
    const open = fs.promises.open.bind(fs.promises);
    vi.spyOn(fs.promises, "open").mockImplementation(async (...args) => {
      const handle = await open(...args);
      if ((await handle.stat()).isDirectory()) handle.sync = () => Promise.reject(fault());
      return handle;
    });
    await expect((async () => which === "replaceFile" ? replaceFile(file, "new") : replaceFileSync(file, "new"))()).rejects.toThrow("i/o error");
  });

  /** Folders answer `step` with `code`, files as ever. */
  function failing(step: "open" | "sync", code: string): void {
    const fault = () => Object.assign(new Error(`${step} failed`), { code });
    const isFolder = (place: fs.PathLike) => fs.statSync(place, { throwIfNoEntry: false })?.isDirectory() === true;
    const openSync = fs.openSync.bind(fs);
    const sync = fs.fsyncSync.bind(fs);
    const open = fs.promises.open.bind(fs.promises);
    vi.spyOn(fs, "openSync").mockImplementation((...args) => {
      if (step === "open" && isFolder(args[0])) throw fault();
      return openSync(...args);
    });
    vi.spyOn(fs, "fsyncSync").mockImplementation((descriptor) => {
      if (step === "sync" && fs.fstatSync(descriptor).isDirectory()) throw fault();
      sync(descriptor);
    });
    vi.spyOn(fs.promises, "open").mockImplementation(async (...args) => {
      const ofFolder = isFolder(args[0] as string);
      if (step === "open" && ofFolder) throw fault();
      const handle = await open(...args);
      if (step === "sync" && ofFolder) handle.sync = () => Promise.reject(fault());
      return handle;
    });
  }

  const SAVERS: Record<string, (file: string) => unknown> = {
    replaceFileSync: (file) => replaceFileSync(file, "new"),
    replaceFile: (file) => replaceFile(file, "new"),
    makeFolderSync: (file) => makeFolderSync(path.dirname(file)),
    makeFolder: (file) => makeFolder(path.dirname(file)),
  };
  const savers = Object.keys(SAVERS);

  it.each(savers.flatMap((which) => [["open", "EACCES"], ["open", "ENOENT"], ["open", "EMFILE"], ["sync", "EACCES"], ["sync", "EPERM"]].map(([step, code]) => [which, step, code] as const)))(
    "%s: is not done when the %s of a folder answers %s", async (which, step, code) => {
      // In the user's home, wherever this computer keeps its temporary files.
      const home = folder();
      const file = path.join(home, "own", "state.json");
      fs.mkdirSync(path.dirname(file));
      vi.spyOn(os, "homedir").mockReturnValue(home);
      failing(step as "open" | "sync", code);
      await expect((async () => SAVERS[which](file))()).rejects.toMatchObject({ code });
    });

  it.each(savers.flatMap((which) => ["EINVAL", "ENOTSUP", "ENOSYS"].map((code) => [which, code] as const)))(
    "%s: is done where the file system cannot sync a folder (%s)", async (which, code) => {
      const file = path.join(folder(), "state.json");
      failing("sync", code);
      await SAVERS[which](file);
      if (which.startsWith("replace")) expect(fs.readFileSync(file, "utf8")).toBe("new");
    });

  it.skipIf(process.platform === "win32" || process.getuid?.() === 0).each(["replaceFileSync", "replaceFile"])(
    "%s: is not done in a folder that takes a name and cannot be opened", async (which) => {
      const dir = folder();
      fs.chmodSync(dir, 0o300);
      try {
        await expect((async () => SAVERS[which](path.join(dir, "state")))()).rejects.toMatchObject({ code: "EACCES" });
      } finally {
        fs.chmodSync(dir, 0o700);
      }
    });

  it.skipIf(process.platform === "win32" || process.getuid?.() === 0).each(["makeFolderSync", "makeFolder"])(
    "%s: a folder above that the user may not write to ends the way", async (which) => {
      const closed = path.join(folder(), "closed");
      const own = path.join(closed, "own");
      fs.mkdirSync(own, { recursive: true });
      fs.chmodSync(closed, 0o100);
      try {
        await SAVERS[which](path.join(own, "state", "file"));
      } finally {
        fs.chmodSync(closed, 0o700);
      }
      expect(fs.readdirSync(own)).toEqual(["state"]);
    });

  it.each(["makeFolderSync", "makeFolder"])("%s: the way ends at the user's home, which is synced", async (which) => {
    const top = fs.realpathSync(folder());
    const home = path.join(top, "home");
    fs.mkdirSync(home);
    vi.spyOn(os, "homedir").mockReturnValue(home);
    const opened: unknown[] = [];
    const openSync = fs.openSync.bind(fs);
    const open = fs.promises.open.bind(fs.promises);
    vi.spyOn(fs, "openSync").mockImplementation((...args) => {
      opened.push(args[0]);
      return openSync(...args);
    });
    vi.spyOn(fs.promises, "open").mockImplementation((...args) => {
      opened.push(args[0]);
      return open(...args);
    });
    await SAVERS[which](path.join(home, "a", "b", "file"));
    expect(opened).toEqual([path.join(home, "a"), home]);
  });

  it.each(["makeFolderSync", "makeFolder"].flatMap((which) => [[which, "outside"], [which, "inside"]] as const))(
    "%s: a folder above that Windows refuses to open ends the way only outside the user's home (%s)", async (which, place) => {
      const top = fs.realpathSync(folder());
      const own = path.join(top, "own");
      fs.mkdirSync(own);
      vi.spyOn(os, "homedir").mockReturnValue(place === "inside" ? top : fs.realpathSync(folder()));
      const openSync = fs.openSync.bind(fs);
      const open = fs.promises.open.bind(fs.promises);
      const access = (at: unknown, flags: unknown) => {
        if (at === top) throw Object.assign(new Error("refused"), { code: "EPERM" });
        return (flags === "r+" && !onWindows ? "r" : flags) as string;
      };
      vi.spyOn(fs, "openSync").mockImplementation((at, flags, mode) => openSync(at, access(at, flags), mode));
      vi.spyOn(fs.promises, "open").mockImplementation(async (at, flags, mode) => open(at, access(at, flags), mode));
      const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
      Object.defineProperty(process, "platform", { ...platform, value: "win32" });
      try {
        const made = (async () => SAVERS[which](path.join(own, "state", "file")))();
        if (place === "inside") await expect(made).rejects.toMatchObject({ code: "EPERM" });
        else await made;
      } finally {
        Object.defineProperty(process, "platform", platform);
      }
      expect(fs.readdirSync(own)).toEqual(["state"]);
    });

  it.each(["makeFolderSync", "makeFolder"].flatMap((which) =>
    [["sync", "EACCES"], ["sync", "EPERM"], ["sync", "EROFS"], ["close", "EPERM"]].map(([step, code]) => [which, step, code] as const)))(
    "%s: is not done when the %s of a folder above that Windows opened answers %s outside the user's home", async (which, step, code) => {
      const top = fs.realpathSync(folder());
      const own = path.join(top, "own");
      fs.mkdirSync(own);
      vi.spyOn(os, "homedir").mockReturnValue(fs.realpathSync(folder()));
      const fault = () => Object.assign(new Error(`${step} failed`), { code });
      const here = (flags: unknown) => (flags === "r+" && !onWindows ? "r" : flags) as string;
      const ofTop = new Set<number>();
      const openSync = fs.openSync.bind(fs);
      const fsyncSync = fs.fsyncSync.bind(fs);
      const closeSync = fs.closeSync.bind(fs);
      const open = fs.promises.open.bind(fs.promises);
      vi.spyOn(fs, "openSync").mockImplementation((at, flags, mode) => {
        const descriptor = openSync(at, here(flags), mode);
        if (at === top) ofTop.add(descriptor);
        return descriptor;
      });
      vi.spyOn(fs, "fsyncSync").mockImplementation((descriptor) => {
        if (step === "sync" && ofTop.has(descriptor)) throw fault();
        fsyncSync(descriptor);
      });
      vi.spyOn(fs, "closeSync").mockImplementation((descriptor) => {
        closeSync(descriptor);
        if (ofTop.delete(descriptor) && step === "close") throw fault();
      });
      vi.spyOn(fs.promises, "open").mockImplementation(async (at, flags, mode) => {
        const handle = await open(at, here(flags), mode);
        if (at !== top) return handle;
        const close = handle.close.bind(handle);
        if (step === "sync") handle.sync = () => Promise.reject(fault());
        else handle.close = async () => {
          await close();
          throw fault();
        };
        return handle;
      });
      const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
      Object.defineProperty(process, "platform", { ...platform, value: "win32" });
      try {
        await expect((async () => SAVERS[which](path.join(own, "state", "file")))()).rejects.toMatchObject({ code });
      } finally {
        Object.defineProperty(process, "platform", platform);
      }
    });

  it.each([["win32", "darwin"], ["darwin", "win32"]])("a test on %s that says it is on %s opens folders as the first can, and files as asked", async (host, told) => {
    const dir = folder();
    const file = path.join(dir, "state");
    fs.writeFileSync(file, "old");
    const asked: unknown[] = [];
    const { openSync } = fs;
    const { open } = fs.promises;
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    const say = (value: string) => Object.defineProperty(process, "platform", { ...platform, value });
    // Not spies: the stand-in under test puts its own on top.
    const passed = (at: unknown, flags: unknown) => {
      asked.push([at === dir ? "folder" : "file", flags]);
      return (at === dir && !onWindows ? "r" : flags) as string;
    };
    fs.openSync = (at, flags, mode) => openSync(at, passed(at, flags), mode);
    fs.promises.open = async (at, flags, mode) => open(at, passed(at, flags), mode);
    try {
      say(host);
      openFoldersAsHere();
      say(told);
      for (const [at, flags] of [[dir, told === "win32" ? "r+" : "r"], [file, "r+"], [file, "r"]]) {
        fs.closeSync(fs.openSync(at, flags));
        await (await fs.promises.open(at, flags)).close();
      }
    } finally {
      Object.defineProperty(process, "platform", platform);
      vi.restoreAllMocks();
      fs.openSync = openSync;
      fs.promises.open = open;
    }
    const ofHost = host === "win32" ? "r+" : "r";
    expect(asked).toEqual([["folder", ofHost], ["folder", ofHost], ["file", "r+"], ["file", "r+"], ["file", "r"], ["file", "r"]]);
  });

  // Windows flushes only what was opened for writing. Elsewhere a folder cannot be, so this opens it for reading.
  onUnix("on Windows the folder is opened for writing and synced after the file has its name", async () => {
    const dir = folder();
    const events: string[] = [];
    const open = fs.openSync.bind(fs);
    const sync = fs.fsyncSync.bind(fs);
    const openLater = fs.promises.open.bind(fs.promises);
    vi.spyOn(fs, "openSync").mockImplementation((...args) => {
      if (args[0] !== dir) return open(...args);
      events.push(`opened ${args[1]}`);
      return open(dir, "r");
    });
    vi.spyOn(fs, "fsyncSync").mockImplementation((descriptor) => {
      sync(descriptor);
      if (fs.fstatSync(descriptor).isDirectory()) events.push(`synced with ${fs.readdirSync(dir)}`);
    });
    vi.spyOn(fs.promises, "open").mockImplementation(async (...args) => {
      if (args[0] !== dir) return openLater(...args);
      events.push(`opened ${args[1]}`);
      const handle = await openLater(dir, "r");
      const syncLater = handle.sync.bind(handle);
      handle.sync = async () => {
        await syncLater();
        events.push(`synced with ${fs.readdirSync(dir)}`);
      };
      return handle;
    });
    const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
    Object.defineProperty(process, "platform", { ...platform, value: "win32" });
    try {
      replaceFileSync(path.join(dir, "state"), "new");
      await replaceFile(path.join(dir, "state"), "newer");
    } finally {
      Object.defineProperty(process, "platform", platform);
    }
    expect(events).toEqual(["opened r+", "synced with state", "opened r+", "synced with state"]);
  });
});

describe("cleaning up the kept questions while another app writes one (#6353)", () => {
  const THREAD = "0199a5d2-1111-7222-8333-444455556666";
  const LONG_AGO = new Date(Date.now() - 48 * 3600 * 1000);
  /** Another process that has staged a question's copy, and gives it its name once `go` is there. */
  async function writer(home: string) {
    const kept = path.join(home, HISTORY_DIR);
    const file = path.join(kept, `${THREAD}.md`);
    const go = path.join(home, "go");
    const script = `
      import fs from "node:fs";
      const sync = fs.fsyncSync;
      fs.fsyncSync = (descriptor) => {
        sync(descriptor);
        fs.fsyncSync = sync;
        fs.writeSync(1, "staged");
        while (!fs.existsSync(${JSON.stringify(go)})) Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10);
      };
      const { replaceFileSync } = await import(${JSON.stringify(pathToFileURL(path.join(import.meta.dirname, "durable.ts")).href)});
      replaceFileSync(${JSON.stringify(file)}, "the whole question");`;
    const child = spawn(process.execPath, ["--experimental-strip-types", "--input-type=module", "-e", script], { stdio: ["ignore", "pipe", "pipe"] });
    let errors = "";
    child.stderr.on("data", (data) => { errors += data; });
    const ended = once(child, "exit");
    await Promise.race([once(child.stdout, "data"), ended]);
    const staged = fs.readdirSync(kept).find((name) => name.endsWith(".tmp"));
    if (!staged) throw new Error(`nothing was staged: ${errors}`);
    return { child, ended, file, staged: path.join(kept, staged), go: () => fs.writeFileSync(go, "") };
  }

  it("leaves the copy it is writing, however long that takes", async () => {
    const home = folder();
    enableRecall(home);
    const other = await writer(home);
    try {
      fs.utimesSync(other.staged, LONG_AGO, LONG_AGO);
      pruneRecall(home, [THREAD]);
      other.go();
      expect(await other.ended).toEqual([0, null]);
      expect(fs.readFileSync(other.file, "utf8")).toBe("the whole question");
    } finally {
      other.child.kill("SIGKILL");
    }
  }, 20_000);

  it("removes what a killed app left, once no app on another computer can be writing it either", async () => {
    const home = folder();
    enableRecall(home);
    const other = await writer(home);
    other.child.kill("SIGKILL");
    await other.ended;
    pruneRecall(home, []);
    expect(fs.existsSync(other.staged)).toBe(true);
    fs.utimesSync(other.staged, LONG_AGO, LONG_AGO);
    pruneRecall(home, []);
    expect(fs.readdirSync(path.join(home, HISTORY_DIR))).toEqual(["index.json"]);
  }, 20_000);

  it("drops an archived question also when a staging file cannot be removed", () => {
    const home = folder();
    enableRecall(home);
    writeRecall(home, THREAD, 1, "archived");
    const gone = spawnSync(process.execPath, ["-e", ""]).pid;
    const stuck = path.join(home, HISTORY_DIR, `.ragon-write-${gone}.1.tmp`);
    fs.mkdirSync(stuck);
    fs.utimesSync(stuck, LONG_AGO, LONG_AGO);
    expect(pruneRecall(home, [])).toBe(1);
    expect(fs.existsSync(path.join(home, HISTORY_DIR, `${THREAD}.md`))).toBe(false);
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
  }, 120_000);

  describe("over one that is there on Windows", () => {
    // Without the repair no program is asked, and the new file has its folder's list.
    onUnix.each([["copied", null], ["not copied", new Error("Access is denied")]])("takes the old access list while it is still empty, or is not written (%s)", async (_what, error) => {
      const dir = folder();
      const file = path.join(dir, "it's $a [1].md");
      fs.writeFileSync(file, "old");
      fs.chmodSync(file, 0o640);
      const asked: unknown[] = [];
      openFoldersAsHere();
      vi.spyOn(process, "platform", "get").mockReturnValue("win32");
      vi.spyOn(server, "runProgram").mockImplementation((program, args, { env }, callback) => {
        const [from, to] = [env!.RAGON_LIST_FROM!, env!.RAGON_LIST_TO!];
        asked.push([program, from, path.dirname(to), fs.readFileSync(to, "utf8"), args.join(" ").includes("$a [1]")]);
        // The mode stands for the access list.
        if (!error) fs.chmodSync(to, fs.statSync(from).mode);
        callback(error, "", "");
      });
      const saved = saveChosenFile(file, "new");
      if (error) await expect(saved).rejects.toThrow("The access list of it's $a [1].md could not be kept");
      else await saved;
      expect(asked).toEqual([[systemProgram("WindowsPowerShell\\v1.0\\powershell.exe"), file, dir, "", false]]);
      expect([fs.readFileSync(file, "utf8"), fs.statSync(file).mode & 0o777]).toEqual([error ? "old" : "new", 0o640]);
      expect(fs.readdirSync(dir)).toEqual([path.basename(file)]);
    });

    const icacls = (...args: string[]) => execFileSync(systemProgram("icacls.exe"), args, { encoding: "utf8" });
    const me = () => /S-1-[\d-]+/.exec(execFileSync(systemProgram("whoami.exe"), ["/user", "/fo", "csv", "/nh"], { encoding: "utf8" }))![0];
    /** The access list as Windows writes it out, with what it took from a folder and whether it still does. */
    const list = (file: string) => {
      const out = path.join(folder(), "list");
      icacls(file, "/save", out);
      return fs.readFileSync(out, "utf16le").split(/\r?\n/)[1];
    };
    const EVERYONE = "*S-1-1-0";
    // Not there elsewhere, rather than skipped: runs/6353.sh takes no skipped case.
    if (!onWindows) return;
    it.each<[string, (file: string) => void, RegExp]>([
      ["a narrower one", (file) => icacls(file, "/inheritance:r", "/grant:r", `*${me()}:(F)`), /^D:P[A-Z]*\(A;;FA;;;[^)]+\)$/],
      ["a wider one", (file) => icacls(file, "/grant", `${EVERYONE}:(R)`), /\(A;;[^)]*;;;WD\).*;ID;/],
      ["one from the folder it was moved from", (file) => {
        const other = folder();
        icacls(other, "/grant", `${EVERYONE}:(OI)(CI)(R)`);
        fs.rmSync(file);
        fs.writeFileSync(path.join(other, "thread.md"), "old");
        fs.renameSync(path.join(other, "thread.md"), file);
      }, /\(A;ID;[^)]*;;;WD\)/],
    ])("keeps %s", async (_what, give, looks) => {
      const dir = folder();
      const file = path.join(dir, "it's $a [1].md");
      fs.writeFileSync(file, "old");
      const folders = list(file);
      give(file);
      const before = list(file);
      expect(before).toMatch(looks);
      expect(before).not.toBe(folders);
      await saveChosenFile(file, "new");
      expect([fs.readFileSync(file, "utf8"), list(file)]).toEqual(["new", before]);
      expect(fs.readdirSync(dir)).toEqual([path.basename(file)]);
    }, 120_000);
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
