#!/usr/bin/env node
// Drives the shipped web pages in a real Chromium for tests/browser_real.rs.
//   node drive.mjs SCENARIO BASE_URL [ARG ...]
// Prints one JSON object on stdout; exits non-zero (and prints the page's console) on failure.
// Playwright comes from RAGON_PLAYWRIGHT_DIR (a directory holding node_modules/playwright),
// default desktop/electron of this checkout.
import { createRequire } from "node:module";
import path from "node:path";
import { createHmac } from "node:crypto";
import { execFileSync } from "node:child_process";
import http from "node:http";
import https from "node:https";
import os from "node:os";
import fs from "node:fs";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = process.env.RAGON_PLAYWRIGHT_DIR || path.join(here, "..", "..", "..", "..", "desktop", "electron");
const { chromium } = createRequire(path.join(root, "package.json"))("playwright");

const [scenario, base, ...args] = process.argv.slice(2);
const log = [];

// The browser's only way in: the username and password form on "/" (no pairing, no link from the
// terminal). The page stores its device session, then replaces itself with "/".
async function signIn(page, user, password, at = `${base}/`) {
  const front = await page.goto(at);
  if (front.status() !== 401) throw new Error(`the signed-out front page answers ${front.status()}`);
  await submitSignIn(page, user, password);
}

async function submitSignIn(page, user, password) {
  await page.fill("#username", user);
  await page.fill("#password", password);
  // Wait for that navigation to finish: another one started before it ends would be cut off by it.
  const landed = page.waitForNavigation({ waitUntil: "load", timeout: 15000 });
  await page.press("#password", "Enter");
  const answer = await landed;
  if (!answer || answer.status() !== 200) throw new Error(`signed in, the app answers ${answer && answer.status()}`);
}

async function signedInAccount(page, user, password) {
  await signIn(page, user, password);
  await page.goto(`${base}/account`);
  await page.waitForSelector("#signed-in:not([hidden])", { timeout: 15000 });
}

const rows = (page, id) => page.locator(`#${id} tr`);

// The overlay's HTTPS front is external to ragon: it terminates TLS and forwards Host and Origin as the
// browser sent them. A throw-away certificate stands in for the overlay's; returns its port.
async function startFront(front) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "rg-front-"));
  process.on("exit", () => fs.rmSync(dir, { recursive: true, force: true }));
  execFileSync("openssl", ["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:prime256v1", "-pkeyopt", "ec_param_enc:named_curve", "-nodes", "-days", "1", "-subj", `/CN=${front}`, "-addext", `subjectAltName=DNS:${front}`, "-keyout", path.join(dir, "k.pem"), "-out", path.join(dir, "c.pem")], { stdio: "ignore" });
  const server = https.createServer({ key: fs.readFileSync(path.join(dir, "k.pem")), cert: fs.readFileSync(path.join(dir, "c.pem")) }, (req, res) => {
    const upstream = http.request({ host: "127.0.0.1", port: new URL(base).port, path: req.url, method: req.method, headers: req.headers }, (answer) => {
      res.writeHead(answer.statusCode, answer.headers);
      answer.pipe(res);
    });
    req.pipe(upstream);
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  return server.address().port;
}

const scenarios = {
  async safariMermaid(page) {
    await signIn(page, "reader", "reader-pw-1");
    return page.evaluate(async (chunk) => {
      window.CSSStyleSheet = new Proxy(CSSStyleSheet, {
        construct() { throw new TypeError("Illegal constructor"); },
      });
      const { default: mermaid } = await import(chunk);
      mermaid.initialize({ startOnLoad: false, securityLevel: "strict", htmlLabels: false });
      const { svg } = await mermaid.render("safari-diagram", "sequenceDiagram\nReader->>Node: Preview");
      const picture = document.createElement("div");
      document.body.append(picture);
      picture.innerHTML = svg;
      return { drawn: picture.querySelector("svg")?.getBoundingClientRect().width > 0 && picture.textContent.includes("Preview") };
    }, args[0]);
  },
  async safariPdfWorker(page) {
    // Chromium also consults script-src when child-src is absent. Have it enforce
    // the worker sources selected by WebKit (child-src, falling back to default-src).
    const legacy = (policy) => {
      const directives = new Map(policy.split(";").map((part) => {
        const [name, ...sources] = part.trim().split(/\s+/);
        return [name, sources.join(" ")];
      }));
      const sources = directives.get("child-src") ?? directives.get("default-src");
      return policy.replace(/\bworker-src\s+[^;]+/, `worker-src ${sources}`);
    };
    await page.route(base + "/", async (route) => {
      const response = await route.fetch();
      const headers = response.headers();
      headers["content-security-policy"] = legacy(headers["content-security-policy"]);
      const body = (await response.text()).replace(/(<meta\b[^>]*http-equiv="Content-Security-Policy"[^>]*content=")([^"]+)(")/gi,
        (_, start, policy, end) => start + legacy(policy) + end);
      await route.fulfill({ response, headers, body });
    });
    await signIn(page, "reader", "reader-pw-1");
    return page.evaluate((url) => new Promise((resolve, reject) => {
      const worker = new Worker(url, { type: "module" });
      const timeout = setTimeout(() => { worker.terminate(); reject(new Error("PDF worker did not report ready")); }, 10000);
      worker.onmessage = ({ data }) => { clearTimeout(timeout); worker.terminate(); resolve(data); };
      worker.onerror = () => { clearTimeout(timeout); worker.terminate(); reject(new Error("PDF worker failed to start")); };
    }), args[0]);
  },
  // Row 65: revoke one session from the page, then all of them.
  async sessions(page) {
    const [user, password, seeded, mode, label] = args;
    await signedInAccount(page, user, password);
    const total = Number(seeded) + 1;
    await page.waitForFunction((n) => document.querySelectorAll("#sessions tr").length === n, total);
    // The row is chosen by the label the seeded session carries (its machine), not by position.
    const other = label ? rows(page, "sessions").filter({ has: page.getByRole("cell", { name: label, exact: true }) }) : rows(page, "sessions").filter({ hasNotText: "this browser" }).first();
    if (label && (await other.count()) !== 1) throw new Error(`expected one session row labelled ${label}, found ${await other.count()}`);
    // The id of the session the clicked row stands for is what the page sends in the DELETE.
    const sent = page.waitForRequest((r) => r.method() === "DELETE" && /\/account\/sessions\/[^/]+$/.test(new URL(r.url()).pathname));
    await other.locator("button").click();
    const revokedId = decodeURIComponent(new URL((await sent).url()).pathname.split("/").pop());
    await page.waitForFunction((n) => document.querySelectorAll("#sessions tr").length === n, total - 1);
    if (mode === "one") return { before: total, afterOne: total - 1, revokedId };
    await page.click("#revoke-all");
    await page.click("#revoke-all-confirm");
    // Every session ends, this browser's too: the page falls back to the sign-in form.
    await page.waitForSelector("#signin:not([hidden])", { timeout: 15000 });
    return { before: total, afterOne: total - 1 };
  },
  // Row 71: a clean browser asks the locked front page, gets the sign-in form and no pairing link, is
  // refused with a wrong password, and opens the app with the right one.
  async front(page) {
    const [user, password] = args;
    const response = await page.goto(`${base}/`);
    if (response.status() !== 401) throw new Error(`front page status ${response.status()}`);
    const heading = (await page.textContent("h1")).trim();
    if (heading !== "Sign in") throw new Error(`front page heading ${heading}`);
    if ((await page.getAttribute("html", "data-unpaired")) !== "1") throw new Error("front page is not the locked page");
    if (await page.locator('a[href="/pair"], #code').count()) throw new Error("the front page still offers pairing");
    await page.fill("#username", user);
    await page.fill("#password", `${password}-wrong`);
    const refused = page.waitForResponse((r) => r.request().method() === "POST" && /\/access\/logins$/.test(new URL(r.url()).pathname), { timeout: 15000 });
    await page.press("#password", "Enter");
    const wrong = (await refused).status();
    if (wrong < 400) throw new Error(`a wrong password was answered ${wrong}`);
    if ((await page.goto(`${base}/`)).status() !== 401) throw new Error("a wrong password opened the app");
    // One wrong password holds the account for a second (AccountsStore's lockout): wait it out.
    await page.waitForTimeout(1500);
    await submitSignIn(page, user, password);
    if ((await page.getAttribute("html", "data-unpaired")) === "1") throw new Error("signed in, the page is still the locked page");
    return { heading, wrong };
  },
  // Row 65: delete the signed-in account by typing its username.
  async delete_self(page, browser) {
    const [user, password] = args;
    await signedInAccount(page, user, password);
    await page.fill("#delete-confirm", user);
    const deleted = page.waitForResponse((r) => r.request().method() === "DELETE" && /\/account\/?$/.test(new URL(r.url()).pathname));
    await page.press("#delete-confirm", "Enter");
    const answer = await deleted;
    if (!answer.ok()) throw new Error(`account DELETE answered ${answer.status()}`);
    // The session dies with the account: the page drops its token and the app is locked again.
    await page.waitForFunction(() => localStorage.getItem("ragon.account.token") === null, null, { timeout: 15000 });
    const kept = await browser.newContext({ storageState: await page.context().storageState() });
    const after = await (await kept.newPage()).goto(`${base}/`);
    if (after.status() !== 401) throw new Error(`the deleted account's browser still gets ${after.status()}`);
    return { deleted: user };
  },
  // Row 66: mint a key; the page shows it once and lists it.
  async key_create(page) {
    const [user, password, name] = args;
    await signedInAccount(page, user, password);
    await page.fill("#key-name", name);
    await page.press("#key-name", "Enter");
    await page.waitForFunction(() => (document.querySelector("#key-value")?.textContent || "").length > 8);
    const key = (await page.textContent("#key-value")).trim();
    await page.waitForFunction((n) => [...document.querySelectorAll("#keys tr")].some((r) => r.textContent.includes(n)), name);
    return { key };
  },
  // Row 66: revoke that key from its row.
  async key_revoke(page) {
    const [user, password, name] = args;
    await signedInAccount(page, user, password);
    const row = rows(page, "keys").filter({ hasText: name }).first();
    await row.locator("button").click();
    await page.waitForFunction((n) => ![...document.querySelectorAll("#keys tr")].some((r) => r.textContent.includes(n)), name);
    return { revoked: name };
  },
  // Row 66: change the password, sign out, sign in again with the new one; usage renders.
  async password_and_usage(page) {
    const [user, oldPassword, newPassword, tokens] = args;
    await signedInAccount(page, user, oldPassword);
    const usage = await rows(page, "usage").first().textContent();
    if (!usage.includes(tokens)) throw new Error(`usage row lacks ${tokens}: ${usage}`);
    await page.fill("#pw-current", oldPassword);
    await page.fill("#pw-new", newPassword);
    await page.press("#pw-new", "Enter");
    await page.waitForFunction(() => (document.querySelector("#status")?.textContent || "").trim().length > 0 && !document.querySelector("#status").classList.contains("error"));
    // Sign out leaves for the locked front page; the new password opens the app again.
    await page.click("#signout");
    await page.waitForSelector('html[data-unpaired="1"] #username', { timeout: 15000 });
    await signedInAccount(page, user, newPassword);
    return { usage: usage.trim() };
  },
  // Audit row 75: a Telegram Mini App opens the locked front. It keeps the sign-in form (launch pairing
  // was removed with every other pairing), the pairing routes answer 410, and the account's username
  // and password open the app. args: bot token, telegram user id, front host name, user, password.
  async telegram(page) {
    const [token, userId, front, user, password] = args;
    const authDate = Math.floor(Date.now() / 1000);
    const check = `auth_date=${authDate}\nuser={"id":${userId}}`;
    const secret = createHmac("sha256", "WebAppData").update(token).digest();
    const hash = createHmac("sha256", secret).update(check).digest("hex");
    const initData = `auth_date=${authDate}&user=${encodeURIComponent(`{"id":${userId}}`)}&hash=${hash}`;
    const asked = [];
    page.on("request", (r) => asked.push(new URL(r.url()).pathname));
    const response = await page.goto(`https://${front}/#tgWebAppData=${encodeURIComponent(initData)}&tgWebAppThemeParams=%7B%7D`);
    if (response.status() !== 401) throw new Error(`front status ${response.status()}`);
    // bridge.js ran and took this for a Mini App launch, so what follows is not a plain browser's page.
    await page.waitForFunction(() => document.documentElement.dataset.host === "telegram");
    await page.waitForLoadState("networkidle");
    if (!(await page.isVisible("#username")) || !(await page.isVisible("#password"))) throw new Error("the Mini App lost its sign-in form");
    if (asked.some((p) => p.startsWith("/api/"))) throw new Error(`the signed-out Mini App asked ${asked}`);
    const post = (url) => page.evaluate(async (u) => {
      const res = await fetch(u, { method: "POST", headers: { "Content-Type": "application/json" }, body: "{}" });
      return { status: res.status, text: await res.text() };
    }, url);
    const launch = await post("/api/telegram/launch-pair");
    if (launch.status !== 410 || !launch.text.includes("pairing_removed")) throw new Error(`launch-pair ${launch.status}: ${launch.text}`);
    await submitSignIn(page, user, password);
    if ((await page.getAttribute("html", "data-unpaired")) === "1") throw new Error("signed in, the Mini App is still locked");
    const approve = await post("/api/telegram/pending-pairs/approve");
    if (approve.status !== 410 || !approve.text.includes("pairing_removed")) throw new Error(`approve ${approve.status}: ${approve.text}`);
    return { launch: launch.status, approve: approve.status };
  },
  // Audit row 65: the production TypeScript request builder (restRequest.ts + generated/routes.ts,
  // transpiled as shipped) builds every request; Chromium sends them to the real server with the signed-in
  // cookie. A read answers; the device routes pairing left behind (a read, a path-parameter change, a
  // bodyless DELETE) answer 410. args: restRequest.ts, routes.ts, legacy device id, user, password.
  async adminRest(page) {
    const [builderPath, routesPath, deviceId, user, password] = args;
    const ts = createRequire(path.join(root, "package.json"))("typescript");
    const out = fs.mkdtempSync(path.join(os.tmpdir(), "rg-admin-ts-"));
    process.on("exit", () => fs.rmSync(out, { recursive: true, force: true }));
    const emit = (file, name, fix) => {
      const js = ts.transpileModule(fs.readFileSync(file, "utf8"), { compilerOptions: { module: ts.ModuleKind.ESNext, target: ts.ScriptTarget.ES2022 } }).outputText;
      fs.writeFileSync(path.join(out, name), fix ? fix(js) : js);
    };
    emit(routesPath, "routes.mjs");
    emit(builderPath, "restRequest.mjs", (js) => js.replace(/from "\.\/generated\/routes"/, 'from "./routes.mjs"'));
    const { restRequest } = await import(path.join(out, "restRequest.mjs"));
    await signIn(page, user, password);
    const send = async (call) => {
      const req = restRequest(call);
      return page.evaluate(async (r) => {
        // The account's own routes want its token too, which the sign-in page keeps for the UI.
        const headers = { ...r.headers, Authorization: `Bearer ${localStorage.getItem("ragon.account.token")}` };
        const res = await fetch(r.url, { method: r.method, headers, body: r.body, credentials: "same-origin" });
        return { status: res.status, text: await res.text() };
      }, req);
    };
    const read = await send({ operation: "ownSessions" });
    if (read.status !== 200) throw new Error(`ownSessions ${read.status}: ${read.text.slice(0, 200)}`);
    const gone = {};
    for (const call of [
      { operation: "devices" },
      { operation: "deviceScope", params: { id: deviceId }, inputs: { scope: "watch" } },
      { operation: "revokeDevice", params: { id: deviceId }, confirmTarget: deviceId },
    ]) {
      const answer = await send(call);
      if (answer.status !== 410 || !answer.text.includes("pairing_removed")) throw new Error(`${call.operation} ${answer.status}: ${answer.text.slice(0, 200)}`);
      gone[call.operation] = answer.status;
    }
    return { read: read.status, gone };
  },
};

// RAGON_CHROMIUM names a Chromium binary when the installed one is not the version Playwright expects.
// The Telegram scenario opens the HTTPS-front's name (port-less Host, as behind the overlay's front):
// Chromium maps that name to the test server's port.
const frontMap = scenario === "telegram" ? [`--host-resolver-rules=MAP ${args[2]} 127.0.0.1:${await startFront(args[2])}`, "--ignore-certificate-errors"] : [];
const browser = await chromium.launch({ headless: true, executablePath: process.env.RAGON_CHROMIUM || undefined, args: frontMap });
let status = 0;
try {
  const page = await browser.newPage();
  page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`));
  page.on("response", async (r) => { if (r.status() >= 400) log.push(`http ${r.status()} ${r.url()} ${(await r.text().catch(() => "")).slice(0, 160)}`); });
  page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`));
  const result = await scenarios[scenario](page, browser);
  process.stdout.write(`${JSON.stringify(result)}\n`);
} catch (error) {
  const seen = await browser.contexts().at(-1)?.pages().at(-1)?.innerText("body").catch(() => "");
  process.stderr.write(`${scenario} failed: ${error.message}\npage text: ${String(seen).slice(0, 400)}\n${log.join("\n")}\n`);
  status = 1;
} finally {
  await browser.close();
}
process.exit(status);
