// Tracker #2522: a former primary of the cluster keeps a certificate that the cluster's authority
// signed, with the role and with the cluster's own name. No client of the app sends it anything.

import { execFileSync, spawnSync } from "node:child_process";
import dns from "node:dns";
import fs from "node:fs";
import https from "node:https";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import tls from "node:tls";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { AdminForwarder } from "./admin-forward";
import { createCloudTask } from "./cloud-tasks";
import { isThatPrimary } from "./primary-trust";
import { RemoteSessions } from "./remote-sessions";

const NAME = "ragon.local";
const PINNED = "node-pinned";
const hasOpenssl = spawnSync("openssl", ["version"], { stdio: "ignore" }).status === 0;
const itWithOpenssl = hasOpenssl ? it : it.skip;
const describeWithOpenssl = hasOpenssl ? describe : describe.skip;

const host = "srv_0123456789abcdef01234567";

let dir = "";
let authority = "";
type Shown = { key: string; cert: string };
let pinned: Shown;
let former: Shown;

const read = (name: string) => fs.readFileSync(path.join(dir, name), "utf8");
const openssl = (...args: string[]) => execFileSync("openssl", args, { cwd: dir, stdio: "ignore" });

/** A primary's certificate of the cluster's authority: the role, the cluster's name and its own node name. */
function certificate(node: string, role: string | null): Shown {
  fs.writeFileSync(path.join(dir, "ext"), `subjectAltName=DNS:${NAME},DNS:${node}.node.ragon.internal\n`);
  openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", `${role ? `/O=${role}` : ""}/CN=${node}`, "-keyout", `${node}.key`, "-out", `${node}.csr`);
  openssl("x509", "-req", "-in", `${node}.csr`, "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "1", "-extfile", "ext", "-out", `${node}.pem`);
  return { key: read(`${node}.key`), cert: read(`${node}.pem`) };
}

beforeAll(() => {
  if (!hasOpenssl) return;
  dir = fs.mkdtempSync(path.join(os.tmpdir(), "primary-trust-"));
  openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=cluster", "-keyout", "ca.key", "-out", "ca.pem");
  authority = read("ca.pem");
  pinned = certificate(PINNED, "ragon-primary");
  former = certificate("node-former", "ragon-primary");
});

afterAll(() => { if (dir) fs.rmSync(dir, { recursive: true, force: true }); });

beforeEach(() => {
  const lookup = dns.lookup;
  vi.spyOn(dns, "lookup").mockImplementation(((name: string, ...rest: unknown[]) =>
    (lookup as (...args: unknown[]) => void)(name === NAME ? "127.0.0.1" : name, ...rest)) as typeof dns.lookup);
});

const servers: https.Server[] = [];
afterEach(() => {
  vi.restoreAllMocks();
  for (const server of servers.splice(0)) {
    server.closeAllConnections();
    server.close();
  }
});

/** A server at the cluster's name, and every request and upgrade that reached it. */
async function serve(shown: Shown, answer: (url: string) => unknown) {
  const seen: string[] = [];
  const server = https.createServer(shown, (req, res) => {
    seen.push(`${req.method} ${req.url}`);
    res.end(JSON.stringify(answer(req.url ?? "")));
  });
  server.on("upgrade", (req, socket) => {
    seen.push(`UPGRADE ${req.url}`);
    socket.destroy();
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { server, seen, origin: `https://${NAME}:${(server.address() as AddressInfo).port}` };
}

/** The launcher's files of a person signed in to the pinned primary at `origin`. */
function home(origin: string): string {
  const folder = fs.mkdtempSync(path.join(dir, "home-"));
  fs.mkdirSync(path.join(folder, "nodes", PINNED), { recursive: true });
  fs.writeFileSync(path.join(folder, "nodes", PINNED, "ca.pem"), authority);
  fs.writeFileSync(path.join(folder, "config.toml"), `chatgpt_base_url = "${origin}/backend-api/"\n[features]\nremote_sessions = true\n`);
  const claims = Buffer.from(JSON.stringify({ iss: origin, sub: "account", "https://ragon.dev/auth": { org: PINNED } })).toString("base64url");
  fs.writeFileSync(path.join(folder, "auth.json"), JSON.stringify({
    version: 2, active: PINNED, entries: { [PINNED]: { tokens: { access_token: `fixture.${claims}.fixture` } } },
  }));
  return folder;
}

const admin = (origin: string) => new AdminForwarder(
  async () => ({ url: origin, nodeId: PINNED, token: "token" }), undefined, async () => authority,
).forward({ type: "admin/nodes" });

const cloudTask = (origin: string) => {
  const folder = home(origin);
  return createCloudTask(folder, folder, { environmentId: "env_1", environmentLabel: "Alpha", branch: "main", prompt: "run" }, { env: {} });
};

const remote = (origin: string) => {
  const folder = home(origin);
  return new RemoteSessions(() => folder, async () => {}, vi.fn(), true);
};

describeWithOpenssl.each([
  ["Admin", admin, "GET /api/admin/nodes"],
  ["a cloud task", cloudTask, "POST /backend-api/wham/tasks"],
  ["a remote session's request", (origin: string) => remote(origin).handle(1, { action: "claim", code: "WLRE93HS" }), "POST /ragon/v1/control/pair/claim"],
])("%s", (_client, send, request) => {
  it("reaches the pinned primary", async () => {
    const primary = await serve(pinned, () => ({ id: "task_abc123" }));
    await send(primary.origin).catch(() => {}); // What it makes of this answer is not this test's subject.
    expect(primary.seen).toEqual([request]);
  });

  it("sends a former primary nothing", async () => {
    const primary = await serve(former, () => ({ id: "task_abc123" }));
    await expect(send(primary.origin)).rejects.toThrow();
    expect(primary.seen).toEqual([]);
  });
});

/** The sessions of a person who has paired the device `host`. */
function paired(origin: string): RemoteSessions {
  const folder = home(origin);
  const scope = JSON.stringify([origin, PINNED, "account"]);
  fs.writeFileSync(path.join(folder, "desktop-paired-devices.json"), JSON.stringify({ [scope]: { [host]: `cli_0123456789abcdef01234567.${"s3cr-t_Z".repeat(5)}` } }));
  return new RemoteSessions(() => folder, async () => {}, vi.fn(), true);
}

itWithOpenssl.each([["the pinned primary", true], ["a former primary", false]])("opens a remote session's socket to %s only when it is the pinned one", async (_who, isPinned) => {
  // The name answers the question for the hosts as the pinned primary, then shows another certificate.
  const primary = await serve(pinned, () => {
    if (!isPinned) primary.server.setSecureContext(former);
    return { hosts: [{ server_id: host, connected: true, name: "other" }] };
  });
  await expect(paired(primary.origin).handle(1, { action: "open", device: host })).rejects.toThrow();
  expect(primary.seen).toEqual(["GET /ragon/v1/control/hosts", ...(isPinned ? ["UPGRADE /"] : [])]);
});

itWithOpenssl("gives up a remote session whose primary never answers the upgrade", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  try {
    const primary = await serve(pinned, () => ({ hosts: [{ server_id: host, connected: true, name: "other" }] }));
    let left = false;
    primary.server.removeAllListeners("upgrade").on("upgrade", (_req, socket) => {
      primary.seen.push("UPGRADE");
      socket.on("error", () => {}).on("close", () => { left = true; }).resume();
    });
    const opened = paired(primary.origin).handle(1, { action: "open", device: host }).then(() => "open", (error: Error) => error.message);
    await vi.waitFor(() => expect(primary.seen).toContain("UPGRADE"));
    await vi.advanceTimersByTimeAsync(15_000);
    await vi.waitFor(() => expect(left).toBe(true));
    expect(await opened).toBe("The paired device could not be reached");
  } finally {
    vi.useRealTimers();
  }
});

// The table of the launcher's own test (`only_the_primary_of_that_id_passes_with_a_role_or_at_the_door`).
itWithOpenssl.each([false, true])("passes only the pinned primary's certificate, at a door: %s", async (atDoor) => {
  const passes = async (shown: Shown, node: string | null) => {
    const server = tls.createServer(shown, (link) => link.on("error", () => {}));
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const link = tls.connect({ host: "127.0.0.1", port: (server.address() as AddressInfo).port, ca: [authority], checkServerIdentity: () => undefined });
    try {
      await new Promise<void>((resolve, reject) => link.once("secureConnect", resolve).once("error", reject));
      return isThatPrimary(link, node, atDoor);
    } finally {
      link.destroy();
      server.close();
    }
  };
  expect(await passes(pinned, PINNED)).toBe(true);
  expect(await passes(former, PINNED)).toBe(false);
  expect(await passes(certificate(PINNED, "ragon-node"), PINNED)).toBe(false);
  expect(await passes(certificate(PINNED, null), PINNED)).toBe(true);
  expect(await passes(certificate("node-former", null), PINNED)).toBe(!atDoor);
  expect(await passes(former, null)).toBe(true);
});
