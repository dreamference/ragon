// One language in all three windows of the PACKAGED app (tracker #939), Admin included: the real
// `ragon app-server` signs an admin in against a primary of ours on loopback, Admin opens over its pinned
// HTTPS connection, and the language changes from the Ask window's Settings and from Admin's own.
// The primary is a stand-in for the accounts service and `ragon web`: `/ragon/v1/*` and `/oauth/token` on
// the gate's port, `/api/auth/login` and `/api/admin/*` on 3100, the port the app takes for a node's web server.
// Run as real-app.e2e.ts is: RAGON_REAL_E2E=1, a display and `npm run package` first.
import { expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import https from "node:https";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { closeDriven, launchOverCdp, type DrivenApp } from "./debug-port";
import { appEnv, packagedExe, welcomed } from "./real-app-session";

const NODE = "223e4567-e89b-42d3-a456-426614174111";
const USER = "fixture-admin";
const PASSWORD = "fixture-password";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

function grant(aud: string): string {
  const part = (value: unknown) => Buffer.from(JSON.stringify(value)).toString("base64url");
  return [part({ alg: "none" }), part({
    aud, sub: "fixture-user", preferred_username: USER, role: "admin", exp: Math.floor(Date.now() / 1000) + 3600,
    "https://ragon.dev/auth": { org: NODE, sid: 1 },
    "https://api.openai.com/auth": { chatgpt_plan_type: "admin", chatgpt_account_id: NODE },
  }), "fixture"].join(".");
}

interface Primary { gate: string; ca: string; programData: string; adminReads: () => number; close(): void }

async function startPrimary(): Promise<Primary> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "language-e2e-tls-"));
  const [key, cert] = [path.join(dir, "k.pem"), path.join(dir, "c.pem")];
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", key, "-out", cert, "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=IP:127.0.0.1,DNS:localhost"], { stdio: "ignore" });
  // On Windows a machine's node id is in its ProgramData, not in anybody's home.
  const programData = path.join(dir, "ProgramData");
  fs.mkdirSync(path.join(programData, "Ragon"), { recursive: true });
  fs.writeFileSync(path.join(programData, "Ragon", "node-id"), NODE);
  const web = grant("ragon-web");
  let adminReads = 0;
  const answer = (response: http.ServerResponse, status: number, body: unknown) => {
    response.writeHead(status, { "content-type": "application/json" });
    response.end(JSON.stringify(body));
  };
  const gate = http.createServer((request, response) => {
    let body = "";
    request.setEncoding("utf8").on("data", chunk => { body += chunk; }).on("end", () => {
      const route = `${request.method} ${request.url!.split("?")[0]}`;
      if (route === "GET /ragon/v1/info") return answer(response, 200, { node_id: NODE, node_name: "fixture", primary_id: NODE, primary_name: "fixture", accounts: true });
      if (route === "GET /ragon/v1/setup") return answer(response, 200, { setup: false, local: false, password_login: true });
      if (route === "GET /ragon/v1/users/me") return answer(response, 200, { username: USER, role: "admin" });
      if (route === "GET /v1/models") return answer(response, 200, { object: "list", data: [{ id: "stub-model", object: "model", owned_by: "ci", max_model_len: 32768 }] });
      if (route === "POST /oauth/token") {
        const asked = JSON.parse(body) as { username?: string; password?: string };
        if (asked.username !== USER || asked.password !== PASSWORD) return answer(response, 401, { error: "invalid_grant" });
        return answer(response, 200, { id_token: grant("ragon"), access_token: grant("ragon"), refresh_token: "fixture-refresh", expires_in: 3600, token_type: "Bearer" });
      }
      answer(response, 404, {});
    });
  });
  const admin = https.createServer({ key: fs.readFileSync(key), cert: fs.readFileSync(cert) }, (request, response) => {
    request.resume().on("end", () => {
      const route = `${request.method} ${request.url!.split("?")[0]}`;
      if (route === "POST /api/auth/login") return answer(response, 200, { access_token: web });
      if (request.headers.authorization !== `Bearer ${web}`) return answer(response, 403, {});
      if (route === "GET /api/admin/nodes") {
        adminReads += 1;
        return answer(response, 200, { primary: NODE, nodes: [{ id: NODE, name: "fixture", state: "online" }] });
      }
      if (route === "GET /api/admin/catalogue") return answer(response, 200, { actions: {}, messages: {} });
      answer(response, 404, {});
    });
  });
  const listen = (server: http.Server | https.Server, port: number) => new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(port, "127.0.0.1", resolve);
  });
  const close = () => {
    for (const server of [gate, admin]) {
      server.closeAllConnections();
      server.close();
    }
    fs.rmSync(dir, { recursive: true, force: true });
  };
  try {
    await listen(gate, 0);
    await listen(admin, 3100);
  } catch (error) {
    close();
    throw error;
  }
  return { gate: `http://127.0.0.1:${(gate.address() as AddressInfo).port}`, ca: fs.readFileSync(cert, "utf8"), programData, adminReads: () => adminReads, close };
}

let app: DrivenApp | null = null;
let primary: Primary | null = null;
test.afterEach(async () => {
  await closeDriven(app);
  primary?.close();
  app = null;
  primary = null;
});

/** Another window of the running app, as its own menu opens one. */
async function openWindow(from: Page, view: "ask" | "work"): Promise<Page> {
  const opened = app!.browser.contexts()[0].waitForEvent("page");
  await from.evaluate(async (wanted) => {
    const bridge = (window as Window & { electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> } }).electronBridge;
    await bridge.sendMessageFromView({ type: "window/new", view: wanted });
  }, view);
  return opened;
}

test("an open Admin window follows the language, and its own picker reaches Ask and Work", async () => {
  test.setTimeout(180_000);
  const node = primary = await startPrimary();
  app = await launchOverCdp(packagedExe(), { ...appEnv(node.gate), ...(process.platform === "win32" ? { ProgramData: node.programData } : {}) }, 45_000, home => {
    welcomed(home);
    // This machine is the node: its id and its own CA, as the node install leaves them.
    const files = { [path.join(".config", "dreamference", "node-id")]: NODE, [path.join(".local", "share", "dreamference", "tls", "ca.pem")]: node.ca };
    for (const [file, text] of Object.entries(files)) {
      fs.mkdirSync(path.dirname(path.join(home, file)), { recursive: true });
      fs.writeFileSync(path.join(home, file), text);
    }
    fs.writeFileSync(path.join(home, ".ragon", "config.toml"), "[features]\ndesktop_languages = true\n");
  });
  const ask = app.page;
  // The starting preference is explicit so this case also runs on non-English OS profiles.
  await ask.evaluate(() => localStorage.setItem("ragon.language", "en"));
  await ask.reload();
  await ask.locator("#account-username").fill(USER, { timeout: 60_000 });
  await ask.locator("#account-password").fill(PASSWORD);
  await ask.locator(".account-gate button[type=submit]").click();
  await expect(ask.locator(".new-question")).toHaveText("New question", { timeout: 60_000 });

  const work = await openWindow(ask, "work");
  await expect(work.locator(".new-thread-button")).toHaveText("New chat");
  const admin = await openWindow(ask, "work");
  await admin.locator(".admin-enter").click();
  await expect(admin.locator('[data-admin-control="target-node"]')).toHaveValue(NODE, { timeout: 30_000 });
  await admin.locator('[data-admin-control="area-settings"]').click({ timeout: 10_000 });
  await expect(admin.locator("#admin-language-title")).toHaveText("Language");

  // From Ask's Settings: the open Admin window loads itself again in the new language, once.
  await ask.locator(".avatar-button").click();
  await ask.getByRole("menuitem", { name: /^Settings/ }).click();
  await ask.getByRole("button", { name: "Appearance", exact: true }).click();
  const before = node.adminReads();
  await ask.locator(".settings-page select").first().selectOption("pt");
  await expect(work.locator(".new-thread-button")).toHaveText("Nova conversa");
  await expect(admin.locator("#admin-language-title")).toHaveText("Idioma", { timeout: 30_000 });
  await expect(admin.locator("html")).toHaveAttribute("lang", "pt");
  await expect(admin.locator(".admin-language select")).toHaveValue("pt");
  await admin.waitForTimeout(2_000);
  expect(node.adminReads() - before, "Admin loads again once, not in a loop").toBe(1);

  // From Admin's own picker: Ask and Work follow.
  await admin.locator(".admin-language select").selectOption("de");
  await expect(admin.locator("#admin-language-title")).toHaveText("Sprache", { timeout: 30_000 });
  await expect(work.locator(".new-thread-button")).toHaveText("Neue Unterhaltung");
  await expect(ask.getByRole("heading", { name: "Darstellung", exact: true })).toBeVisible();
  await expect(ask.locator(".work")).toHaveAttribute("lang", "de");
});
