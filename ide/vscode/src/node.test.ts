import type { ChildProcessWithoutNullStreams } from "node:child_process";
import { EventEmitter } from "node:events";
import fs, { readFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import { describe, expect, it } from "vitest";

import { ChildProcess, encodeLine, parseLine, restartDelay } from "../../../desktop/shared/server";
import {
  APP_SERVER_ARGS,
  AppServer,
  HOST_ID_PREFIX,
  INSTALL_COMMAND,
  RELEASE_PAGE,
  WINDOWS_INSTALL_COMMAND,
  childEnvironment,
  findRagon,
  installLocations,
  notInstalled,
} from "./node";
import { MAX_PENDING, STATE_LIMIT } from "./policy";
import { STRINGS, stringsFor } from "./strings";

const files = (...present: string[]) => (candidate: string) => present.includes(candidate);

describe("the binary finder (T3, spec 3.2)", () => {
  it("1: the setting wins over PATH and the install places", () => {
    const found = findRagon({ setting: "/opt/r/ragon", env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files("/opt/r/ragon", "/usr/bin/ragon") });
    expect(found).toEqual({ path: "/opt/r/ragon", via: "setting" });
  });
  it("a setting naming no file is not silently replaced by another binary", () => {
    expect(findRagon({ setting: "/nope", env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files("/usr/bin/ragon") })).toBeNull();
    expect(notInstalled("/nope").message).toContain("/nope");
  });
  it("2: PATH of the host, absolute entries only", () => {
    const found = findRagon({ env: { PATH: ":rel/bin:/usr/local/bin:/usr/bin" }, platform: "linux", home: "/h", isFile: files("rel/bin/ragon", "/usr/bin/ragon") });
    expect(found).toEqual({ path: "/usr/bin/ragon", via: "path" });
  });
  it("3: the install places, per platform", () => {
    expect(findRagon({ env: { PATH: "" }, platform: "linux", home: "/h", isFile: files("/h/.local/bin/ragon") })).toEqual({ path: "/h/.local/bin/ragon", via: "install" });
    expect(installLocations("darwin", {}, "/h")).toContain("/Applications/Ragon.app/Contents/Resources/ragon");
    const win = findRagon({ env: { Path: "C:\\x", LOCALAPPDATA: "C:\\Users\\u\\AppData\\Local" }, platform: "win32", isFile: files("C:\\Users\\u\\AppData\\Local\\Programs\\Ragon\\bin\\ragon.exe") });
    expect(win?.via).toBe("install");
  });
  it("Windows looks for ragon.exe on PATH", () => {
    expect(findRagon({ env: { Path: "C:\\tools" }, platform: "win32", isFile: files("C:\\tools\\ragon.exe") })).toEqual({ path: "C:\\tools\\ragon.exe", via: "path" });
  });
  it("4: nothing found offers the install command and the release page only", () => {
    expect(findRagon({ env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files() })).toBeNull();
    const posix = notInstalled(undefined, "linux");
    expect(posix.message).toBe("Ragon is not installed on this machine");
    expect(posix.command).toBe(INSTALL_COMMAND);
    expect(posix.command).not.toMatch(/https?:\/\//i);
    expect(posix.link).toBe(RELEASE_PAGE);
    const win = notInstalled(undefined, "win32");
    expect(win.command).toBe(WINDOWS_INSTALL_COMMAND);
    expect(win.command).not.toMatch(/https?:\/\//i);
    expect(win.link).toBe(RELEASE_PAGE);
  });
});

describe("the child", () => {
  it("runs the desktop app's command and environment", () => {
    expect(APP_SERVER_ARGS).toEqual(["-c", "features.code_mode_host=true", "app-server"]);
    expect(childEnvironment({ A: "1" })).toEqual({ A: "1", LOG_FORMAT: "json", RUST_LOG: "warn" });
    expect(childEnvironment({ RUST_LOG: "debug" }).RUST_LOG).toBe("debug");
  });
  it("frames JSON lines", () => {
    expect(encodeLine({ a: 1 })).toBe('{"a":1}\n');
    expect(parseLine('{"a":1}')).toEqual({ a: 1 });
    expect(parseLine("not json")).toBeNull();
  });
  it("backs off by doubling, capped", () => {
    const policy = { max: 5, delayMs: 100, maxDelayMs: 350 };
    expect([1, 2, 3, 4].map((n) => restartDelay(policy, n))).toEqual([100, 200, 350, 350]);
  });
  const script = (body: string) => ({ file: process.execPath, args: ["-e", body] });
  const waitFor = async (check: () => boolean) => {
    for (let i = 0; i < 200 && !check(); i++) await new Promise((r) => setTimeout(r, 20));
    expect(check()).toBe(true);
  };

  it("echoes lines both ways and splits a stream into whole lines", async () => {
    const lines: string[] = [];
    const errs: string[] = [];
    const proc = new ChildProcess(
      script(`process.stderr.write("hello\\n"); process.stdout.write('{"a":'); setTimeout(()=>process.stdout.write('1}\\n\\n{"b":2}\\n'),30); process.stdin.on("data",d=>process.stdout.write(d)); setTimeout(()=>{},3000)`),
      { line: (l) => lines.push(l), stderr: (l) => errs.push(l), exit: () => undefined },
    );
    proc.start();
    await waitFor(() => lines.length >= 2);
    expect(lines.slice(0, 2)).toEqual(['{"a":1}', '{"b":2}']);
    expect(errs).toContain("hello");
    expect(proc.write({ c: 3 })).toBe(true);
    await waitFor(() => lines.includes('{"c":3}'));
    proc.stop();
    expect(proc.write({ d: 4 })).toBe(false);
  });

  it("reports a missing binary on stderr and as an exit", async () => {
    const errs: string[] = [];
    const exits: Array<number | null> = [];
    const proc = new ChildProcess({ file: "/nonexistent/ragon", args: [] }, { line: () => undefined, stderr: (l) => errs.push(l), exit: (c) => exits.push(c) });
    proc.start();
    await waitFor(() => exits.length === 1);
    expect(errs[0]).toContain("could not start /nonexistent/ragon");
    expect(proc.running).toBe(false);
  });

  it("restarts after an unexpected exit, up to the limit, and not after stop", async () => {
    const exits: Array<number | null> = [];
    const restarts: number[] = [];
    const proc = new ChildProcess(script("process.exit(3)"), { line: () => undefined, stderr: () => undefined, exit: (c) => exits.push(c), restarting: (n) => restarts.push(n) }, { restart: { max: 2, delayMs: 10, stableMs: 60_000 } });
    proc.start();
    await waitFor(() => exits.length === 3);
    await new Promise((r) => setTimeout(r, 100));
    expect(exits).toEqual([3, 3, 3]);
    expect(restarts).toEqual([1, 2]);
    expect(proc.running).toBe(false);
  });

  it("stop cancels a pending restart", async () => {
    const exits: Array<number | null> = [];
    const proc = new ChildProcess(script("process.exit(1)"), { line: () => undefined, stderr: () => undefined, exit: (c) => exits.push(c) }, { restart: { max: 3, delayMs: 200 } });
    proc.start();
    await waitFor(() => exits.length === 1);
    proc.stop();
    await new Promise((r) => setTimeout(r, 350));
    expect(exits).toHaveLength(1);
    expect(proc.running).toBe(false);
  });

  function fakeChild() {
    const emitter = new EventEmitter();
    const stdin = new PassThrough();
    const stdout = new PassThrough();
    const stderr = new PassThrough();
    return Object.assign(emitter, {
      pid: 4242,
      stdin,
      stdout,
      stderr,
      kill: () => true,
    }) as unknown as ChildProcessWithoutNullStreams & {
      stdin: PassThrough;
      stdout: PassThrough;
      stderr: PassThrough;
    };
  }

  it("delivers trailing stdout and stderr lines flushed after exit before stdio close", async () => {
    const fake = fakeChild();
    const lines: string[] = [];
    const errs: string[] = [];
    const exits: Array<number | null> = [];
    const proc = new ChildProcess(
      { file: "/bin/ragon", args: [] },
      { line: (l) => lines.push(l), stderr: (l) => errs.push(l), exit: (c) => exits.push(c) },
      { spawn: (() => fake) as unknown as typeof import("node:child_process").spawn },
    );
    proc.start();
    // Process exit fires before the OS pipe buffers flush and close.
    fake.emit("exit", 1, null);
    expect(exits).toEqual([1]);
    expect(proc.running).toBe(false);
    expect(lines).toEqual([]);
    expect(errs).toEqual([]);

    fake.stdout.write('{"jsonrpc":"2.0","method":"last"}\n{"jsonrpc":"2.0","method":"eof"}');
    fake.stdout.end();
    fake.stderr.write("fatal: model gate unreachable\n");
    fake.stderr.end();
    fake.emit("close", 1, null);

    await waitFor(() => lines.length === 2 && errs.length === 1);
    expect(lines).toEqual(['{"jsonrpc":"2.0","method":"last"}', '{"jsonrpc":"2.0","method":"eof"}']);
    expect(errs).toEqual(["fatal: model gate unreachable"]);
  });

  it("ignores late stdout and stderr lines from a stopped or superseded child", async () => {
    const spawned = [fakeChild(), fakeChild(), fakeChild()];
    let index = 0;
    const lines: string[] = [];
    const errs: string[] = [];
    const proc = new ChildProcess(
      { file: "/bin/ragon", args: [] },
      { line: (l) => lines.push(l), stderr: (l) => errs.push(l), exit: () => undefined },
      { spawn: (() => spawned[index++]) as unknown as typeof import("node:child_process").spawn },
    );

    // Stopped child: late buffered lines after stop() are dropped.
    proc.start();
    proc.stop();
    spawned[0].stdout.write('{"stale":"stopped"}\n');
    spawned[0].stdout.end();
    spawned[0].stderr.write("stopped-err\n");
    spawned[0].stderr.end();
    await new Promise((r) => setTimeout(r, 30));
    expect(lines).toEqual([]);
    expect(errs).toEqual([]);

    // Superseded child: once a new spawn starts, late lines from the previous child are dropped.
    proc.start();
    spawned[1].emit("exit", 1, null);
    proc.start();
    spawned[1].stdout.write('{"stale":"superseded"}\n');
    spawned[1].stdout.end();
    spawned[1].stderr.write("superseded-err\n");
    spawned[1].stderr.end();
    spawned[2].stdout.write('{"live":true}\n');
    spawned[2].stderr.write("live-err\n");
    await waitFor(() => lines.length === 1 && errs.length === 1);
    expect(lines).toEqual(['{"live":true}']);
    expect(errs).toEqual(["live-err"]);
    proc.stop();
  });
});

describe("the ragon.executable setting (spec 3.2)", () => {
  it("is machine scoped, so a workspace cannot name the program that runs", () => {
    const pkg = JSON.parse(readFileSync(path.join(__dirname, "..", "package.json"), "utf8"));
    expect(pkg.contributes.configuration.properties["ragon.executable"].scope).toBe("machine");
  });
  it("a set setting that names no file ends the search without falling through", () => {
    const found = findRagon({ setting: "/gone/ragon", env: { PATH: "/usr/bin" }, platform: "linux", home: "/h", isFile: files("/usr/bin/ragon") });
    expect(found).toBeNull();
    expect(notInstalled("/gone/ragon", "linux").message).toBe(`${STRINGS.executableNotRunnable}: /gone/ragon`);
  });
  it("rejects relative and ~/... paths without probing cwd or falling through (I2-f2)", () => {
    for (const bad of ["ragon", "./ragon", "../bin/ragon", "bin/ragon", "~/ragon", "~/.local/bin/ragon"]) {
      const probed: string[] = [];
      const found = findRagon({
        setting: bad,
        env: { PATH: "/usr/bin" },
        platform: "linux",
        home: "/h",
        isFile: (candidate) => {
          probed.push(candidate);
          return true;
        },
      });
      expect(found, bad).toBeNull();
      expect(probed, bad).toEqual([]);
      const help = notInstalled(bad, "linux");
      expect(help.message).toBe(`${STRINGS.executableMustBeAbsolute}: ${bad}`);
    }
  });
  it("rejects relative and ~/... paths on Windows while accepting drive and UNC paths (I2-f2)", () => {
    for (const bad of ["ragon.exe", ".\\ragon.exe", "..\\ragon.exe", "bin\\ragon.exe", "C:ragon.exe", "~\\ragon.exe", "~/ragon.exe"]) {
      const probed: string[] = [];
      const found = findRagon({
        setting: bad,
        env: { Path: "C:\\tools" },
        platform: "win32",
        isFile: (candidate) => {
          probed.push(candidate);
          return true;
        },
      });
      expect(found, bad).toBeNull();
      expect(probed, bad).toEqual([]);
      expect(notInstalled(bad, "win32").message).toBe(`${STRINGS.executableMustBeAbsolute}: ${bad}`);
    }
    expect(findRagon({ setting: "C:\\Tools\\ragon.exe", platform: "win32", isFile: files("C:\\Tools\\ragon.exe") })).toEqual({
      path: "C:\\Tools\\ragon.exe",
      via: "setting",
    });
    expect(findRagon({ setting: "\\\\srv\\share\\ragon.exe", platform: "win32", isFile: files("\\\\srv\\share\\ragon.exe") })).toEqual({
      path: "\\\\srv\\share\\ragon.exe",
      via: "setting",
    });
  });
  it("never produces relative install locations when HOME or Windows install vars are empty or relative", () => {
    expect(installLocations("linux", {}, "")).toEqual([]);
    expect(installLocations("linux", {}, "rel/home")).toEqual([]);
    expect(installLocations("darwin", {}, "")).toEqual(["/Applications/Ragon.app/Contents/Resources/ragon"]);
    expect(installLocations("win32", { LOCALAPPDATA: "rel\\AppData", RAGON_INSTALL_DIR: ".\\bin" }, "")).toEqual([]);
  });
});

describe("POSIX executable check on candidate binaries (I2-f1)", () => {
  it.skipIf(process.platform === "win32")(
    "skips a directory or non-executable file early on PATH and picks a later executable binary",
    () => {
      const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-node-xok-"));
      try {
        const dirEntry = path.join(root, "dir-entry");
        const nonExecDir = path.join(root, "nonexec");
        const execDir = path.join(root, "exec");
        const home = path.join(root, "home");
        fs.mkdirSync(path.join(dirEntry, "ragon"), { recursive: true, mode: 0o755 });
        fs.mkdirSync(nonExecDir, { recursive: true });
        fs.mkdirSync(execDir, { recursive: true });
        fs.mkdirSync(path.join(home, ".local", "bin"), { recursive: true });

        const nonExecBin = path.join(nonExecDir, "ragon");
        const execBin = path.join(execDir, "ragon");
        fs.writeFileSync(nonExecBin, "#!/bin/sh\nexit 0\n", { mode: 0o644 });
        fs.chmodSync(nonExecBin, 0o644);
        fs.writeFileSync(execBin, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
        fs.chmodSync(execBin, 0o755);

        expect(findRagon({ env: { PATH: `${dirEntry}:${nonExecDir}:${execDir}` }, home })).toEqual({
          path: execBin,
          via: "path",
        });

        // Falls through a non-executable PATH entry to a symlinked install location too.
        const linkBin = path.join(home, ".local", "bin", "ragon");
        fs.symlinkSync(execBin, linkBin);
        expect(findRagon({ env: { PATH: `${dirEntry}:${nonExecDir}` }, home })).toEqual({
          path: linkBin,
          via: "install",
        });

        // An explicit ragon.executable naming a non-executable file is refused without falling through.
        expect(findRagon({ setting: nonExecBin, env: { PATH: execDir }, home })).toBeNull();
        expect(findRagon({ setting: execBin, env: { PATH: "" }, home })).toEqual({
          path: execBin,
          via: "setting",
        });

        // Even a real executable file is refused when passed as a path relative to process.cwd().
        const relExec = path.relative(process.cwd(), execBin);
        expect(path.isAbsolute(relExec)).toBe(false);
        expect(findRagon({ setting: relExec, env: { PATH: "" }, home })).toBeNull();

        // Windows checks isFile() without POSIX execute bits.
        const winFile = path.join(nonExecDir, "ragon.exe");
        fs.writeFileSync(winFile, "MZ", { mode: 0o644 });
        fs.chmodSync(winFile, 0o644);
        expect(findRagon({ setting: winFile, platform: "win32" })).toEqual({
          path: winFile,
          via: "setting",
        });
      } finally {
        fs.rmSync(root, { recursive: true, force: true });
      }
    },
  );
});

describe("AppServer (Requester + PolicyFilter)", () => {
  function fakeSpawn() {
    const written: unknown[] = [];
    let eventsRef: { line(l: string): void; stderr(l: string): void; exit(c: number | null): void } | null = null;
    let isRunning = false;
    let stoppedCount = 0;
    const spawn = (_found: { path: string; via: "setting" | "path" | "install" }, events: typeof eventsRef) => {
      eventsRef = events;
      return {
        get running() {
          return isRunning;
        },
        start() {
          isRunning = true;
        },
        write(message: unknown) {
          if (!isRunning) return false;
          written.push(message);
          return true;
        },
        stop() {
          if (!isRunning) return;
          isRunning = false;
          stoppedCount += 1;
          eventsRef?.exit(null);
        },
      };
    };
    return {
      spawn,
      written,
      stopped: () => stoppedCount,
      emitLine: (obj: unknown) => eventsRef?.line(typeof obj === "string" ? obj : JSON.stringify(obj)),
      emitExit: (code: number | null) => {
        isRunning = false;
        eventsRef?.exit(code);
      },
    };
  }

  /** A started server over the stand-in child, and what it reported. */
  function started(options: Record<string, unknown> = {}) {
    const errors: string[] = [];
    const child = fakeSpawn();
    const server = new AppServer(
      { message: () => undefined, protocolError: (l) => errors.push(l), stderr: () => undefined, exit: () => undefined },
      { spawn: child.spawn as never, env: { CODEX_HOME: "/tmp/no-home" }, ...options },
    );
    server.start({ path: "/opt/ragon/bin/ragon", via: "path" });
    return { server, child, errors };
  }

  it("ends the session when the child passes a state limit, not on another unreadable line", () => {
    const { server, child, errors } = started();
    child.emitLine(STATE_LIMIT);
    expect(errors).toEqual([STATE_LIMIT]);
    expect(server.running).toBe(true);
    for (let i = 0; i <= MAX_PENDING; i++) child.emitLine({ id: i, method: "item/tool/call", params: {} });
    expect(errors.at(-1)).toBe(STATE_LIMIT);
    expect(server.running).toBe(false);
  });

  it("refuses a host request beyond 256 unanswered ones", async () => {
    const { server, child } = started();
    const waiting = Array.from({ length: 256 }, () => server.request("account/logout", undefined).catch(() => undefined));
    await expect(server.request("account/logout", undefined)).rejects.toThrow("too many pending requests");
    expect(child.written).toHaveLength(256);
    server.stop();
    await Promise.all(waiting);
  });

  it("does not hand a message to a child that replaced the one it was checked for", async () => {
    let release: (on: boolean) => void = () => undefined;
    const { server, child } = started({ airgappedOn: () => new Promise<boolean>((resolve) => (release = resolve)) });
    const sending = server.send({ id: 1, method: "thread/start", params: {} });
    server.stop();
    server.start({ path: "/opt/ragon/bin/ragon", via: "path" });
    release(false);
    await expect(sending).rejects.toThrow("the session changed");
    expect(child.written).toEqual([]);
  });

  it("does not deliver a checked send across an automatic child restart", async () => {
    const procs = [0, 1].map(() => Object.assign(new EventEmitter(), {
      stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough(), kill: () => true,
    }));
    const replacementWrites: Buffer[] = [];
    procs[1]!.stdin.on("data", (chunk: Buffer) => replacementWrites.push(chunk));
    let spawned = 0;
    let didRestart!: () => void;
    const restarted = new Promise<void>((resolve) => { didRestart = resolve; });
    let checked!: (enabled: boolean) => void;
    const waiting = new Promise<boolean>((resolve) => { checked = resolve; });
    const server = new AppServer(
      { message: () => undefined, protocolError: () => undefined, stderr: () => undefined, exit: () => undefined },
      {
        airgappedOn: () => waiting,
        spawn: (found, events) => new ChildProcess({ file: found.path, args: [] }, events, {
          restart: { max: 1, delayMs: 1 },
          spawn: (() => {
            const proc = procs[spawned++]!;
            if (spawned === 2) didRestart();
            return proc;
          }) as unknown as typeof import("node:child_process").spawn,
        }),
      },
    );
    try {
      server.start({ path: "/opt/ragon/bin/ragon", via: "path" });
      const sending = server.send({ id: 1, method: "thread/start", params: {} });
      procs[0]!.emit("exit", 1, null);
      await restarted;
      checked(false);
      await expect(sending).rejects.toThrow("the session changed");
      expect(replacementWrites).toEqual([]);
    } finally {
      server.stop();
      for (const proc of procs) {
        proc.stdout.end();
        proc.stderr.end();
      }
    }
  });

  it.skipIf(process.platform === "win32")("counts a workspace folder that is gone as airgapped on", async () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-gone-"));
    try {
      const ragon = path.join(root, "ragon");
      fs.writeFileSync(ragon, '#!/bin/sh\necho \'{"level":"off","source":"test"}\'\n', { mode: 0o755 });
      const sent = async (cwd: string) => {
        const child = fakeSpawn();
        const server = new AppServer(
          { message: () => undefined, protocolError: () => undefined, stderr: () => undefined, exit: () => undefined },
          { spawn: child.spawn as never, env: { CODEX_HOME: root }, cwd },
        );
        server.start({ path: ragon, via: "path" });
        await server.send({ id: 1, method: "thread/start", params: {} });
        server.stop();
        return JSON.stringify(child.written[0]);
      };
      const present = await sent(root);
      expect(await sent(path.join(root, "gone"))).not.toBe(present);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  });

  it("correlates host requests without delivering their answers to the panel, and rejects when stopped", async () => {
    const delivered: unknown[] = [];
    const exits: (number | null)[] = [];
    const child = fakeSpawn();
    const server = new AppServer(
      {
        message: (m) => delivered.push(m),
        protocolError: () => undefined,
        stderr: () => undefined,
        exit: (c) => exits.push(c),
      },
      { spawn: child.spawn as never, env: { HOME: "/tmp/no-home" } },
    );

    await expect(server.request("account/logout", undefined)).rejects.toThrow("not running");

    expect(server.start({ path: "/opt/ragon/bin/ragon", via: "setting" }).started).toBe(true);
    expect(server.start({ path: "/opt/ragon/bin/ragon", via: "setting" }).started).toBe(false);

    const pending = server.request("account/ragon/signIn", { mode: "signIn", username: "ada", password: "pw" });
    expect(child.written).toHaveLength(1);
    const sent = child.written[0] as { id: string; method: string; params: unknown };
    expect(sent.id.startsWith(HOST_ID_PREFIX)).toBe(true);
    expect(sent.method).toBe("account/ragon/signIn");

    // A server notification passes to the panel; the host request's own response stays inside AppServer.
    child.emitLine({ method: "account/updated", params: {} });
    child.emitLine({ id: sent.id, result: { type: "ragon", username: "ada", role: "admin" } });
    expect(await pending).toEqual({ id: sent.id, result: { type: "ragon", username: "ada", role: "admin" } });
    expect(delivered).toEqual([{ method: "account/updated", params: {} }]);

    // Reserved host request ids cannot be forged from the panel.
    await expect(server.send({ id: `${HOST_ID_PREFIX}1`, method: "thread/list", params: {} })).rejects.toThrow(
      "reserved",
    );

    // Unexpected child exit rejects in-flight host requests immediately.
    const doomed = server.request("account/logout", undefined);
    child.emitExit(1);
    await expect(doomed).rejects.toThrow("exited");
    expect(exits).toEqual([1]);

    server.stop();
    expect(server.running).toBe(false);
  });

  it("drops late host-owned replies after request() times out without delivering them to the webview (F1a)", async () => {
    const delivered: unknown[] = [];
    const child = fakeSpawn();
    const server = new AppServer(
      {
        message: (m) => delivered.push(m),
        protocolError: () => undefined,
        stderr: () => undefined,
        exit: () => undefined,
      },
      { spawn: child.spawn as never, env: { CODEX_HOME: "/tmp/no-home" }, requestTimeoutMs: 10 },
    );

    server.start({ path: "/opt/ragon/bin/ragon", via: "setting" });

    await expect(
      server.request("account/ragon/signIn", { mode: "signIn", username: "ada", password: "pw" }),
    ).rejects.toThrow("did not answer");
    await expect(server.request("account/logout", undefined)).rejects.toThrow("did not answer");

    const signInReq = child.written[0] as { id: string };
    const logoutReq = child.written[1] as { id: string };
    expect(signInReq.id.startsWith(HOST_ID_PREFIX)).toBe(true);
    expect(logoutReq.id.startsWith(HOST_ID_PREFIX)).toBe(true);

    // Late replies (both result and error) arrive after own entries timed out: neither reaches the webview.
    child.emitLine({ id: signInReq.id, result: { type: "ragon", username: "ada", role: "admin" } });
    child.emitLine({ id: logoutReq.id, error: { code: -32003, message: "accounts unreachable" } });
    expect(delivered).toHaveLength(0);

    server.stop();
  });

  it("drops post-exit flushed host-owned replies arriving before stdio close without delivering them to the webview (F1b)", async () => {
    const emitter = new EventEmitter();
    const stdin = new PassThrough();
    const stdout = new PassThrough();
    const stderr = new PassThrough();
    const fake = Object.assign(emitter, {
      pid: 4343,
      stdin,
      stdout,
      stderr,
      kill: () => true,
    }) as unknown as ChildProcessWithoutNullStreams & {
      stdin: PassThrough;
      stdout: PassThrough;
      stderr: PassThrough;
    };

    const stdinChunks: Buffer[] = [];
    stdin.on("data", (chunk: Buffer) => stdinChunks.push(chunk));

    const delivered: unknown[] = [];
    const stderrLines: string[] = [];
    const exits: (number | null)[] = [];
    const server = new AppServer(
      {
        message: (m) => delivered.push(m),
        protocolError: () => undefined,
        stderr: (l) => stderrLines.push(l),
        exit: (c) => exits.push(c),
      },
      {
        env: { CODEX_HOME: "/tmp/no-home" },
        restart: null,
        spawn: (found, events, opts) =>
          new ChildProcess({ file: found.path, args: [], env: opts.env }, events, {
            spawn: (() => fake) as unknown as typeof import("node:child_process").spawn,
          }),
      },
    );

    server.start({ path: "/opt/ragon/bin/ragon", via: "setting" });
    const inFlight = server.request("account/ragon/signIn", { mode: "signIn", username: "ada", password: "pw" });

    const sent = JSON.parse(Buffer.concat(stdinChunks).toString("utf8").trim()) as { id: string };
    expect(sent.id.startsWith(HOST_ID_PREFIX)).toBe(true);

    // Child exit fires first, clearing AppServer.own while ChildProcess's generation guard stays open until close.
    fake.emit("exit", 1, null);
    await expect(inFlight).rejects.toThrow("exited");
    expect(exits).toEqual([1]);

    // Trailing stdout reply flushes between exit and stdio close: dropped as host-owned, never delivered.
    fake.stdout.write(encodeLine({ id: sent.id, result: { type: "ragon", username: "ada", role: "admin" } }));
    fake.stdout.end();
    fake.stderr.write("post-exit-flushed\n");
    fake.stderr.end();
    fake.emit("close", 1, null);

    for (let i = 0; i < 100 && stderrLines.length === 0; i++) {
      await new Promise((r) => setTimeout(r, 10));
    }
    expect(stderrLines).toEqual(["post-exit-flushed"]);
    expect(delivered).toHaveLength(0);
  });
});

it("the finder's refusals follow the language handed to it", () => {
  expect(notInstalled(undefined, "linux", "de").message).toBe(stringsFor("de").notInstalled);
  expect(notInstalled("rel/ragon", "linux", "de").message).toBe(`${stringsFor("de").executableMustBeAbsolute}: rel/ragon`);
  expect(notInstalled("/gone/ragon", "linux", "de").message).toBe(`${stringsFor("de").executableNotRunnable}: /gone/ragon`);
  expect(stringsFor("de").executableNotRunnable).not.toBe(STRINGS.executableNotRunnable);
});
