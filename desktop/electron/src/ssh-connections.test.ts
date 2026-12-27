import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, test, vi } from "vitest";

// Passes every call through, and notes how each child was started.
const started = vi.hoisted(() => [] as { file: string; args: readonly string[]; options: { stdio?: unknown }; child: import("node:child_process").ChildProcess }[]);
vi.mock("../../shared/leader", async (importOriginal) => {
  const real = await importOriginal<typeof import("../../shared/leader")>();
  return {
    ...real,
    startProgram: ((file, args, options = {}) => {
      const child = real.startProgram(file, args, options);
      started.push({ file, args, options, child });
      return child;
    }) as typeof real.startProgram,
  };
});
// Passes through too, unless a test has the removal of a folder refused.
const removal = vi.hoisted(() => ({ refusal: null as Error | null }));
vi.mock("node:fs/promises", async (importOriginal) => {
  const real = await importOriginal<typeof import("node:fs/promises")>();
  const rm: typeof real.rm = async (...args) => {
    if (removal.refusal) throw removal.refusal;
    return real.rm(...args);
  };
  return { ...real, rm, default: { ...real, rm } };
});
import type { Prefs } from "./prefs";
import { SshConnections, sshConfigDump } from "./ssh-connections";

const folders: string[] = [];
afterEach(() => folders.splice(0).forEach((folder) => fs.rmSync(folder, { recursive: true, force: true })));

test("a mixed-case Host alias keeps its case for OpenSSH and for the saved choice", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ssh-alias-"));
  folders.push(home);
  fs.mkdirSync(path.join(home, ".ssh"));
  fs.writeFileSync(
    path.join(home, ".ssh", "config"),
    "Host MyBox\n    HostName mybox.example.invalid\n    User deploy\n    Port 2222\n",
  );
  let saved: Record<string, unknown> = {};
  const prefs = {
    read: () => ({ sshConnections: saved }),
    write: (patch: { sshConnections: Record<string, unknown> }) => { saved = patch.sshConnections; },
  } as unknown as Prefs;
  const connections = new SshConnections(home, prefs);
  const endpoint = { hostname: "mybox.example.invalid", user: "deploy", port: "2222" };

  expect(await connections.list()).toEqual([{ alias: "MyBox", enabled: false, endpoint }]);
  connections.update("MyBox", "enabled");
  expect(saved).toEqual({ MyBox: "enabled" });
  expect(await connections.list()).toEqual([{ alias: "MyBox", enabled: true, endpoint }]);
  connections.update("MyBox", "removed");
  // Removed, it is named and nothing more, and comes back as a host nobody enabled.
  expect(saved).toEqual({ MyBox: "removed" });
  expect(await connections.list()).toEqual([{ alias: "MyBox", enabled: false, removed: true, endpoint: null }]);
  connections.update("MyBox", "listed");
  expect(saved).toEqual({});
  expect(await connections.list()).toEqual([{ alias: "MyBox", enabled: false, endpoint }]);
});

test("ssh -G is given a closed stdin, so a client that reads stdin to its end still answers", async () => {
  if (process.platform === "win32") return; // the fake client is a shell script; the Windows slot runs the test above
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ssh-stdin-"));
  folders.push(home);
  fs.mkdirSync(path.join(home, ".ssh"));
  fs.writeFileSync(path.join(home, ".ssh", "config"), "Host Waiter\n    HostName waiter.example.invalid\n");
  const bin = path.join(home, "bin");
  fs.mkdirSync(bin);
  // Stand-in for OpenSSH for Windows: it reads stdin to its end before it prints anything.
  fs.writeFileSync(path.join(bin, "ssh"), "#!/bin/sh\ncat >/dev/null\nprintf 'hostname waiter.example.invalid\\nuser deploy\\nport 22\\n'\n", { mode: 0o755 });
  vi.stubEnv("PATH", `${bin}${path.delimiter}${process.env.PATH}`);
  try {
    const prefs = { read: () => ({ sshConnections: {} }), write: () => undefined } as unknown as Prefs;
    // Not a test of the time limit, and `list()` takes none to pass on: the product's timer is never fired,
    // so the stand-in answers however slowly a loaded machine starts it.
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    expect(await new SshConnections(home, prefs).list()).toEqual([
      { alias: "Waiter", enabled: false, endpoint: { hostname: "waiter.example.invalid", user: "deploy", port: "22" } },
    ]);
  } finally {
    vi.useRealTimers();
    vi.unstubAllEnvs();
  }
});

test("ssh -G starts with stdin ignored, never with a pipe that the child may wait on", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ssh-stdio-"));
  folders.push(home);
  fs.mkdirSync(path.join(home, ".ssh"));
  fs.writeFileSync(path.join(home, ".ssh", "config"), "Host Quiet\n    HostName quiet.example.invalid\n");
  started.length = 0;
  const prefs = { read: () => ({ sshConnections: {} }), write: () => undefined } as unknown as Prefs;
  await new SshConnections(home, prefs).list();
  const calls = started.filter((call) => call.args.includes("-G"));
  expect(calls).toHaveLength(1);
  expect(calls[0].options.stdio).toEqual(["ignore", "pipe", "pipe"]);
});

// A stand-in `ssh` with the given shell body, first on PATH.
function fakeSsh(body: string): string {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ssh-dump-"));
  folders.push(home);
  const bin = path.join(home, "bin");
  fs.mkdirSync(bin);
  fs.writeFileSync(path.join(bin, "ssh"), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  vi.stubEnv("PATH", `${bin}${path.delimiter}${process.env.PATH}`);
  return home;
}

const hasShell = process.platform !== "win32";
const stopped = (child: { exitCode: number | null; signalCode: unknown }) => child.exitCode !== null || child.signalCode !== null;

// For the two runs below that are not tests of the time limit: a limit far above the runner's, so the product's
// timer cannot end the run first, however slowly a loaded machine starts the stand-in.
const NO_TIME_LIMIT_MS = 60_000;

describe("sshConfigDump", () => {
  afterEach(() => vi.unstubAllEnvs());

  test.skipIf(!hasShell)("a run over the time limit is rejected only after the child has closed", async () => {
    const home = fakeSsh("exec sleep 30");
    started.length = 0;
    await expect(sshConfigDump(["-G"], home, { timeoutMs: 100 })).rejects.toThrow(/timed out/);
    expect(stopped(started[0].child), "the child is gone when the promise settles").toBe(true);
    expect(started[0].child.stdout?.destroyed).toBe(true);
  });

  test.skipIf(!hasShell)("a run over the output limit is rejected only after the child has closed", async () => {
    const home = fakeSsh("yes hostname | head -c 100000; exec sleep 30");
    started.length = 0;
    await expect(sshConfigDump(["-G"], home, { maxBytes: 1000, timeoutMs: NO_TIME_LIMIT_MS })).rejects.toThrow(/too large/);
    expect(stopped(started[0].child), "the child is gone when the promise settles").toBe(true);
    expect(started[0].child.stdout?.destroyed).toBe(true);
  });

  test.skipIf(!hasShell)("a child that cannot be stopped does not hang the caller beyond the settle bound", async () => {
    const home = fakeSsh("exec sleep 30");
    const began = Date.now();
    // The bound is tested alone: a zero settle time returns even before the child's close.
    await expect(sshConfigDump(["-G"], home, { timeoutMs: 50, settleMs: 0 })).rejects.toThrow(/timed out/);
    expect(Date.now() - began).toBeLessThan(5_000);
  });

  test.skipIf(!hasShell)("a non-zero exit rejects with the exit code", async () => {
    const home = fakeSsh("echo hostname x; exit 3");
    await expect(sshConfigDump(["-G"], home, { timeoutMs: NO_TIME_LIMIT_MS })).rejects.toThrow(/exited with 3/);
  });

  test.skipIf(!hasShell)("ssh is started by its full place on PATH, never a relative one", async () => {
    const home = fakeSsh("echo hostname x");
    const place = path.join(process.env.PATH!.split(path.delimiter)[0], "ssh");
    vi.stubEnv("PATH", ["", ".", process.env.PATH].join(path.delimiter));
    started.length = 0;
    await sshConfigDump(["-G"], home, { timeoutMs: NO_TIME_LIMIT_MS });
    expect(started[0].file).toBe(place);
  });

  test("a missing ssh rejects with ENOENT", async () => {
    const empty = fs.mkdtempSync(path.join(os.tmpdir(), "ssh-none-"));
    folders.push(empty);
    vi.stubEnv("PATH", empty);
    vi.stubEnv("Path", empty);
    await expect(sshConfigDump(["-G"], empty)).rejects.toMatchObject({ code: "ENOENT" });
  });

  test.skipIf(!hasShell)("list() returns a null endpoint, and still removes its folder, when ssh is too slow", async () => {
    const home = fakeSsh("exec sleep 30");
    fs.mkdirSync(path.join(home, ".ssh"));
    fs.writeFileSync(path.join(home, ".ssh", "config"), "Host Slow\n    HostName slow.example.invalid\n");
    const prefs = { read: () => ({ sshConnections: {} }), write: () => undefined } as unknown as Prefs;
    // A temporary folder of this run's own: another run on the machine makes and removes
    // ragon-ssh- folders in the shared one at any time (#4275).
    const shared = os.tmpdir();
    const own = fs.mkdtempSync(path.join(shared, "ssh-own-tmp-"));
    folders.push(own);
    for (const name of ["TMPDIR", "TEMP", "TMP"]) vi.stubEnv(name, own);
    const made = () => fs.readdirSync(os.tmpdir()).filter((name) => name.startsWith("ragon-ssh-"));
    const listing = new SshConnections(home, prefs).list();
    await vi.waitFor(() => expect(made()).toHaveLength(1));
    // Such a run's folder, appearing while this one lists.
    folders.push(fs.mkdtempSync(path.join(shared, "ragon-ssh-")));
    expect(await listing).toEqual([{ alias: "Slow", enabled: false, endpoint: null }]);
    expect(made()).toEqual([]);
  }, 15_000);

  test.skipIf(!hasShell)("list() still names the hosts when its folder cannot be removed (#2778)", async () => {
    const home = fakeSsh("printf 'hostname busy.example.invalid\\nuser deploy\\nport 22\\n'");
    fs.mkdirSync(path.join(home, ".ssh"));
    fs.writeFileSync(path.join(home, ".ssh", "config"), "Host Busy\n    HostName busy.example.invalid\n");
    const own = fs.mkdtempSync(path.join(os.tmpdir(), "ssh-own-tmp-"));
    folders.push(own);
    for (const name of ["TMPDIR", "TEMP", "TMP"]) vi.stubEnv(name, own);
    const prefs = { read: () => ({ sshConnections: {} }), write: () => undefined } as unknown as Prefs;
    removal.refusal = Object.assign(new Error("EBUSY: resource busy or locked, rmdir"), { code: "EBUSY" });
    try {
      const said = await new SshConnections(home, prefs).list().catch((error: Error) => error.message);
      expect(said).toEqual([{ alias: "Busy", enabled: false, endpoint: { hostname: "busy.example.invalid", user: "deploy", port: "22" } }]);
    } finally {
      removal.refusal = null;
    }
  });

  test.skipIf(!hasShell)("an error that comes after the answer stops nothing and starts no timer (#2779)", async () => {
    const home = fakeSsh("echo hostname x");
    started.length = 0;
    await sshConfigDump(["-G"], home, { timeoutMs: NO_TIME_LIMIT_MS });
    const child = started[0].child;
    const kill = vi.spyOn(child, "kill");
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      child.emit("error", new Error("late"));
      expect(kill).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});
