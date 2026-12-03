// Admin mode's desktop forwarder (ADMIN_UI row A24), the packaged main process against a stand-in primary:
// an HTTPS server on loopback with its own certificate, standing in for the primary's `/api/admin/*`.
// The page's message is checked in the main process: an unlisted type or action is refused and the primary
// sees nothing; a listed one arrives over HTTPS under the pinned CA with the token and the app origin; a wrong
// CA sends nothing. Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- admin
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import https from "node:https";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterAll(closeLeftovers);

const TOKEN = "e2e.token.value";
const NODE = "223e4567-e89b-42d3-a456-426614174111";
const NONCE = "123e4567-e89b-42d3-a456-426614174000";

interface Seen {
  method: string;
  url: string;
  authorization: string | undefined;
  origin: string | undefined;
  host: string | undefined;
}

/** The stand-in primary: answers `/api/admin/nodes` and records every request. */
/** A certificate that is not the stand-in's: the pin store holds another CA for the node. */
const OTHER_CA = (() => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "admin-e2e-ca-"));
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", path.join(dir, "k.pem"), "-out", path.join(dir, "c.pem"), "-days", "1", "-subj", "/CN=other"], { stdio: "ignore" });
  const pem = fs.readFileSync(path.join(dir, "c.pem"), "utf8");
  fs.rmSync(dir, { recursive: true, force: true });
  return pem;
})();

/** The launcher's pin store: `<CODEX_HOME>/nodes/<node id>/ca.pem`. */
function pinNode(codexHome: string, pem: string): void {
  fs.mkdirSync(path.join(codexHome, "nodes", NODE), { recursive: true });
  fs.writeFileSync(path.join(codexHome, "nodes", NODE, "ca.pem"), pem);
}

/** The sign-in's stand-in: the session goes in through the app's environment, never through a file in CODEX_HOME. */
function sessionEnv(url: string): Record<string, string> {
  return { RAGON_ADMIN_E2E_SESSION: JSON.stringify({ url, nodeId: NODE, token: TOKEN }) };
}

async function primary(): Promise<{ url: string; cert: string; seen: Seen[]; close: () => void }> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "admin-e2e-tls-"));
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", path.join(dir, "k.pem"), "-out", path.join(dir, "c.pem"), "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost"], { stdio: "ignore" });
  const cert = fs.readFileSync(path.join(dir, "c.pem"), "utf8");
  const seen: Seen[] = [];
  const server = https.createServer({ key: fs.readFileSync(path.join(dir, "k.pem")), cert }, (request, response) => {
    seen.push({ method: request.method ?? "", url: request.url ?? "", authorization: request.headers.authorization, origin: request.headers.origin, host: request.headers.host });
    response.setHeader("content-type", "application/json");
    response.end(JSON.stringify({ nodes: [{ id: NODE, name: "primary", lock: null }] }));
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return {
    url: `https://127.0.0.1:${(server.address() as AddressInfo).port}`,
    cert,
    seen,
    close: () => {
      server.close();
      fs.rmSync(dir, { recursive: true, force: true });
    },
  };
}

type Send = (message: unknown) => Promise<unknown>;

async function sendFromPage(page: import("@playwright/test").Page, message: unknown): Promise<{ ok: unknown } | { error: string }> {
  return page.evaluate(async (what) => {
    try {
      return { ok: await (window as unknown as { electronBridge: { sendMessageFromView: Send } }).electronBridge.sendMessageFromView(what) };
    } catch (error) {
      return { error: error instanceof Error ? error.message : String(error) };
    }
  }, message);
}

test("Admin messages are checked in the main process and forwarded over HTTPS under the pinned CA", async () => {
  test.setTimeout(120_000);
  const stand = await primary();
  const session = await open({
    waitForThreads: false,
    env: sessionEnv(stand.url),
    prepare: (home) => {
      const codexHome = path.join(home, ".ragon");
      fs.mkdirSync(codexHome, { recursive: true });
      pinNode(codexHome, stand.cert);
    },
  });
  try {
    const { page } = session;
    // Refused in the main process, whatever the page says: the primary sees nothing.
    for (const message of [{ type: "admin/shell", cmd: "id" }, { type: "admin/run", node: NODE, action: "root.shell", inputs: {}, nonce: NONCE }, { type: "admin/nodes", extra: 1 }]) {
      const answer = await sendFromPage(page, message);
      expect("error" in answer && answer.error, JSON.stringify(message)).toMatch(/not one Admin mode may send/);
    }
    expect(stand.seen).toEqual([]);

    // A listed message goes over HTTPS with the token, the app origin and no cookie.
    const listed = (await sendFromPage(page, { type: "admin/nodes" })) as { ok: { status: number; body: { nodes: { id: string }[] } } };
    expect(listed.ok.status).toBe(200);
    expect(listed.ok.body.nodes[0].id).toBe(NODE);
    expect(stand.seen).toEqual([{ method: "GET", url: "/api/admin/nodes", authorization: `Bearer ${TOKEN}`, origin: "app://-", host: new URL(stand.url).host }]);

    // The page never gets the token back.
    expect(JSON.stringify(listed)).not.toContain(TOKEN);
  } finally {
    await session.close();
    stand.close();
  }
});

test("a certificate that is not the pinned one gets no request", async () => {
  test.setTimeout(120_000);
  const stand = await primary();
  const session = await open({
    waitForThreads: false,
    env: sessionEnv(stand.url),
    prepare: (home) => {
      const codexHome = path.join(home, ".ragon");
      fs.mkdirSync(codexHome, { recursive: true });
      pinNode(codexHome, OTHER_CA);
    },
  });
  try {
    const answer = await sendFromPage(session.page, { type: "admin/nodes" });
    expect("error" in answer && answer.error).toMatch(/pin/);
    expect(stand.seen).toEqual([]);
  } finally {
    await session.close();
    stand.close();
  }
});
