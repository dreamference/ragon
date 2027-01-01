// What a power loss leaves of a file that was just written: a rename can reach the disk before the
// data it names, and is itself on the disk only once its folder is. So a file must be synced, then
// take its name, and then its folder must be synced.
import fs from "node:fs";
import path from "node:path";

import { expect, vi } from "vitest";

const real = (file: fs.PathLike) => path.join(fs.realpathSync(path.dirname(String(file))), path.basename(String(file)));

/** Watches from now until `vi.restoreAllMocks`. */
export function recordFlushes() {
  const events: { synced?: string; named?: string; from?: string }[] = [];
  const opened = new Map<number, string>();
  const named = (from: fs.PathLike, to: fs.PathLike) => events.push({ named: real(to), from: real(from) });
  const openSync = fs.openSync.bind(fs);
  const fsyncSync = fs.fsyncSync.bind(fs);
  const renameSync = fs.renameSync.bind(fs);
  const linkSync = fs.linkSync.bind(fs);
  const open = fs.promises.open.bind(fs.promises);
  const writeFile = fs.promises.writeFile.bind(fs.promises);
  const rename = fs.promises.rename.bind(fs.promises);
  const link = fs.promises.link.bind(fs.promises);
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
    expectDurable(file: string): void {
      const target = real(file);
      const at = events.map((event) => event.named).lastIndexOf(target);
      const content = at >= 0 && events.slice(0, at).some((event) => event.synced === events[at].from);
      // Windows has no sync of a folder.
      const name = process.platform === "win32" ||
        (at >= 0 && events.slice(at).some((event) => event.synced === path.dirname(target)));
      expect({ replaced: at >= 0, content, name }, `${path.basename(file)} is on the disk`).toEqual({ replaced: true, content: true, name: true });
    },
  };
}
