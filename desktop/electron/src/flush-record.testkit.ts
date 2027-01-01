// What a power loss leaves of a file that was just written: a rename can reach the disk before the
// data it names, and is itself on the disk only once its folder is. So a file must be synced, then
// take its name, and then its folder must be synced. A folder made for it is a name in the folder above.
import fs from "node:fs";
import path from "node:path";

import { expect, vi } from "vitest";

const real = (file: fs.PathLike) => path.join(fs.realpathSync(path.dirname(String(file))), path.basename(String(file)));

/**
 * For a test that is about to say it is on another system: folders are still opened as this one can
 * sync them, on Windows for writing and elsewhere for reading. Files are opened as asked.
 */
export function openFoldersAsHere(): void {
  const here = process.platform === "win32" ? "r+" : "r";
  const access = (at: fs.PathLike, flags: string | number | undefined) =>
    (flags === "r" || flags === "r+") && fs.statSync(at, { throwIfNoEntry: false })?.isDirectory() ? here : flags;
  const openSync = fs.openSync.bind(fs);
  const open = fs.promises.open.bind(fs.promises);
  vi.spyOn(fs, "openSync").mockImplementation((at, flags, mode) => openSync(at, access(at, flags)!, mode));
  vi.spyOn(fs.promises, "open").mockImplementation((at, flags, mode) => open(at, access(at, flags), mode));
}

/** Watches from now until `vi.restoreAllMocks`. */
export function recordFlushes() {
  const events: { synced?: string; named?: string; from?: string; made?: string }[] = [];
  const opened = new Map<number, string>();
  const named = (from: fs.PathLike, to: fs.PathLike) => events.push({ named: real(to), from: real(from) });
  /** Each folder that `mkdir` made: from the one asked for up to the first new one, which it names. */
  const made = (folder: fs.PathLike, first: string | undefined) => {
    if (first === undefined) return;
    // Windows names the first new folder as \\?\C:\..., which realpathSync cannot follow.
    const top = fs.realpathSync(process.platform === "win32" ? first.replace(/^\\\\\?\\(?=[A-Za-z]:)/, "") : first);
    for (let at = fs.realpathSync(folder); at.length >= top.length; at = path.dirname(at)) events.push({ made: at });
  };
  const mkdirSync = fs.mkdirSync.bind(fs);
  const mkdir = fs.promises.mkdir.bind(fs.promises);
  const openSync = fs.openSync.bind(fs);
  const fsyncSync = fs.fsyncSync.bind(fs);
  const renameSync = fs.renameSync.bind(fs);
  const linkSync = fs.linkSync.bind(fs);
  const open = fs.promises.open.bind(fs.promises);
  const writeFile = fs.promises.writeFile.bind(fs.promises);
  const rename = fs.promises.rename.bind(fs.promises);
  const link = fs.promises.link.bind(fs.promises);
  vi.spyOn(fs, "mkdirSync").mockImplementation((folder, options) => {
    const first = mkdirSync(folder, options);
    made(folder, first);
    return first;
  });
  vi.spyOn(fs.promises, "mkdir").mockImplementation(async (folder, options) => {
    const first = await mkdir(folder, options);
    made(folder, first);
    return first;
  });
  vi.spyOn(fs, "openSync").mockImplementation((...args) => {
    const descriptor = openSync(...args);
    opened.set(descriptor, real(args[0]));
    return descriptor;
  });
  vi.spyOn(fs, "fsyncSync").mockImplementation((descriptor) => {
    fsyncSync(descriptor);
    events.push({ synced: opened.get(descriptor) });
  });
  vi.spyOn(fs, "renameSync").mockImplementation((from, to) => {
    renameSync(from, to);
    named(from, to);
  });
  vi.spyOn(fs, "linkSync").mockImplementation((from, to) => {
    linkSync(from, to);
    named(from, to);
  });
  vi.spyOn(fs.promises, "open").mockImplementation(async (...args) => {
    const handle = await open(...args);
    const sync = handle.sync.bind(handle);
    const place = real(args[0]);
    handle.sync = async () => {
      await sync();
      events.push({ synced: place });
    };
    return handle;
  });
  vi.spyOn(fs.promises, "writeFile").mockImplementation(async (...args) => {
    await writeFile(...args);
    if (typeof args[2] === "object" && args[2]?.flush) events.push({ synced: real(args[0] as string) });
  });
  vi.spyOn(fs.promises, "rename").mockImplementation(async (from, to) => {
    await rename(from, to);
    named(from, to);
  });
  vi.spyOn(fs.promises, "link").mockImplementation(async (from, to) => {
    await link(from, to);
    named(from, to);
  });
  return {
    /** Every folder that was made for `file` is on the disk too. */
    expectFoldersDurable(file: string): void {
      const above = events.flatMap(({ made }, at) => made && real(file).startsWith(made + path.sep) ? [{ made, at }] : []);
      expect(above.length, `folders were made for ${path.basename(file)}`).toBeGreaterThan(0);
      expect(above.filter(({ made, at }) => !events.slice(at).some((event) => event.synced === path.dirname(made))).map(({ made }) => path.basename(made)),
        `new folders that a power loss can take with ${path.basename(file)}`).toEqual([]);
    },
    /** Every name on the way from `top` down to `file`'s folder was put on the disk, whoever made it. */
    expectWayDurable(file: string, top: string): void {
      const missing: string[] = [];
      for (let at = path.dirname(real(file)); at !== fs.realpathSync(top); at = path.dirname(at)) {
        if (!events.some((event) => event.synced === path.dirname(at))) missing.push(path.basename(at));
      }
      expect(missing, `folders that a power loss can take with ${path.basename(file)}`).toEqual([]);
    },
    expectDurable(file: string): void {
      const target = real(file);
      const at = events.map((event) => event.named).lastIndexOf(target);
      const content = at >= 0 && events.slice(0, at).some((event) => event.synced === events[at].from);
      const name = at >= 0 && events.slice(at).some((event) => event.synced === path.dirname(target));
      expect({ replaced: at >= 0, content, name }, `${path.basename(file)} is on the disk`).toEqual({ replaced: true, content: true, name: true });
    },
  };
}
