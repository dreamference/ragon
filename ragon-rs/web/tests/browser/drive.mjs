#!/usr/bin/env node
// Drives the shipped web pages in a real Chromium for tests/browser_real.rs.
//   node drive.mjs SCENARIO BASE_URL LOGIN_CODE [ARG ...]
// Prints one JSON object on stdout; exits non-zero (and prints the page's console) on failure.
// Playwright comes from RAGON_PLAYWRIGHT_DIR (a directory holding node_modules/playwright),
// default desktop/electron of this checkout.
import { createRequire } from "node:module";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = process.env.RAGON_PLAYWRIGHT_DIR || path.join(here, "..", "..", "..", "..", "desktop", "electron");
const { chromium } = createRequire(path.join(root, "package.json"))("playwright");

const [scenario, base, code, ...args] = process.argv.slice(2);
const log = [];

async function signedInAccount(page, user, password) {
  await page.goto(`${base}/login?code=${code}`);
  await page.goto(`${base}/account`);
  await page.fill("#username", user);
  await page.fill("#password", password);
  await page.press("#password", "Enter");
  await page.waitForSelector("#signed-in:not([hidden])", { timeout: 15000 });
}

const rows = (page, id) => page.locator(`#${id} tr`);

const scenarios = {
  // Row 65: revoke one session from the page, then all of them.
  async sessions(page) {
    const [user, password, seeded, mode] = args;
    await signedInAccount(page, user, password);
    const total = Number(seeded) + 1;
    await page.waitForFunction((n) => document.querySelectorAll("#sessions tr").length === n, total);
    const other = rows(page, "sessions").filter({ hasNotText: "this browser" }).first();
    await other.locator("button").click();
    await page.waitForFunction((n) => document.querySelectorAll("#sessions tr").length === n, total - 1);
    if (mode === "one") return { before: total, afterOne: total - 1 };
    await page.click("#revoke-all");
    await page.click("#revoke-all-confirm");
    // Every session ends, this browser's too: the page falls back to the sign-in form.
    await page.waitForSelector("#signin:not([hidden])", { timeout: 15000 });
    return { before: total, afterOne: total - 1 };
  },
  // Row 65: delete the signed-in account by typing its username.
  async delete_self(page) {
    const [user, password] = args;
    await signedInAccount(page, user, password);
    await page.fill("#delete-confirm", user);
    await page.press("#delete-confirm", "Enter");
    await page.waitForSelector("#signin:not([hidden])", { timeout: 15000 });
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
    await page.click("#signout");
    await page.waitForSelector("#signin:not([hidden])", { timeout: 15000 });
    await page.fill("#username", user);
    await page.fill("#password", newPassword);
    await page.press("#password", "Enter");
    await page.waitForSelector("#signed-in:not([hidden])", { timeout: 15000 });
    return { usage: usage.trim() };
  },
};

// RAGON_CHROMIUM names a Chromium binary when the installed one is not the version Playwright expects.
const browser = await chromium.launch({ headless: true, executablePath: process.env.RAGON_CHROMIUM || undefined });
let status = 0;
try {
  const page = await browser.newPage();
  page.on("console", (m) => log.push(`${m.type()}: ${m.text()}`));
  page.on("pageerror", (e) => log.push(`pageerror: ${e.message}`));
  const result = await scenarios[scenario](page);
  process.stdout.write(`${JSON.stringify(result)}\n`);
} catch (error) {
  process.stderr.write(`${scenario} failed: ${error.message}\n${log.join("\n")}\n`);
  status = 1;
} finally {
  await browser.close();
}
process.exit(status);
