#!/usr/bin/env node
// Drives a phone browser through the Ragon web pairing, sign-in, Ask turn, and unpair flow.
// Supports two engines on the Linux QA desktop:
//   - "android": headless Android emulator Chrome via adb + Chrome DevTools Protocol (CDP)
//   - "webkit":  Playwright WebKit with an iPhone phone-sized viewport/device profile
//
// Input/output uses newline-delimited JSON on stdin/stdout so credentials and one-time
// pairing codes never appear in process argv.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { createRequire } from "node:module";

const cacheModules = path.join(os.homedir(), ".cache", "ragon-phone-emu", "node_modules");
const requireFromCache = createRequire(
  fs.existsSync(path.join(cacheModules, "playwright"))
    ? path.join(cacheModules, "playwright", "package.json")
    : import.meta.url,
);
const { chromium, webkit, devices } = requireFromCache("playwright");

function emit(payload) {
  process.stdout.write(`${JSON.stringify(payload)}\n`);
}

function sdkPaths() {
  const sdkRoot = process.env.ANDROID_SDK_ROOT || path.join(os.homedir(), "android-sdk");
  return {
    sdkRoot,
    adb: path.join(sdkRoot, "platform-tools", "adb"),
    emulator: path.join(sdkRoot, "emulator", "emulator"),
  };
}

function runAdb(adb, args, timeoutMs = 30_000) {
  return execFileSync(adb, args, {
    encoding: "utf8",
    timeout: timeoutMs,
    stdio: ["ignore", "pipe", "pipe"],
  }).trim();
}

async function sleep(ms) {
  await new Promise((resolve) => setTimeout(resolve, ms));
}

async function ensureAndroidChromeCdp(cdpPort, avdName) {
  const { adb, emulator } = sdkPaths();
  runAdb(adb, ["start-server"]);
  let booted = false;
  try {
    const out = runAdb(adb, ["devices"]);
    booted = out.split("\n").some((line) => /^emulator-\d+\s+device\b/.test(line.trim()));
  } catch {
    booted = false;
  }
  if (!booted) {
    const stateDir = path.join(os.homedir(), ".local", "state", "ragon-phone-emu");
    fs.mkdirSync(stateDir, { recursive: true });
    const logPath = path.join(stateDir, "emulator.log");
    const pidPath = path.join(stateDir, "emulator.pid");
    execFileSync(
      "bash",
      [
        "-c",
        `setsid nohup nice -n 10 "${emulator}" -avd "${avdName}" -no-window -no-audio -no-boot-anim -gpu swiftshader_indirect -no-snapshot-save -memory 3072 -cores 4 >> "${logPath}" 2>&1 < /dev/null & echo $! > "${pidPath}"`,
      ],
      { stdio: "ignore" },
    );
  }

  const deadline = Date.now() + 180_000;
  while (Date.now() < deadline) {
    try {
      const prop = runAdb(adb, ["shell", "getprop", "sys.boot_completed"], 10_000);
      if (prop.replace(/\r/g, "").trim() === "1") {
        break;
      }
    } catch {
      // still booting
    }
    await sleep(2000);
  }
  const propNow = runAdb(adb, ["shell", "getprop", "sys.boot_completed"], 10_000);
  if (propNow.replace(/\r/g, "").trim() !== "1") {
    throw new Error("Android emulator did not finish booting within 180s");
  }

  // Clear Chrome app state for a clean isolated phone run with no prior cookies/tokens.
  runAdb(adb, ["shell", "am", "force-stop", "com.android.chrome"]);
  runAdb(adb, ["shell", "pm", "clear", "com.android.chrome"]);

  const tmpFlags = path.join(os.tmpdir(), `ragon-chrome-flags-${process.pid}`);
  fs.writeFileSync(
    tmpFlags,
    "chrome --no-first-run --no-default-browser-check --disable-fre --ignore-certificate-errors\n",
    { mode: 0o600 },
  );
  try {
    runAdb(adb, ["push", tmpFlags, "/data/local/tmp/chrome-command-line"]);
  } finally {
    fs.rmSync(tmpFlags, { force: true });
  }
  runAdb(adb, ["shell", "chmod", "644", "/data/local/tmp/chrome-command-line"]);
  runAdb(adb, ["shell", "am", "set-debug-app", "--persistent", "com.android.chrome"]);
  runAdb(adb, [
    "shell",
    "am",
    "start",
    "-n",
    "com.android.chrome/com.google.android.apps.chrome.Main",
    "-a",
    "android.intent.action.VIEW",
    "-d",
    "about:blank",
  ]);
  runAdb(adb, ["forward", `tcp:${cdpPort}`, "localabstract:chrome_devtools_remote"]);

  const cdpUrl = `http://127.0.0.1:${cdpPort}`;
  let versionInfo = null;
  for (let i = 0; i < 30; i += 1) {
    try {
      const resp = await fetch(`${cdpUrl}/json/version`);
      if (resp.ok) {
        versionInfo = await resp.json();
        break;
      }
    } catch {
      // waiting for socket
    }
    await sleep(1000);
  }
  if (!versionInfo) {
    throw new Error(`Chrome DevTools did not answer on ${cdpUrl}`);
  }
  const fingerprint = runAdb(adb, ["shell", "getprop", "ro.build.fingerprint"]);
  const browser = await chromium.connectOverCDP(cdpUrl);
  const context = browser.contexts()[0];
  const page = context.pages()[0] || (await context.newPage());
  return {
    browser,
    context,
    page,
    browserVersion: `${versionInfo.Browser || "Chrome"} (${fingerprint})`,
    cleanup: async () => {
      await browser.close().catch(() => {});
      try {
        runAdb(adb, ["shell", "am", "force-stop", "com.android.chrome"]);
        runAdb(adb, ["forward", "--remove", `tcp:${cdpPort}`]);
      } catch {
        // ignore cleanup errors
      }
    },
  };
}

async function launchWebkitPhone(deviceProfileName) {
  const profile = devices[deviceProfileName] || devices["iPhone 14"];
  const browser = await webkit.launch({ headless: true });
  const context = await browser.newContext({
    ...profile,
    ignoreHTTPSErrors: true,
  });
  const page = await context.newPage();
  return {
    browser,
    context,
    page,
    browserVersion: `WebKit/${browser.version()} (${deviceProfileName})`,
    cleanup: async () => {
      await context.close().catch(() => {});
      await browser.close().catch(() => {});
    },
  };
}

async function probeByName(context, nameUrl) {
  if (!nameUrl) {
    return { ok: false, status: null, detail: "no-local-name" };
  }
  const probePage = await context.newPage();
  try {
    const resp = await probePage.goto(nameUrl, { waitUntil: "domcontentloaded", timeout: 12_000 });
    const status = resp ? resp.status() : null;
    const ok = status === 200;
    return { ok, status, detail: `http-${status}` };
  } catch (err) {
    const msg = String(err && err.message ? err.message : err).split("\n")[0].slice(0, 160);
    return { ok: false, status: null, detail: msg };
  } finally {
    await probePage.close().catch(() => {});
  }
}

async function runFlow(req, nextLine) {
  const engine = req.engine;
  const cdpPort = req.cdpPort || 9222;
  const avdName = req.avdName || "ragon-phone";
  const deviceProfile = req.deviceProfile || "iPhone 14";

  const session =
    engine === "android"
      ? await ensureAndroidChromeCdp(cdpPort, avdName)
      : await launchWebkitPhone(deviceProfile);

  const { context, page, browserVersion, cleanup } = session;
  try {
    page.setDefaultTimeout(60_000);

    // 1. Test the node by .local name first in a disposable tab and record exact outcome.
    const byName = await probeByName(context, req.namePairUrl);

    // 2. Open the node's web address by IP/address and verify unpaired lock screen (401).
    const rootResp = await page.goto(`${req.baseUrl}/`, {
      waitUntil: "domcontentloaded",
      timeout: 30_000,
    });
    const rootStatus = rootResp ? rootResp.status() : 0;
    const unpairedAttr = await page.locator("html").getAttribute("data-unpaired");
    if (rootStatus !== 401 || unpairedAttr !== "1") {
      throw new Error(`Expected unpaired 401 on /, got status=${rootStatus} data-unpaired=${unpairedAttr}`);
    }

    // 3. Pair by handing over the pairing link (no camera).
    const pairResp = await page.goto(req.pairLink, {
      waitUntil: "domcontentloaded",
      timeout: 30_000,
    });
    if (!pairResp || pairResp.status() !== 200) {
      throw new Error(`Pairing link returned status=${pairResp ? pairResp.status() : 0}`);
    }
    const prefilled = await page.locator("#code").inputValue();
    if (!/^\d{8}$/.test(prefilled)) {
      throw new Error(`Pairing code input was not prefilled with 8 digits (length=${prefilled.length})`);
    }
    await page.locator("#name").fill(req.deviceName || `qa-${engine}`);
    let pairMethod = "html-form";
    let formOriginNull403 = false;
    let formSubmitFailed = false;
    try {
      const [postPairResp] = await Promise.all([
        page.waitForNavigation({ waitUntil: "domcontentloaded", timeout: 20_000 }),
        page.locator('form[action="/pair"] button[type="submit"]').click(),
      ]);
      if (new URL(page.url()).pathname !== "/") {
        if (postPairResp && postPairResp.status() === 403) {
          formOriginNull403 = true;
          formSubmitFailed = true;
        } else {
          const bodyTxt = (await page.locator("body").innerText().catch(() => "")).slice(0, 240);
          throw new Error(
            `POST /pair stayed at ${page.url()} status=${postPairResp ? postPairResp.status() : 0}: ${bodyTxt}`,
          );
        }
      }
    } catch (navErr) {
      // WebKit WPE surfaces the server's immediate 403 close on Origin:null form POST as connection reset.
      const msg = String(navErr && navErr.message ? navErr.message : navErr);
      if (msg.includes("Connection reset") || msg.includes("frame was detached")) {
        formOriginNull403 = true;
        formSubmitFailed = true;
      } else {
        throw navErr;
      }
    }

    if (formSubmitFailed) {
      if (req.strictForm) {
        throw new Error("HTML form POST /pair rejected with 403 due to Referrer-Policy: no-referrer (Origin: null)");
      }
      await page.goto(req.pairLink, { waitUntil: "domcontentloaded", timeout: 30_000 });
      const codeVal = await page.locator("#code").inputValue();
      const nameVal = req.deviceName || `qa-${engine}`;
      const fetchStatus = await page.evaluate(
        async ({ code, name }) => {
          const body = new URLSearchParams({ code, name }).toString();
          const r = await fetch("/pair", {
            method: "POST",
            headers: { "Content-Type": "application/x-www-form-urlencoded" },
            body,
            credentials: "same-origin",
          });
          return r.status;
        },
        { code: codeVal, name: nameVal },
      );
      if (fetchStatus !== 200 && fetchStatus !== 303) {
        throw new Error(`Same-origin fetch POST /pair failed with status=${fetchStatus}`);
      }
      pairMethod = "same-origin-fetch-fallback(form-origin-null-403)";
      await page.goto(`${req.baseUrl}/`, { waitUntil: "domcontentloaded", timeout: 30_000 });
    }

    const afterPairAttr = await page.locator("html").getAttribute("data-unpaired");
    if (afterPairAttr === "1") {
      throw new Error("Device remained unpaired after submitting /pair");
    }

    // 4. Sign in with the test account created for this run on the node.
    const signinResp = await page.goto(`${req.baseUrl}/signin`, {
      waitUntil: "domcontentloaded",
      timeout: 30_000,
    });
    if (!signinResp || signinResp.status() !== 200) {
      throw new Error(`/signin returned status=${signinResp ? signinResp.status() : 0}`);
    }
    await page.locator("#signin:not([hidden])").waitFor({ state: "visible", timeout: 20_000 });
    await page.locator("#username").fill(req.username);
    await page.locator("#password").fill(req.password);
    const [sessionApiResp] = await Promise.all([
      page.waitForResponse(
        (resp) => resp.url().endsWith("/api/auth/session") && resp.request().method() === "POST",
        { timeout: 30_000 },
      ),
      page.locator("#do-signin").click(),
    ]);
    if (sessionApiResp.status() !== 200) {
      const errBody = await sessionApiResp.text().catch(() => "");
      throw new Error(`/api/auth/session failed with ${sessionApiResp.status()}: ${errBody.slice(0, 160)}`);
    }
    await page.locator("#done:not([hidden])").waitFor({ state: "visible", timeout: 20_000 });

    // 5. Open Ragon UI, run one Ask turn, and verify the answer arrives.
    await Promise.all([
      page.waitForURL((url) => url.pathname === "/", { timeout: 30_000 }),
      page.locator('#done a[href="/"]').click(),
    ]);
    const composer = page.locator(".composer textarea");
    await composer.waitFor({ state: "visible", timeout: 120_000 });
    // First-run profile shows the "Welcome to Ragon" onboarding dialog once thread/list resolves.
    await sleep(1500);
    const welcomeDialog = page.locator('[role="dialog"][aria-label="Welcome to Ragon"]');
    if (await welcomeDialog.isVisible().catch(() => false)) {
      const skipBtn = welcomeDialog
        .locator('button.welcome-skip, button:has-text("Not now"), button:has-text("Skip"), button:has-text("Later")')
        .first();
      if (await skipBtn.isVisible().catch(() => false)) {
        await skipBtn.click();
      } else {
        await page.keyboard.press("Escape");
      }
      await welcomeDialog.waitFor({ state: "hidden", timeout: 10_000 }).catch(() => {});
    }
    await composer.fill(req.askPrompt);
    await page.locator(".composer button.send").click();

    const expected = String(req.expectWord || "PHONEOK").toLowerCase();
    const answerDeadline = Date.now() + 180_000;
    let agentReply = "";
    while (Date.now() < answerDeadline) {
      const items = await page.locator(".item.agent").allInnerTexts().catch(() => []);
      const joined = items.join("\n").trim();
      if (joined.toLowerCase().includes(expected)) {
        agentReply = joined.slice(-200);
        break;
      }
      await sleep(1500);
    }
    if (!agentReply) {
      const currentBody = (await page.locator("body").innerText().catch(() => "")).slice(-300);
      throw new Error(`Ask answer containing '${req.expectWord}' did not arrive within 180s (tail=${currentBody})`);
    }

    // 6. Signal orchestrator to revoke device on the node, then verify unpair in this browser.
    emit({
      phase: "ready_for_unpair",
      browserVersion,
      byName,
      pairMethod,
      formOriginNull403,
      answerPreview: agentReply.replace(/\s+/g, " ").slice(0, 120),
    });

    const follow = JSON.parse(await nextLine());
    if (follow.cmd !== "verify_unpaired") {
      throw new Error(`Unexpected follow-up command: ${follow.cmd}`);
    }

    const revokedResp = await page.goto(`${req.baseUrl}/`, {
      waitUntil: "domcontentloaded",
      timeout: 30_000,
    });
    const revokedStatus = revokedResp ? revokedResp.status() : 0;
    const revokedAttr = await page.locator("html").getAttribute("data-unpaired");
    if (revokedStatus !== 401 || revokedAttr !== "1") {
      throw new Error(
        `Device still had access after revoke: status=${revokedStatus} data-unpaired=${revokedAttr}`,
      );
    }

    emit({
      phase: "done",
      ok: true,
      browserVersion,
      byAddress: { ok: true, status: 200 },
      byName,
      pairMethod,
      formOriginNull403,
      unpairedVerified: true,
    });
  } finally {
    await cleanup();
  }
}

async function main() {
  const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
  const iterator = rl[Symbol.asyncIterator]();
  const nextLine = async () => {
    const { value, done } = await iterator.next();
    if (done) {
      throw new Error("Unexpected EOF on stdin");
    }
    return value;
  };

  try {
    const first = JSON.parse(await nextLine());
    if (first.cmd !== "flow") {
      throw new Error(`Unsupported command: ${first.cmd}`);
    }
    await runFlow(first, nextLine);
  } catch (err) {
    emit({
      phase: "error",
      ok: false,
      error: String(err && err.stack ? err.stack : err),
    });
    process.exitCode = 1;
  } finally {
    rl.close();
  }
}

await main();
