// Admin mode's desktop forwarder (ADMIN_UI row A24), the packaged main process against a stand-in primary:
// an HTTPS server on loopback with its own certificate, standing in for the primary's `/api/admin/*`.
// The page's message is checked in the main process: an unlisted type or action is refused and the primary
// sees nothing; a listed one arrives over HTTPS under the pinned CA with the token and the app origin; a wrong
// CA sends nothing. Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- admin
import { execFileSync } from "node:child_process";
import { X509Certificate } from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open } from "./backlog-session";
import { received } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterAll(closeLeftovers);

const NODE = "223e4567-e89b-42d3-a456-426614174111";
const MEMBER = "323e4567-e89b-42d3-a456-426614174222";
const NONCE = "123e4567-e89b-42d3-a456-426614174000";

const USER = "fixture-admin";
const SESSION = { type: "account/signIn", mode: "signIn", username: USER, password: "fixture-password" };

function grant(aud: string): string {
  const claims = {
    aud, sub: "fixture-user", preferred_username: USER,
    "https://ragon.dev/auth": { org: NODE, sid: 1 },
    "https://api.openai.com/auth": { chatgpt_plan_type: "admin" },
  };
  return "fixture." + Buffer.from(JSON.stringify(claims)).toString("base64url") + ".fixture";
}

const TOKEN = grant("ragon-web");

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

/** Mock the launcher account and pin. The real main process still has to obtain its own grant. */
function prepareSignIn(home: string, url: string, pem: string): void {
  const codexHome = path.join(home, ".ragon");
  pinNode(codexHome, pem);
  fs.writeFileSync(path.join(codexHome, "config.toml"), "chatgpt_base_url = " + JSON.stringify(url + "/backend-api/"));
  fs.writeFileSync(path.join(home, "account-sign-in.json"), JSON.stringify({
    issuer: url, nodeId: NODE,
    // As the launcher keeps a sign-in: the plain file, and the record of the one primary it belongs to.
    auth: { auth_mode: "chatgpt", tokens: { access_token: grant("ragon"), id_token: grant("ragon") } },
    record: { primary_id: NODE, primary_name: "primary", authority_sha256: new X509Certificate(pem).fingerprint256.replace(/:/g, "").toLowerCase(), kind: "account" },
  }));
}

async function primary(): Promise<{ url: string; cert: string; seen: Seen[]; close: () => void }> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "admin-e2e-tls-"));
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", path.join(dir, "k.pem"), "-out", path.join(dir, "c.pem"), "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost"], { stdio: "ignore" });
  const cert = fs.readFileSync(path.join(dir, "c.pem"), "utf8");
  const seen: Seen[] = [];
  const switches = new Map([[NODE, false], [MEMBER, false]]);
  const server = https.createServer({ key: fs.readFileSync(path.join(dir, "k.pem")), cert }, (request, response) => {
    seen.push({ method: request.method ?? "", url: request.url ?? "", authorization: request.headers.authorization, origin: request.headers.origin, host: request.headers.host });
    response.setHeader("content-type", "application/json");
    if (request.url === "/api/auth/login") {
      // As `ragon web` does for a non-Admin route: only the node's own origin (auth.rs origin_ok).
      if (request.headers.origin !== `https://${request.headers.host}`) {
        response.writeHead(403).end();
        return;
      }
      request.resume();
      request.on("end", () => response.end(JSON.stringify({ access_token: TOKEN })));
      return;
    }
    if (request.headers.authorization !== `Bearer ${TOKEN}` || request.headers.origin !== "app://-") {
      response.writeHead(403).end();
      return;
    }
    const route = new URL(request.url!, "https://primary.example");
    if (request.method === "GET" && route.pathname === "/api/admin/nodes") {
      response.end(JSON.stringify({ primary: NODE, nodes: [{ id: NODE, name: "primary" }, { id: MEMBER, name: "member" }] }));
    } else if (request.method === "GET" && route.pathname === `/api/admin/v1/nodes/${MEMBER}/choices/labs.list`) {
      // A pick list is read over v1 (ui/src/admin/v1Send.ts `choices`), a page of named items.
      response.end(JSON.stringify({ items: [{ id: "diffusion_sidecar" }] }));
    } else if (request.method === "POST" && route.pathname === `/api/admin/v1/nodes/${MEMBER}/experiments:set`) {
      // A change goes over v1 too (ui/src/admin/v1Send.ts `run`), and answers an Outcome.
      let body = "";
      request.setEncoding("utf8").on("data", chunk => { body += chunk; }).on("end", () => {
        const change = JSON.parse(body);
        if (change.switch !== "diffusion_sidecar" || typeof change.on !== "boolean") return response.writeHead(400).end();
        switches.set(MEMBER, change.on);
        response.end(JSON.stringify({ summary: "Changed" }));
      });
    } else if (request.method === "POST" && route.pathname === "/api/admin/run") {
      let body = "";
      request.setEncoding("utf8").on("data", chunk => { body += chunk; }).on("end", () => {
        const { action, node } = JSON.parse(body);
        if (!switches.has(node)) return response.writeHead(404).end();
        if (action === "labs.list") {
          const item = { name: "diffusion_sidecar", on: switches.get(node), effect: "Sample effect.", rollback: "Sample rollback." };
          response.end(JSON.stringify({ ok: true, risk: "read", result: { ok: true, fields: { switches: [item] } } }));
        } else response.writeHead(400).end();
      });
    } else response.writeHead(404).end();
  });
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(3100, "127.0.0.1", resolve);
  });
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

/** The sign-in goes through the app-server, which the page starts after it loads: wait until it is up. */
async function serverReady(home: string): Promise<void> {
  await expect.poll(() => received(home).some((m) => m.method === "initialized"), { timeout: 30_000 }).toBe(true);
}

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
    prepare: (home) => prepareSignIn(home, stand.url, stand.cert),
  });
  try {
    const { page } = session;
    await serverReady(session.home);
    expect(await sendFromPage(page, { type: "admin/nodes" })).toHaveProperty("error");
    const signedIn = await sendFromPage(page, SESSION);
    expect(signedIn).toEqual({ ok: { ok: true, username: USER, role: "admin", mustChangePassword: false } });
    expect(stand.seen.splice(0)).toEqual([
      { method: "POST", url: "/api/auth/login", authorization: undefined, origin: stand.url.replace(/\/$/, ""), host: new URL(stand.url).host },
    ]);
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

    expect(await sendFromPage(page, { type: "account/signOut" })).toEqual({ ok: { ok: true, message: null } });
    expect(await sendFromPage(page, { type: "admin/nodes" })).toHaveProperty("error");
    expect(stand.seen).toHaveLength(1);

    await sendFromPage(page, SESSION);
    await sendFromPage(page, { type: "account/usePrimary", choice: "spark-2", certificate: "a".repeat(64), replace: "n1" });
    expect(await sendFromPage(page, { type: "admin/nodes" })).toHaveProperty("error");
    expect(stand.seen.map((request) => request.url)).toEqual(["/api/admin/nodes", "/api/auth/login"]);
  } finally {
    await session.close();
    stand.close();
  }
});

test("the signed-in AdminSession reads and changes Labs on the selected member", async () => {
  const stand = await primary();
  const session = await open({ waitForThreads: false, prepare: home => prepareSignIn(home, stand.url, stand.cert) });
  try {
    const send = (message: unknown) => sendFromPage(session.page, message);
    await serverReady(session.home);
    expect(await send(SESSION)).toMatchObject({ ok: { ok: true } });
    expect(await send({ type: "admin/nodes" })).toMatchObject({ ok: { body: { primary: NODE, nodes: [{ id: NODE }, { id: MEMBER }] } } });
    const run = (node: string, action: string, inputs: object) =>
      send({ type: "admin/run", node, action, inputs, nonce: crypto.randomUUID() });
    const listed = (on: boolean) => ({ ok: { status: 200, body: { result: { fields: { switches: [{ name: "diffusion_sidecar", on }] } } } } });
    expect(await run(MEMBER, "labs.list", {})).toMatchObject(listed(false));
    expect(await send({ type: "admin/pick", node: MEMBER, list: "labs.list" })).toMatchObject({ ok: { status: 200, body: { items: ["diffusion_sidecar"] } } });
    expect(await run(MEMBER, "labs.set", { switch: "diffusion_sidecar", on: true })).toMatchObject({ ok: { status: 200, body: { ok: true } } });
    expect(await run(NODE, "labs.list", {})).toMatchObject(listed(false));
    expect(await run(MEMBER, "labs.list", {})).toMatchObject(listed(true));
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
    prepare: (home) => prepareSignIn(home, stand.url, OTHER_CA),
  });
  try {
    await serverReady(session.home);
    expect(await sendFromPage(session.page, SESSION)).toHaveProperty("ok.ok", true);
    expect(await sendFromPage(session.page, { type: "admin/nodes" })).toHaveProperty("error");
    expect(stand.seen).toEqual([]);
  } finally {
    await session.close();
    stand.close();
  }
});
