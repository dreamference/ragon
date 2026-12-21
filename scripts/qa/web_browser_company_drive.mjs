#!/usr/bin/env node
// The page half of the company sign-in browser run (ragon-rs/web/tests/browser_e2e.rs, audit row
// 71): a real Chromium starts at the device approval page, takes the company button, follows the
// whole redirect chain through the real `ragon web` and the real accounts service (the provider's
// authorization page is the stand-in), chooses a first name where the identity is new, and must
// land on the device form again; then it approves a waiting client there. The verdict is read from
// the accounts service: the waiting client's token belongs to the person who signed in.
//
//   stdin  first line: {url, accounts, idp, modules, codes: [one-time login codes], username}
//   stdout one JSON line per observation: {check, ok, detail?}, then {done: true}.
import { createInterface } from "node:readline";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
const cfg = JSON.parse((await lines.next()).value);
const emit = o => process.stdout.write(JSON.stringify(o) + "\n");
const check = (name, ok, detail = "") => emit({ check: name, ok: Boolean(ok), detail: String(detail).slice(0, 300) });
const { chromium } = createRequire(resolve(cfg.modules, "package.json"))("playwright");
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE || undefined });
const T = 30_000;

async function accounts(path, fields) {
  const r = await fetch(cfg.accounts + path, { method: "POST", headers: { "Content-Type": "application/x-www-form-urlencoded" }, body: new URLSearchParams(fields) });
  return { status: r.status, body: await r.json().catch(() => ({})) };
}
const pause = () => new Promise(r => setTimeout(r, 5500));

// A fresh browser that holds the node's sign-in cookie; the provider's address is answered by the
// stand-in authorization page, which says where the provider would send the browser back to.
async function browserAtProvider() {
  const context = await browser.newContext({ baseURL: cfg.url });
  const page = await context.newPage();
  page.setDefaultTimeout(T);
  await page.goto(`/login?code=${cfg.codes.shift()}`);
  await page.route("https://idp.test/**", async route => {
    const asked = await fetch(`${cfg.idp}/authorize?url=${encodeURIComponent(route.request().url())}`).then(r => r.json());
    await route.fulfill({ status: 302, headers: { location: asked.location }, body: "" });
  });
  scenarioPage = page;
  return { context, page };
}

// From the signed-out device page: company button, provider, back; returns the page's path then.
async function throughCompanyAtDevice(page) {
  await page.goto("/device");
  await page.waitForSelector("#signin:not([hidden])");
  await page.waitForSelector("#company-box:not([hidden])");
  await page.click("#do-company");
}

async function approveWaitingClient(page, who, label) {
  const waiting = (await accounts("/oauth/device/code", { client_id: "ragon-e2e-device" })).body;
  await page.fill("#user-code", waiting.user_code);
  await page.click("#do-approve");
  await page.waitForFunction(() => document.getElementById("request-info").textContent.length > 0);
  await page.click("#do-approve");
  await page.waitForFunction(() => /Approved/.test(document.getElementById("message").textContent));
  await pause();
  const granted = await accounts("/oauth/token", { grant_type: "urn:ietf:params:oauth:grant-type:device_code", device_code: waiting.device_code, client_id: "ragon-e2e-device" });
  const token = granted.body.access_token;
  const me = token ? await fetch(cfg.accounts + "/ragon/v1/users/me", { headers: { Authorization: "Bearer " + token } }).then(r => r.json()) : {};
  check(`71 ${label}: the waiting client got the session of the person who signed in with the company`, granted.status === 200 && me.username === who, `status=${granted.status} user=${me.username}`);
}

let scenarioPage = null;
const scenarios = {
  // A company identity new to this node: the first-name screen, then back to the device form.
  async first() {
    const { context, page } = await browserAtProvider();
    await throughCompanyAtDevice(page);
    await page.waitForSelector("#first:not([hidden])");
    check("71 a new company identity is asked for its first name after the provider", new URL(page.url()).pathname === "/signin", page.url());
    await page.fill("#first-name", cfg.username);
    await page.click("#do-first");
    await page.waitForSelector("#device:not([hidden])");
    check("71 choosing the name returns to the device approval page", new URL(page.url()).pathname === "/device", page.url());
    await approveWaitingClient(page, cfg.username, "first sign-in");
    await context.close();
  },

  // The same identity again, now linked: the provider's return goes straight to the device form.
  async again() {
    const { context, page } = await browserAtProvider();
    await throughCompanyAtDevice(page);
    await page.waitForSelector("#device:not([hidden])");
    check("71 a returning company identity lands on the device approval page", new URL(page.url()).pathname === "/device", page.url());
    await approveWaitingClient(page, cfg.username, "returning sign-in");
    await context.close();
  },
};

let failed = false;
try {
  for (const [name, run] of Object.entries(scenarios)) {
    try { await run(); } catch (e) { failed = true; process.stderr.write(`state ${scenarioPage?.url()} ${await scenarioPage?.evaluate(() => document.body.innerText.replace(/\s+/g, " ").slice(0, 300)).catch(() => "")}\n`); check(`scenario ${name} ran to its end`, false, e.message); }
  }
} finally {
  await browser.close();
}
emit({ done: true, failed });
process.exit(0);
