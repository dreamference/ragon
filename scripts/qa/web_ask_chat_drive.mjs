#!/usr/bin/env node
// Audit row 63: the installed web page's Ask composer sends a message to the node's app-server
// and shows the streamed answer, which survives a reload. A real Chromium opens the node's own
// sign-in link, types into the composer and reads what the page shows.
//
//   node scripts/qa/web_ask_chat_drive.mjs --url URL --modules DIR --login "COMMAND printing a
//        one-time sign-in link" [--word WORD] [--answer-timeout SECONDS]
//   exit 0 and a final {"ok": true} line when the answer appears and survives the reload; exit 1
//   with the first failed step otherwise. The prompt asks the model to answer with WORD.
import { randomBytes } from "node:crypto";
import { completedAskAnswer } from "./completed_ask_turn.mjs";
import { execSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { createRequire } from "node:module";
import { resolve } from "node:path";

const arg = name => { const i = process.argv.indexOf(name); return i > 0 ? process.argv[i + 1] : undefined; };
const url = arg("--url"), modules = arg("--modules"), login = arg("--login"), word = arg("--word") || randomBytes(8).toString("hex").toUpperCase();
const answerTimeout = Number(arg("--answer-timeout") || 180) * 1000;
const passwordStdin = process.argv.includes("--password-stdin");
if (!url || !modules || !(answerTimeout > 0) || (!login && !passwordStdin)) {
  console.error("usage: --url URL --modules DIR (--login COMMAND or --password-stdin) [--word WORD] [--answer-timeout SECONDS]");
  process.exit(2);
}
const { chromium } = createRequire(resolve(modules, "package.json"))("playwright");
const ours = m => Object.assign(new Error(m), { ours: true });
let lastStep = "start";
const say = o => { if (o.step) lastStep = o.step; process.stdout.write(JSON.stringify(o) + "\n"); };
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM_EXECUTABLE || undefined });
let failure = null;
try {
  const page = await (await browser.newContext({ baseURL: url, ignoreHTTPSErrors: true })).newPage();
  page.setDefaultTimeout(60_000);
  if (passwordStdin) {
    const [username, password] = JSON.parse(readFileSync(0, "utf8"));
    await page.goto("/");
    await page.locator("#username").fill(username);
    await page.locator("#password").fill(password);
    await page.locator("#do-signin").click();
  } else {
    // A login helper's diagnostic can carry the one-time link. Keep it out of the report.
    const link = execSync(login, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] }).trim().split(/\s+/).pop();
    await page.goto(link);
    await page.goto("/");
  }
  const composer = page.locator(".composer textarea");
  await composer.waitFor({ state: "visible", timeout: 120_000 });
  say({ step: "composer visible" });
  const welcome = page.locator('[role="dialog"][aria-label="Welcome to Ragon"]');
  if (await welcome.isVisible().catch(() => false)) await page.keyboard.press("Escape");
  const question = `Reply with exactly the single word ${word} and nothing else.`;
  const answer = completedAskAnswer(page, question);
  const exactAnswer = async (timeout) => {
    const until = Date.now() + timeout;
    while (Date.now() < until) {
      const texts = await answer.allInnerTexts();
      if (texts.length === 1 && texts[0].trim() === word) return true;
      await page.waitForTimeout(500);
    }
    return false;
  };
  await composer.fill(question);
  await page.locator(".composer button.send").click();
  if (!(await exactAnswer(answerTimeout))) throw ours("the submitted Ask turn did not complete with the exact answer");
  say({ step: "answer streamed" });
  const selected = page.locator(".thread-row.selected");
  const thread = await selected.getAttribute("data-thread-id");
  if (!thread) throw ours("no Ask thread selected");
  await page.reload();
  await page.locator(".composer textarea").waitFor({ state: "visible", timeout: 120_000 });
  await page.locator(`.thread-row[data-thread-id="${thread}"] button.thread`).click();
  if (!(await exactAnswer(60_000))) throw ours("the answer is gone after reopening the page");
  say({ step: "answer survives a reload" });
} catch (e) {
  // A failed navigation names the attempted URL, which can hold a one-time sign-in link:
  // report the stage and the error's kind, never its message.
  // Only a network error code (ECONNREFUSED, net::ERR_CONNECTION_REFUSED) is kept: it holds no URL.
  const code =
    (e && typeof e.code === "string" && /^[A-Z][A-Z0-9_]+$/.test(e.code) && e.code) ||
    String((e && e.message) || "").match(/net::ERR_[A-Z0-9_]+/)?.[0] ||
    "";
  failure = e && e.ours
    ? e.message
    : `failed at the step after "${lastStep}" (${e && e.name ? e.name : "Error"}${code ? `, ${code}` : ""}; details withheld)`;
  say({ ok: false, error: failure });
} finally {
  await browser.close();
}
if (!failure) say({ ok: true });
process.exit(failure ? 1 : 0);
