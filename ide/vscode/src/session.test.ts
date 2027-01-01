import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { systemProgram } from "../../../desktop/shared/programs";
import { nodeScript, runningHolder, shellFixtureDirectory, shellStandIn } from "../../../desktop/electron/src/test-ragon";
import { appServer } from "./node";
import { sessionCompatibility, versionCheckEnabled } from "./session";

// What the holder's script is changed to, in the native test. The holder built ahead (#4181) has no script: a changed one is not started.
const node = vi.hoisted(() => {
  const plain = (script: string) => script;
  // One started ahead and not yet told its order is ended with a change: the next start is its own.
  const ahead: { told: boolean; child: { kill(): boolean } }[] = [];
  let change = plain;
  return {
    plain, ahead,
    get change() { return change; },
    set change(to: (script: string) => string) { change = to; for (const one of ahead) if (!one.told) one.child.kill(); },
  };
});
vi.mock("node:child_process", async (original) => {
  const real = await original<typeof import("node:child_process")>();
  const spawn = (file: string, args: string[], options: object) => {
    const ahead = /[\\/]ragon-holder\.exe$/i.test(file) && !args.length;
    if (ahead && node.change !== node.plain) throw Object.assign(new Error("spawn UNKNOWN"), { code: "UNKNOWN" });
    const child = real.spawn(file, args.map((arg) => (arg.includes("RagonLeader") ? node.change(arg) : arg)), options);
    if (ahead && child.stdin) {
      const one = { told: false, child };
      node.ahead.push(one);
      const write = child.stdin.write.bind(child.stdin) as (...given: unknown[]) => boolean;
      child.stdin.write = ((...given: unknown[]) => { one.told = true; return write(...given); }) as typeof child.stdin.write;
    }
    return child;
  };
  return { ...real, spawn, default: { ...real, spawn } };
});

let dir: string;
beforeEach(() => {
  dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ix5-session-"));
});
afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

describe("versionCheckEnabled", () => {
  test("reads [features] ide_version_check from the home's config.toml, off unless true", () => {
    const env = { CODEX_HOME: dir };
    expect(versionCheckEnabled(env)).toBe(false);
    fs.writeFileSync(path.join(dir, "config.toml"), "[features]\nide_version_check = true\n");
    expect(versionCheckEnabled(env)).toBe(true);
    fs.writeFileSync(path.join(dir, "config.toml"), "ide_version_check = true\n");
    expect(versionCheckEnabled(env)).toBe(false);
    expect(versionCheckEnabled({})).toBe(false);
  });
});

test("asks a .cmd through the system's shell, whatever ComSpec says", async () => {
  const shell = shellStandIn(shellFixtureDirectory(dir), "ragon", 'console.log("ragon 0.9.12");\n');
  // The version check gives the program 5 s of its own (session.ts): on a loaded machine, ask again.
  await expect.poll(() => shell.within(() => sessionCompatibility(shell.script, shell.env, "0.9.12")), { timeout: 15_000 }).toEqual({ level: "ok", message: null });
}, 20_000);

test.skipIf(process.platform === "win32")("starts the app server and the version check through the holder on Windows, by the file's full name (#4181)", async () => {
  const holder = runningHolder(dir);
  const file = `/${nodeScript(dir, "ragon.exe", 'console.log("ragon 0.9.12");\n')}`;
  const real = Object.getOwnPropertyDescriptor(process, "platform")!;
  const root = process.env.SystemRoot;
  process.env.SystemRoot = holder.root;
  Object.defineProperty(process, "platform", { ...real, value: "win32" });
  try {
    expect(await sessionCompatibility(file, process.env, "0.9.12")).toEqual({ level: "ok", message: null });
    const said: string[] = [];
    const ended = new Promise<void>((resolve) => appServer({ path: file, via: "setting" }, { line: () => undefined, stderr: (line) => said.push(line), exit: () => resolve() }, { restart: null }).start());
    await ended;
    expect(holder.told()).toMatchObject([{ program: file, hold: "tree", window: "hidden", script: "" }, { program: file, hold: "server", window: "hidden", script: "" }]);
    expect(systemProgram("WindowsPowerShell\\v1.0\\powershell.exe").startsWith(holder.root)).toBe(true);
    // The file is gone: neither starts, whatever lies beside it.
    fs.renameSync(file, `${file}.com`);
    expect((await sessionCompatibility(file, process.env, "0.9.12")).level).toBe("refuse");
    await new Promise<void>((resolve) => appServer({ path: file, via: "setting" }, { line: () => undefined, stderr: (line) => said.push(line), exit: () => resolve() }, { restart: null }).start());
    expect(said.at(-1)).toContain("ENOENT");
    expect(holder.told()).toHaveLength(2);
  } finally {
    Object.defineProperty(process, "platform", real);
    if (root === undefined) delete process.env.SystemRoot;
    else process.env.SystemRoot = root;
  }
}, 20_000);

test.runIf(process.platform === "win32")("starts nothing for a file that disappears at the start on Windows itself", async () => {
  const file = path.join(dir, "ragon.exe");
  for (const ending of [".com", ".exe"]) fs.copyFileSync(systemProgram("whoami.exe"), `${file}${ending}`);
  let changed = 0;
  node.change = (script) => script.replace("if (!CreateProcessW", (text) => { changed++; return `File.Delete("${file.replaceAll("\\", "/")}"); ${text}`; });
  try {
    fs.copyFileSync(systemProgram("hostname.exe"), file);
    expect((await sessionCompatibility(file, process.env, "0.9.12")).level).toBe("refuse");
    expect(fs.existsSync(file)).toBe(false);
    fs.copyFileSync(systemProgram("hostname.exe"), file);
    const said: string[] = [];
    await new Promise<void>((resolve) => appServer({ path: file, via: "setting" }, { line: (line) => said.push(line), stderr: (line) => said.push(line), exit: () => resolve() }, { restart: null }).start());
    expect(said).toEqual([`could not start ${file}: spawn ${file} ENOENT`]);
    expect([changed, fs.existsSync(file)]).toEqual([2, false]);
  } finally {
    node.change = node.plain;
  }
}, 60_000);

// The stand-in is a shell script; Windows' `.cmd` wrapping is `command`'s, tested with the desktop's.
describe.skipIf(process.platform === "win32")("sessionCompatibility", () => {
  const ragon = (body: string): string => {
    const file = path.join(dir, "ragon");
    fs.writeFileSync(file, `#!/bin/sh\n${body}\n`, { mode: 0o755 });
    return file;
  };

  test("judges what the selected executable prints for --version", async () => {
    const file = ragon('[ "$1" = --version ] && echo "ragon 0.9.12"');
    expect(await sessionCompatibility(file, process.env, "0.9.12")).toEqual({ level: "ok", message: null });
    expect((await sessionCompatibility(file, process.env, "0.9.13")).level).toBe("warn");
    expect((await sessionCompatibility(ragon("echo ragon 0.9.2"), process.env, "0.9.12")).level).toBe("refuse");
  });

  test("refuses when the executable fails", async () => {
    const result = await sessionCompatibility(ragon("echo ragon 0.9.12; exit 1"), process.env, "0.9.12");
    expect(result).toMatchObject({ level: "refuse" });
    expect(result.message).toContain("version check");
  });
});
