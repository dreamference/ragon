// The browser sign-in of `ragon web` run for real: a live `ragon web serve` in a throwaway home,
// the HTML and scripts it serves loaded into a DOM, and a stand-in for the node's accounts
// service behind it (a test machine has no node). No hand-written DOM objects or fetch
// callbacks: a changed element id, form field or route in the server breaks these.
// Needs a `ragon` binary: RAGON_BIN, else one on PATH built from this checkout (./liveRagon.ts). A release-gate run
// (RAGON_RELEASE_GATE=1) fails, not skips, when there is none.
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";

import { Window } from "happy-dom";
import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { findRagon } from "./liveRagon";

const RAGON = findRagon();
if (!RAGON && process.env.RAGON_RELEASE_GATE === "1") {
  throw new Error("RAGON_RELEASE_GATE=1 but no ragon binary (RAGON_BIN or PATH)");
}

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const probe = net.createServer();
    probe.listen(0, "127.0.0.1", () => {
      const { port } = probe.address() as net.AddressInfo;
      probe.close(() => resolve(port));
    });
    probe.on("error", reject);
  });
}

const PASSWORD = "correct horse battery";
const BROWSER_COOKIE = "b".repeat(43);
// The sign-in's number is in its access token, and in the name of its cookie.
const ACCESS = `h.${Buffer.from(JSON.stringify({ "https://ragon.dev/auth": { sid: 7 } })).toString("base64url")}.s`;
const COOKIE_NAME = "ragon_browser_device_7";
const SIGN_IN_FIRST = "Sign in first with your Ragon username and password.\n";

// The accounts service's side of a browser sign-in: the password and refresh grants, who a token
// belongs to, and the one browser session it keeps alive until the sign-out ends it.
let browserSessionAlive = false;
const accounts = http.createServer((request, response) => {
  let body = "";
  request.on("data", (chunk) => (body += chunk));
  request.on("end", () => {
    const answer = (status: number, value: unknown) => {
      const text = JSON.stringify(value);
      response.writeHead(status, { "content-type": "application/json", "content-length": Buffer.byteLength(text) });
      response.end(text);
    };
    const tokens = { access_token: ACCESS, refresh_token: "refresh-ada", token_type: "Bearer", expires_in: 900 };
    const route = `${request.method} ${request.url}`;
    const bearer = request.headers.authorization;
    if (route === "POST /oauth/token") {
      const form = new URLSearchParams(body);
      if (form.get("grant_type") === "refresh_token" && form.get("refresh_token") === tokens.refresh_token) return answer(200, tokens);
      if (form.get("username") !== "ada" || form.get("password") !== PASSWORD) return answer(400, { error: "invalid_grant" });
      if (form.get("browser_home") !== "user-ada") return answer(200, tokens);
      browserSessionAlive = true;
      return answer(200, { ...tokens, browser_cookie: BROWSER_COOKIE });
    }
    if (route === "GET /ragon/v1/users/me" && bearer === `Bearer ${tokens.access_token}`) {
      return answer(200, { user_id: "user-ada", username: "ada", role: "admin" });
    }
    if (request.url === "/oauth/browser/session") {
      if (!browserSessionAlive || bearer !== `Bearer ${BROWSER_COOKIE}`) return answer(401, { error: "invalid_token" });
      if (request.method === "DELETE") browserSessionAlive = false;
      return answer(200, { user_id: "user-ada" });
    }
    return answer(404, { error: "not_found" });
  });
});

let home = "";
let base = "";
let server: ChildProcess | null = null;

// Every ragon this test starts keeps its state (paired devices, codes) in the throwaway home.
function isolated(): NodeJS.ProcessEnv {
  return { ...process.env, HOME: home, USERPROFILE: home, CODEX_HOME: path.join(home, ".ragon") };
}

function cli(...args: string[]): string {
  return execFileSync(RAGON as string, args, { env: isolated(), encoding: "utf8", timeout: 30_000 });
}

// One browser: its cookies, and the requests its pages have had answered.
const jar = new Map<string, string>();
const answered: string[] = [];

async function browse(target: string, init: RequestInit = {}): Promise<Response> {
  const url = new URL(target, base);
  const cookie = [...jar].map(([name, value]) => `${name}=${value}`).join("; ");
  const headers = { ...(init.headers as Record<string, string>), origin: base, ...(cookie ? { cookie } : {}) };
  const response = await fetch(url, { ...init, headers, redirect: "manual" });
  for (const line of response.headers.getSetCookie()) {
    const [name, value] = line.split(";")[0].split("=");
    if (value) jar.set(name, value);
    else jar.delete(name);
  }
  answered.push(`${init.method ?? "GET"} ${url.pathname} ${response.status}`);
  return response;
}

// The page at `url` as the server sends it, with its own script run; `storage` is what the browser
// kept from an earlier page of this origin.
async function page(url: string, storage: Record<string, string> = {}) {
  const html = await (await browse(url)).text();
  const window = new Window({ url: base + url, settings: { navigation: { disableMainFrameNavigation: true } } });
  window.document.documentElement.innerHTML = html;
  const root = /<html([^>]*)>/.exec(html)?.[1] ?? "";
  for (const [, name, value] of root.matchAll(/([\w-]+)="([^"]*)"/g)) window.document.documentElement.setAttribute(name, value);
  const src = /<script src="([^"]+)"/.exec(html)?.[1];
  if (!src) throw new Error(`${url} loads no script`);
  const response = await browse(src);
  expect(response.status, src).toBe(200);
  const script = await response.text();
  for (const [name, value] of Object.entries(storage)) window.localStorage.setItem(name, value);
  // The page's own fetch goes to the live server, as a browser on that origin would.
  (window as unknown as { fetch: unknown }).fetch = (target: string, init: RequestInit = {}) => browse(target, init);
  // This DOM has no locks of its own. One tab is open: every request gets its turn at once.
  Object.defineProperty(window.navigator, "locks", { value: { request: async (_name: string, turn: () => unknown) => turn() } });
  window.eval(script);
  const element = <T = { value: string; hidden: boolean; textContent: string; click(): void; dispatchEvent(e: unknown): void }>(selector: string): T => {
    const found = window.document.querySelector(selector);
    if (!found) throw new Error(`${url} has no ${selector}`);
    return found as unknown as T;
  };
  const signIn = (username: string, password: string) => {
    element("#username").value = username;
    element("#password").value = password;
    element("#signin-form").dispatchEvent(new window.Event("submit", { cancelable: true }));
  };
  return { window, element, signIn };
}

async function until(check: () => boolean | Promise<boolean>, what: string): Promise<void> {
  for (let i = 0; i < 200; i++) {
    if (await check()) return;
    await new Promise((r) => setTimeout(r, 50));
  }
  throw new Error(`timed out waiting for ${what}`);
}

// No second try: the cases share one server, its home and the browser's cookies, so it could pass on what the first left.
describe.skipIf(!RAGON)("ragon web's browser sign-in against a live server", { retry: 0 }, () => {
  beforeAll(async () => {
    home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.homedir(), ".ragon-web-live-")));
    fs.mkdirSync(path.join(home, ".ragon"));
    await new Promise<void>((resolve) => accounts.listen(0, "127.0.0.1", () => resolve()));
    const accountsPort = (accounts.address() as net.AddressInfo).port;
    const port = await freePort();
    base = `http://127.0.0.1:${port}`;
    server = spawn(RAGON as string, ["web", "serve", "--port", String(port), "--accounts-port", String(accountsPort)], {
      env: isolated(),
      stdio: ["ignore", "pipe", "pipe"],
    });
    let exited = false;
    server.on("exit", () => {
      exited = true;
    });
    await until(() => exited || fetch(base + "/signin").then((r) => r.ok, () => false), "ragon web serve to answer");
    expect(exited, "ragon web serve exited").toBe(false);
  }, 40_000);

  afterAll(() => {
    server?.kill();
    accounts.close();
    fs.rmSync(home, { recursive: true, force: true });
  });

  it("gives no way in without the account sign-in: no pairing, no page, no link that carries one", async () => {
    for (const url of ["/pair", "/pair.js", "/devices", "/devices.js"]) {
      const response = await fetch(base + url);
      expect([response.status, await response.text()], url).toEqual([401, SIGN_IN_FIRST]);
    }
    // A home nobody has signed in on offers no form, and says how to make the account.
    const bare = await fetch(base + "/");
    expect(bare.status).toBe(401);
    const locked = await bare.text();
    expect(locked).toContain("ragon login");
    expect(locked).not.toContain("signin-form");

    const paired = cli("web", "pair");
    expect(paired).toContain("Pairing was replaced by sign-in");
    expect(paired).not.toMatch(/\d{4} \d{4}/);
    expect(cli("web", "devices")).toContain("No paired devices");
    const address = cli("web", "open", "--print-url").trim();
    expect(new URL(address).search).toBe("");
    expect((await fetch(address)).status).toBe(401);
  }, 60_000);

  it("the served sign-in page refuses a wrong password, signs the right one in, and signs out", async () => {
    // The person signed in with `ragon login` on this machine: their account is the one served.
    const claims = Buffer.from(JSON.stringify({ sub: "user-ada", "https://ragon.dev/auth": { org: "node" } })).toString("base64url");
    const tokens = { id_token: `e30.${claims}.s`, access_token: "access", refresh_token: "refresh", account_id: "user-ada" };
    const record = { primary_id: "node", primary_name: "node", authority_sha256: "ab".repeat(32), kind: "account" };
    fs.writeFileSync(path.join(home, ".ragon", "auth.json"), JSON.stringify({ tokens }));
    fs.writeFileSync(path.join(home, ".ragon", "primary.json"), JSON.stringify(record));
    const locked = await page("/");
    locked.signIn("ada", "not the password");
    const message = locked.element("#message");
    await until(() => message.textContent !== "", "the refusal message");
    expect(message.textContent).toBe("Sign in failed.");
    expect(jar.size).toBe(0);
    expect((await browse("/")).status).toBe(401);

    locked.signIn("ada", PASSWORD);
    await until(() => answered.includes("POST /api/admin/v1/access/session 200"), "the page to attach its session");
    expect(jar.get(COOKIE_NAME)).toBe(BROWSER_COOKIE);
    const open = await browse("/");
    expect(open.status).toBe(200);
    expect(await open.text()).not.toContain("signin-form");

    const kept = locked.window.localStorage.getItem("ragon.session");
    expect(kept, "the page keeps its session").not.toBeNull();
    const signedIn = await page("/signin", { "ragon.session": kept as string });
    await until(() => !signedIn.element("#done").hidden, "the signed-in section");
    signedIn.element("#do-logout").click();
    await until(() => !browserSessionAlive, "the accounts service to end the browser session");
    await until(() => !jar.has(COOKIE_NAME), "the browser to drop its cookie");
    const replayed = await fetch(base + "/", { headers: { cookie: `${COOKIE_NAME}=${BROWSER_COOKIE}` } });
    expect(replayed.status).toBe(401);
  }, 60_000);
});
