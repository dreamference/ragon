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
import readline from "node:readline";
import { mode } from "./apps";
import { answerFirstPrimary, closeDriven, confirmPrimary, expectSignedInAs, stopApp, welcomed, type DrivenApp } from "./debug-port";
import { homeEnv } from "./node-bin";
import { packagedExe, startApp } from "./real-app-session";

const node = process.env.RAGON_E2E_NODE ?? "";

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
  test.skip(!node, "a real node only (set RAGON_E2E_NODE)");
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

test.describe("candidate model", () => {
  test.skip(process.env.RAGON_E2E_CANDIDATE_MODEL !== "1", "requires the candidate package and a resident engine");

  for (const signedIn of [false, true]) {
    test(`the packaged app completes Ask ${signedIn ? "signed in" : "without accounts"}`, async () => {
      test.setTimeout(360_000);
      const python = process.env.RAGON_E2E_ACCOUNTS_PYTHON;
      const port = process.env.RAGON_E2E_ENGINE_PORT;
      if (!python || !port || !/^[1-9]\d{0,4}$/.test(port) || Number(port) > 65535) {
        throw new Error("set RAGON_E2E_ACCOUNTS_PYTHON and RAGON_E2E_ENGINE_PORT for the candidate model proof");
      }
      const upstream = await fetch(`http://127.0.0.1:${port}/v1/models`, { signal: AbortSignal.timeout(10_000) });
      expect(upstream.ok, "the resident engine answers /v1/models").toBe(true);
      const catalogue = await upstream.json() as { data: { owned_by?: string }[] };
      expect(catalogue.data.map((model) => model.owned_by)).toContain("ragon-engine");

      const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-candidate-node-"));
      let service: ChildProcess | undefined;
      let app: DrivenApp | null = null;
      const creds = path.join(home, "creds");
      try {
        if (signedIn) {
          fs.mkdirSync(creds, { mode: 0o700 });
          const config = path.join(home, ".config", "dreamference");
          fs.mkdirSync(config, { recursive: true });
          fs.writeFileSync(path.join(config, "config.toml"), "[node]\nauth_enforce = true\n");
        }
        service = spawn(python, [path.join(__dirname, "real-accounts-gate.py"), port, ...(signedIn ? [creds] : [])], {
          env: { ...process.env, ...homeEnv(home), DREAMFERENCE_ACCOUNTS_ENABLED: signedIn ? "1" : "0" },
          stdio: ["ignore", "pipe", "inherit"],
        });
        const lines = readline.createInterface({ input: service.stdout! });
        const url = await new Promise<string>((resolve, reject) => {
          service!.once("error", reject);
          service!.once("exit", (code) => reject(new Error(`the candidate gate exited (${code})`)));
          lines.once("line", (line) => {
            lines.close();
            if (!/^GATE https:\/\/127\.0\.0\.1:\d+$/.test(line)) {
              reject(new Error("the candidate gate did not announce a loopback URL"));
              return;
            }
            resolve(line.slice(5));
          });
        });
        app = await startApp(url, (clientHome) => {
          welcomed(clientHome);
          if (!signedIn) confirmPrimary(packagedExe(), url, clientHome);
        });
        const { page } = app;
        const form = page.locator(".account-gate");
        if (signedIn) {
          const user = fs.readFileSync(path.join(creds, "user-user"), "utf8").trim();
          const password = fs.readFileSync(path.join(creds, "user-pass"), "utf8").trim();
          await answerFirstPrimary(page);
          await form.locator("#account-username").fill(user);
          await form.locator("#account-password").fill(password);
          await form.locator("button[type=submit]").click();
          await expectSignedInAs(page, user);
        }

        await expect(page.getByRole("button", { name: "Mode", exact: true })).toBeVisible({ timeout: 60_000 });
        await expect(form).toHaveCount(0);
        await mode(page, "Ask");
        const composer = page.getByRole("textbox", { name: "Message", exact: true });
        // A word nobody could know, in the finished turn of this very question: no other text on the page passes.
        const word = randomBytes(8).toString("hex").toUpperCase();
        const question = `Reply with exactly this string and nothing else: ${word}`;
        await composer.fill(question);
        await composer.press("Enter");
        const answer = completedAskAnswer(page, question);
        await expect(answer).toHaveText(word, { timeout: 240_000 });
        await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0, { timeout: 60_000 });
        await expect(answer).toHaveText(word);
        await expect(page.locator(".turn-error")).toHaveCount(0);
      } finally {
        try {
          await closeDriven(app);
        } finally {
          if (service?.pid) await stopApp(service);
          fs.rmSync(home, { recursive: true, force: true });
        }
      }
    });
  }
});
