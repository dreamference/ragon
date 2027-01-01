// Tracker #6908: on a machine that keeps two versions the icon still names the app of the set-up. Started there,
// the PACKAGED app asks the real `ragon-rescue` at its fixed path, starts the installed version and ends, and
// the window that opens is the installed version's. Nothing of it is a stand-in, so the record and the program
// must be where the set-up puts them, owned by root: runs/6908.sh makes both in a private file tree.
//   RAGON_PACKAGED_START_APP=<the old path's Ragon> RAGON_PACKAGED_START_ACTIVE=<the installed version's Ragon>
//   npm run e2e -- packaged-start
import { chromium, expect, test, type Browser } from "@playwright/test";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { appVersionLine, appWindow, stopApp } from "./debug-port";
import { homeEnv } from "./node-bin";
import { appEnv, welcomed } from "./real-app-session";
import { startStub } from "./real-stub";

const old = process.env.RAGON_PACKAGED_START_APP ?? "";
const active = process.env.RAGON_PACKAGED_START_ACTIVE ?? "";
test.skip(process.platform !== "linux" || !old || !active, "needs RAGON_PACKAGED_START_APP and RAGON_PACKAGED_START_ACTIVE on Linux");

test("the packaged app at the old path starts the installed version in its place", async () => {
  test.setTimeout(240_000);
  expect(appVersionLine(old)).not.toBe(appVersionLine(active));
  const stub = await startStub("pong");
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-packaged-start-"));
  welcomed(home);
  const args = ["--remote-debugging-port=0", ...(process.env.RAGON_E2E_APP_ARGS ?? "").split(/\s+/).filter(Boolean)];
  const child = spawn(old, args, {
    env: {
      ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), XDG_CONFIG_HOME: path.join(home, ".config"),
      LANG: "en_US.UTF-8", LANGUAGE: "en", ...appEnv(stub.url),
    },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let said = "";
  child.stderr.on("data", (chunk: Buffer) => { said += chunk.toString("utf8"); });
  let browser = null as Browser | null;
  let running = 0;
  try {
    // The installed version goes on by itself: the one that was started is over, with no error.
    await expect.poll(() => child.exitCode ?? child.signalCode, { message: "the app at the old path ends", timeout: 60_000 })
      .not.toBeNull();
    expect(child.exitCode, said).toBe(0);
    await expect(async () => {
      for (const [, endpoint] of said.matchAll(/DevTools listening on (ws:\/\/\S+)/g)) {
        browser = await chromium.connectOverCDP(endpoint, { timeout: 5_000 }).catch(() => null);
        if (browser) return;
      }
      throw new Error(`no app answers; it said:\n${said}`);
    }).toPass({ timeout: 60_000 });
    const session = await browser!.newBrowserCDPSession();
    const { processInfo } = await session.send("SystemInfo.getProcessInfo");
    running = processInfo.find((each) => each.type === "browser")!.id;
    expect(running).not.toBe(child.pid);
    expect(fs.readlinkSync(`/proc/${running}/exe`)).toBe(active);
    const page = await appWindow(browser!, 90_000);
    await expect(page.locator(".composer textarea")).toBeVisible({ timeout: 90_000 });
  } finally {
    if (running) process.kill(running, "SIGTERM");
    await stopApp(child);
    await browser?.close().catch(() => undefined);
    await stub.close();
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  }
});
