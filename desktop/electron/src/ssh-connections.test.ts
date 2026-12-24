import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, test } from "vitest";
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
