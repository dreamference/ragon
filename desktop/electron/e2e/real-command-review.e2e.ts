// Set RAGON_REVIEW_E2E_APP to the packaged executable with its real ragon bundled.
import { chromium, expect, test, type Browser, type Page } from "@playwright/test";
import { spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { mode } from "./apps";
import { stopApp } from "./debug-port";
import { homeEnv } from "./node-bin";

const executable = process.env.RAGON_REVIEW_E2E_APP;
test.skip(!executable, "set RAGON_REVIEW_E2E_APP to a packaged app");

async function modelFixture() {
  const server = http.createServer((request, response) => {
    request.resume();
    if (request.url === "/ragon/v1/info") {
      response.writeHead(200, { "Content-Type": "application/json" });
      response.end(JSON.stringify({ node_id: "stub-node", accounts: false }));
      return;
    }
    if (request.url === "/v1/models") {
      response.writeHead(200, { "Content-Type": "application/json" });
      response.end(JSON.stringify({ data: [{ id: "stub-model", max_model_len: 32768 }] }));
      return;
    }
    // The test observes thread/start, before any model output is needed.
    response.writeHead(400).end();
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  return server;
}

async function launch(home: string, modelUrl: string) {
  const profile = path.join(home, ".local", "share", "dev.dreamference.ragon");
  const portFile = path.join(profile, "DevToolsActivePort");
  fs.rmSync(portFile, { force: true });
  const extraArgs = (process.env.RAGON_E2E_APP_ARGS ?? "").split(/\s+/).filter(Boolean);
  const env = Object.fromEntries(Object.entries(process.env).filter(([name]) =>
    /^(PATH|SYSTEMROOT|WINDIR|COMSPEC|DISPLAY|XAUTHORITY|TMPDIR|TEMP|TMP|LD_LIBRARY_PATH)$/i.test(name),
  ));
  const child = spawn(executable!, ["--remote-debugging-port=0", "--cwd", home, ...extraArgs], {
    env: { ...env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), XDG_CONFIG_HOME: path.join(home, ".config"),
      DREAMFERENCE_VLLM_HOST: modelUrl, RAGON_HIDDEN: "1", LANG: "en_US.UTF-8", LANGUAGE: "en" },
    stdio: "ignore",
  });
  let browser: Browser | undefined;
  // The process first: while the app runs, closing the CDP connection can wait for it without end.
  const close = async () => {
    await stopApp(child);
    await browser?.close().catch(() => undefined);
  };
  try {
    let endpoint = "";
    await expect.poll(() => {
      if (child.exitCode !== null) throw new Error(`Packaged app exited with ${child.exitCode}`);
      if (!fs.existsSync(portFile)) return "";
      const [port, route] = fs.readFileSync(portFile, "utf8").split(/\r?\n/);
      if (/^\d+$/.test(port) && route?.startsWith("/devtools/browser/")) endpoint = `ws://127.0.0.1:${port}${route}`;
      return endpoint;
    }, { timeout: 30_000 }).not.toBe("");
    browser = await chromium.connectOverCDP(endpoint);
    const context = browser.contexts()[0];
    const page = context.pages()[0] ?? await context.waitForEvent("page");
    await page.waitForURL(/^app:\/\/-\//);
    await mode(page, "Work");
    return { page, close };
  } catch (error) {
    await close();
    throw error;
  }
}

async function settings(page: Page) {
  await page.keyboard.press("ControlOrMeta+,");
  const navigation = page.getByRole("navigation", { name: "Settings pages" });
  // Wait for a real configuration read before checking the gated navigation.
  await navigation.getByRole("button", { name: "Configuration", exact: true }).click();
  await expect(page.getByRole("combobox", { name: "Approval policy", exact: true })).toBeEnabled();
  return navigation.getByRole("button", { name: "Command review", exact: true });
}

async function startTask(page: Page, expected: { approvalPolicy: string; approvalsReviewer: string }) {
  // Observe the real app-server reply through the ordinary preload event. The UI starts the thread.
  const replies: unknown[] = [];
  await page.exposeFunction("recordReviewSettings", (result: unknown) => replies.push(result));
  await page.evaluate(() => {
    window.addEventListener("message", ({ data }) => {
      const result = data?.channel === "work://message" ? data.payload?.result : null;
      if (result?.thread && result.approvalPolicy) {
        (window as unknown as { recordReviewSettings: (value: unknown) => void }).recordReviewSettings(result);
      }
    });
  });
  const composer = page.getByRole("textbox", { name: "Message", exact: true });
  await composer.fill("Start a synthetic Work task");
  await composer.press("Enter");
  await expect.poll(() => replies[0], { timeout: 20_000 }).toMatchObject(expected);
}

for (const enabled of [true, false]) {
  const title = enabled ? "persists and applies to the next task" : "is absent and ignores saved overrides by default";
  test(`Command review ${title}`, async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-review-"));
    const configHome = path.join(home, ".ragon");
    const profile = path.join(home, ".local", "share", "dev.dreamference.ragon");
    fs.mkdirSync(configHome, { recursive: true });
    fs.mkdirSync(profile, { recursive: true });
    fs.writeFileSync(path.join(configHome, "config.toml"),
      // Neither value is the app-server's own default nor the saved choice: a lost override shows.
      `approval_policy = "never"\napprovals_reviewer = "auto_review"\n${enabled ? "[features]\ndesktop_review_settings = true\n" : ""}`);
    const prefsFile = path.join(profile, "prefs.json");
    fs.writeFileSync(prefsFile, JSON.stringify(enabled ? { welcomed: true } : {
      welcomed: true, commandReviewer: "user", commandApprovalPolicy: "on-request",
    }));
    const server = await modelFixture();
    const modelUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
    let app: Awaited<ReturnType<typeof launch>> | undefined;
    try {
      app = await launch(home, modelUrl);
      const review = await settings(app.page);
      if (enabled) {
        await review.click();
        await app.page.getByRole("combobox", { name: "Reviewer" }).selectOption("user");
        await app.page.getByRole("combobox", { name: "When to ask" }).selectOption("on-request");
        await expect.poll(() => JSON.parse(fs.readFileSync(prefsFile, "utf8"))).toMatchObject({
          commandReviewer: "user", commandApprovalPolicy: "on-request",
        });
        await app.close();
        app = undefined;
        app = await launch(home, modelUrl);
        await (await settings(app.page)).click();
        await expect(app.page.getByRole("combobox", { name: "Reviewer" })).toHaveValue("user");
        await expect(app.page.getByRole("combobox", { name: "When to ask" })).toHaveValue("on-request");
        // The first task after a start, sent without opening Settings.
        await app.close();
        app = undefined;
        app = await launch(home, modelUrl);
        await startTask(app.page, { approvalPolicy: "on-request", approvalsReviewer: "user" });
      } else {
        await expect(review).toHaveCount(0);
        await app.page.getByRole("button", { name: "Back to the app" }).click();
        await startTask(app.page, { approvalPolicy: "never", approvalsReviewer: "auto_review" });
      }
    } finally {
      await app?.close();
      server.closeAllConnections();
      await new Promise<void>((resolve) => server.close(() => resolve()));
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
}
