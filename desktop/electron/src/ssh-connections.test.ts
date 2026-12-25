import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, test, vi } from "vitest";

// Passes every call through, and notes how each child was started.
const started = vi.hoisted(() => [] as { file: string; args: readonly string[]; options: { stdio?: unknown } }[]);
vi.mock("node:child_process", async (importOriginal) => {
  const real = await importOriginal<typeof import("node:child_process")>();
  return {
    ...real,
    spawn: ((file: string, args: string[], options: { stdio?: unknown }) => {
      started.push({ file, args, options });
      return real.spawn(file, args, options as never);
    }) as typeof real.spawn,
  };
});
import type { Prefs } from "./prefs";
import { SshConnections } from "./ssh-connections";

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
    expect(await new SshConnections(home, prefs).list()).toEqual([
      { alias: "Waiter", enabled: false, endpoint: { hostname: "waiter.example.invalid", user: "deploy", port: "22" } },
    ]);
  } finally {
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
