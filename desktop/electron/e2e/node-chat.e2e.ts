// The PACKAGED app on a client against a real node (the Windows node's row G14,
// specs/DREAMFERENCE_WINDOWS_NODE.md): no person at the screen and no screen capture. The app is
// started with Chromium's `--remote-debugging-port=0` and driven over the DevTools protocol
// (`chromium.connectOverCDP`), as the release gate's E7 does (gate-signin.e2e.ts): the packaged
// app's fuses turn off Node's inspector, so `_electron.launch` cannot drive it.
//
// HOME and CODEX_HOME are fresh, so the client is no node and has no primary; the node is
// confirmed by its name (never an address) before the app starts. Two checks:
//   1. an Ask question is answered by the node's model (the answer carries the word asked for);
//   2. every conformance case of `ragon web` (ragon-rs/web/vectors/outgoing.json) that a fresh
//      client must REFUSE (no air gap, no repository threads, not a bridge) is sent through the
//      app's own bridge and refused by its main process. Accepted cases are not sent: they would
//      act on the node.
//
// Skipped unless RAGON_E2E_NODE names the node.
//   RAGON_E2E_NODE   the node's name (required)
//   RAGON_E2E_APP    the packaged executable (default: `ragon-app` on PATH, the installed app)
import { chromium, expect, test, type Browser, type Page } from "@playwright/test";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { randomBytes } from "node:crypto";
import { completedAskAnswer } from "../../../scripts/qa/completed_ask_turn.mjs";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { mode } from "./apps";
import { confirmPrimary } from "./debug-port";
import { homeEnv } from "./node-bin";

const node = process.env.RAGON_E2E_NODE ?? "";
test.skip(!node, "a real node only (set RAGON_E2E_NODE)");

const VECTORS = path.join(__dirname, "..", "..", "..", "ragon-rs", "web", "vectors", "outgoing.json");

/** The packaged executable: RAGON_E2E_APP, else the installed `ragon-app` with its links resolved. */
function packagedApp(): string {
  const named = process.env.RAGON_E2E_APP;
  if (named) return named;
  const found = execFileSync("sh", ["-c", "command -v ragon-app"], { encoding: "utf8" }).trim();
  return fs.realpathSync(found);
}

/** Waits for the line Chromium prints once its DevTools endpoint listens, and returns the endpoint. */
function devtoolsEndpoint(child: ChildProcess, ms: number): Promise<string> {
  return new Promise((resolve, reject) => {
    let seen = "";
    const timer = setTimeout(() => reject(new Error("the app printed no DevTools endpoint")), ms);
    child.stderr?.on("data", (chunk: Buffer) => {
      seen = (seen + chunk.toString("utf8")).slice(-8192);
      const found = /DevTools listening on (ws:\/\/\S+)/.exec(seen);
      if (found) {
        clearTimeout(timer);
        resolve(found[1]);
      }
    });
    child.once("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`the app exited (${code}) before its DevTools endpoint listened`));
    });
  });
}

/** The app window (app://-/index.html): already open, or the next page that is it. */
async function appWindow(browser: Browser, ms: number): Promise<Page> {
  const isApp = (page: Page) => page.url().startsWith("app://-/");
  const context = browser.contexts()[0];
  if (!context) throw new Error("the app has no browser context");
  const page = context.pages().find(isApp) ?? context.pages()[0] ?? (await context.waitForEvent("page", { timeout: ms }));
  await page.waitForURL(/^app:\/\/-\//, { timeout: ms });
  return page;
}

type Case = { name: string; message: unknown; accept: boolean } & Record<string, unknown>;

/** The cases a fresh client refuses: refused, and with none of the state a case can set. */
function freshRefusals(): Case[] {
  const all = (JSON.parse(fs.readFileSync(VECTORS, "utf8")) as { cases: Case[] }).cases;
  const plain = new Set(["name", "message", "accept"]);
  return all.filter((c) => c.accept === false && Object.keys(c).every((key) => plain.has(key)));
}

test("G14: the packaged app asks the node a question and refuses ragon web's refused cases", async () => {
  test.setTimeout(420_000);
  const refusals = freshRefusals();
  expect(refusals.length).toBeGreaterThanOrEqual(10);
  const exe = packagedApp();
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-e2e-node-"));
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...homeEnv(home),
    CODEX_HOME: path.join(home, ".ragon"),
    XDG_CONFIG_HOME: path.join(home, ".config"),
    LANG: "en_US.UTF-8",
    LANGUAGE: "en",
  };
  delete env.RAGON_E2E_NODE;
  confirmPrimary(exe, node, home);
  const child = spawn(exe, ["--remote-debugging-port=0"], { env, stdio: ["ignore", "ignore", "pipe"] });
  let browser: Browser | null = null;
  try {
    browser = await chromium.connectOverCDP(await devtoolsEndpoint(child, 60_000));
    const page = await appWindow(browser, 60_000);
    await expect(page.locator(".account-gate"), "the node asks this client to sign in").toHaveCount(0, { timeout: 20_000 });

    // 1. A question answered by the node's model.
    await expect(page.getByRole("button", { name: "Mode", exact: true })).toBeVisible({ timeout: 60_000 });
    await mode(page, "Ask");
    const word = randomBytes(8).toString("hex").toUpperCase();
    const question = `Reply with exactly this string and nothing else: ${word}`;
    const composer = page.getByRole("textbox", { name: "Message", exact: true });
    await composer.fill(question);
    await composer.press("Enter");
    await expect(page.locator(".item.user", { hasText: question })).toBeVisible({ timeout: 60_000 });
    await expect(completedAskAnswer(page, question)).toHaveText(word, { timeout: 300_000 });

    // 2. The refused cases, through the app's own bridge to its main process.
    const answers = await page.evaluate(async (messages) => {
      const bridge = (window as unknown as { electronBridge: { sendMessageFromView(m: unknown): Promise<unknown> } }).electronBridge;
      const out: string[] = [];
      for (const message of messages) {
        await bridge.sendMessageFromView({ type: "work/send", message }).then(
          () => out.push("answered"),
          (error: Error) => out.push(`refused: ${error.message}`),
        );
      }
      return out;
    }, refusals.map((c) => c.message));
    const answered = refusals.filter((_, i) => !answers[i].startsWith("refused"));
    expect(answered.map((c) => c.name), "cases the app let through").toEqual([]);
  } finally {
    await browser?.close().catch(() => undefined);
    if (child.exitCode === null && child.signalCode === null) {
      const exited = new Promise((resolve) => child.once("exit", resolve));
      child.kill("SIGTERM");
      const timer = setTimeout(() => child.kill("SIGKILL"), 5_000);
      await exited;
      clearTimeout(timer);
    }
    fs.rmSync(home, { recursive: true, force: true });
  }
});
