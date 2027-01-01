import { execFileSync } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, it, vi } from "vitest";

import * as server from "../../shared/server";
import { FileEdits } from "./file-edit";
import * as userFs from "./userfs";

const platform = Object.getOwnPropertyDescriptor(process, "platform")!;
const sep = Object.getOwnPropertyDescriptor(path, "sep")!;
function restore(): void {
  Object.defineProperty(process, "platform", platform);
  Object.defineProperty(path, "sep", sep);
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
}
afterEach(restore);

it("refuses direct Windows network shares before editing (bug #5641)", async () => {
  Object.defineProperty(process, "platform", { value: "win32" });
  const editor = new FileEdits();
  const project = String.raw`\\share.example\project`;
  const file = project + String.raw`\notes.txt`;
  expect(await editor.canEdit(file, [project])).toBe(false);
  await expect(editor.save(file, [project], "", "updated"))
    .rejects.toThrow("Editing files on a network share is not supported here.");
});

const LOCAL = String.raw`C:\project`;

/** The Windows paths of these tests. What is under `LOCAL` is in the test machine's own `folder`. */
function windowsFiles(folder: string, resolved: (place: string) => string): void {
  Object.defineProperty(process, "platform", { value: "win32" });
  vi.stubEnv("SystemRoot", String.raw`C:\Windows`);
  vi.spyOn(userFs, "realPath").mockImplementation(async (place) => resolved(String(place)));
  Object.defineProperty(path, "sep", { ...sep, value: "\\" });
  // Read before the spies: on Windows `path.win32` is `path` itself.
  const { dirname, join } = path.win32;
  vi.spyOn(path, "dirname").mockImplementation(dirname);
  vi.spyOn(path, "join").mockImplementation(join);
  const here = (place: unknown) => String(place).replace(LOCAL, folder).replaceAll("\\", "/");
  const { lstat, mkdtemp, open, rename, rm } = fs;
  vi.spyOn(fs, "lstat").mockImplementation(((place: string, options: object) => lstat(here(place), options)) as typeof fs.lstat);
  vi.spyOn(fs, "open").mockImplementation((place, flags, mode) => open(here(place), flags, mode));
  vi.spyOn(fs, "mkdtemp").mockImplementation((async (prefix: string) =>
    (await mkdtemp(here(prefix))).replace(folder, LOCAL).replaceAll("/", "\\")) as typeof fs.mkdtemp);
  vi.spyOn(fs, "rename").mockImplementation((from, to) => rename(here(from), here(to)));
  vi.spyOn(fs, "rm").mockImplementation((place, options) => rm(here(place), options));
}

it("refuses a mapped Windows network drive by the share it resolves to (bug #5641)", async () => {
  windowsFiles("", (place) => place.replace("X:", String.raw`\\share.example\team`));
  const project = String.raw`X:\project`;
  const file = project + String.raw`\notes.txt`;
  const editor = new FileEdits();
  expect(await editor.canEdit(file, [project])).toBe(false);
  await expect(editor.save(file, [project], "", "updated"))
    .rejects.toThrow("Editing files on a network share is not supported here.");
});

it.skipIf(process.platform !== "win32" || !process.env.RUN_5641_MAPPED_FILE)("refuses a native mapped Windows share (bug #5641)", async () => {
  const file = process.env.RUN_5641_MAPPED_FILE;
  expect(file, "the native run requires its mapped-drive fixture").toBeTruthy();
  if (!file) throw new Error("Missing mapped-drive fixture");
  expect(path.win32.parse(file).root).toMatch(/^[A-Z]:\\$/i);
  expect(await userFs.realPath(file)).toMatch(/^\\\\/);
  const editor = new FileEdits();
  const roots = [path.dirname(file)];
  expect(await editor.canEdit(file, roots)).toBe(false);
  await expect(editor.save(file, roots, "", "updated"))
    .rejects.toThrow("Editing files on a network share is not supported here.");
});

it("edits a file on a local Windows drive without starting a program (bug #5641)", async () => {
  const folder = await fs.mkdtemp(path.join(os.tmpdir(), "file-edit-"));
  try {
    const real = path.join(folder, "notes.txt");
    await fs.writeFile(real, "before");
    const started = vi.spyOn(server, "runProgram").mockImplementation((_file, _args, _options, callback) => {
      callback(new Error("PowerShell is blocked here"), "", "");
    });
    // Node reads its own path functions at the first recursive removal: have that before the spies.
    await fs.mkdir(path.join(folder, "first"));
    await fs.rm(path.join(folder, "first"), { recursive: true });
    windowsFiles(folder, (place) => place);
    const project = LOCAL;
    const file = project + String.raw`\notes.txt`;
    const editor = new FileEdits();
    expect(await editor.canEdit(file, [project])).toBe(true);
    expect(await editor.save(file, [project], Buffer.from("before").toString("base64"), "after")).toEqual({ saved: true });
    expect(await fs.readFile(real, "utf8")).toBe("after");
    expect(started).not.toHaveBeenCalled();
  } finally {
    // The folder is removed by the test machine's own rules.
    restore();
    await fs.rm(folder, { recursive: true, force: true });
  }
});

it("saves through the native local filesystem (bug #5641)", async () => {
  const folder = await fs.mkdtemp(path.join(os.tmpdir(), "file-edit-local-"));
  try {
    const project = await userFs.realPath(folder);
    const file = path.join(project, "notes.txt");
    await fs.writeFile(file, "before");
    const editor = new FileEdits();
    expect(await editor.canEdit(file, [project])).toBe(true);
    expect(await editor.save(file, [project], Buffer.from("before").toString("base64"), "after")).toEqual({ saved: true });
    expect(await fs.readFile(file, "utf8")).toBe("after");
  } finally {
    await fs.rm(folder, { recursive: true, force: true });
  }
});

it("failed_save_preserves_original_bytes (bug #5606)", async () => {
  const folder = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "file-save-")));
  const file = path.join(folder, "note.txt");
  const original = Buffer.from("original bytes");
  const edits = new FileEdits();
  const open = fs.open.bind(fs);
  try {
    await fs.writeFile(file, original);
    const fault = vi.spyOn(fs, "open").mockImplementation(async (...args) => {
      const handle = await open(...args);
      vi.spyOn(handle, "writeFile").mockImplementationOnce(async (data) => {
        await handle.write(Buffer.from(data as Uint8Array).subarray(0, 3));
        throw Object.assign(new Error("No space left"), { code: "ENOSPC" });
      });
      return handle;
    });
    try {
      await expect(edits.save(file, [folder], original.toString("base64"), "new text"))
        .rejects.toMatchObject({ code: "ENOSPC" });
    } finally {
      fault.mockRestore();
    }
    expect(await fs.readFile(file)).toEqual(original);
    expect(await fs.readdir(folder)).toEqual(["note.txt"]);
    await expect(edits.save(file, [folder], original.toString("base64"), "new text"))
      .resolves.toEqual({ saved: true });
    expect(await fs.readFile(file, "utf8")).toBe("new text");
  } finally {
    await fs.rm(folder, { recursive: true, force: true });
  }
});

it.skipIf(process.platform !== "darwin")("mac_save_preserves_extended_attributes (#6438)", async () => {
  const folder = await fs.realpath(await fs.mkdtemp(path.join(os.tmpdir(), "file-save-")));
  const file = path.join(folder, "note.txt");
  const original = Buffer.from("original bytes");
  const attribute = "org.example.saved-marker";
  const value = "0001FF";
  const readAttribute = () => execFileSync("/usr/bin/xattr", ["-x", "-p", attribute, file], { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).replace(/\s/g, "");
  try {
    await fs.writeFile(file, original, { mode: 0o640 });
    execFileSync("/usr/bin/xattr", ["-x", "-w", attribute, value, file]);
    expect(readAttribute()).toBe(value);
    await expect(new FileEdits().save(file, [folder], original.toString("base64"), "new text"))
      .resolves.toEqual({ saved: true });
    expect(await fs.readFile(file, "utf8")).toBe("new text");
    expect((await fs.stat(file)).mode & 0o777).toBe(0o640);
    expect(readAttribute()).toBe(value);
  } finally {
    await fs.rm(folder, { recursive: true, force: true });
  }
});
