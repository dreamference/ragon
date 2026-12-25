import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, test, vi } from "vitest";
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
