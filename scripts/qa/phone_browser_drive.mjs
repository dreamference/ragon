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

async function launchOwnerBrowser(engine) {
  const browserType = engine === "webkit" ? webkit : chromium;
  const browser = await browserType.launch({ headless: true });
  const context = await browser.newContext({ ignoreHTTPSErrors: true });
  const page = await context.newPage();
  page.setDefaultTimeout(60_000);
  return {
    browser,
    context,
    page,
    cleanup: async () => {
      await context.close().catch(() => {});
      await browser.close().catch(() => {});
    },
  };
}

async function submitDevicesForm(ownerPage, actionPath) {
  const [postResp] = await Promise.all([
    ownerPage.waitForResponse(
      (resp) => new URL(resp.url()).pathname === actionPath && resp.request().method() === "POST",
      { timeout: 20_000 },
    ),
    ownerPage.locator(`form[action="${actionPath}"] button[type="submit"]`).first().click(),
  ]);
  const postHeaders = await postResp
    .request()
    .allHeaders()
    .catch(() => postResp.request().headers());
  const postOrigin = postHeaders["origin"] || "";
  if (postResp.status() !== 200 && postResp.status() !== 303) {
    const bodyTxt = (await postResp.text().catch(() => "")).slice(0, 240);
    throw new Error(
      `Real form POST ${actionPath} failed with status=${postResp.status()} origin=${JSON.stringify(postOrigin)}: ${bodyTxt}`,
    );
  }
  if (!postOrigin || postOrigin === "null") {
    throw new Error(
      `Expected concrete same-origin Origin on POST ${actionPath}, got origin=${JSON.stringify(postOrigin)}`,
    );
  }
  return postResp;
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
  let ownerSession = null;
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

    // 2b. If an owner login URL was staged (`ragon web open --print-url`), sign an isolated owner
    // browser into /devices, verify Referrer-Policy: no-referrer, and submit the real
    // /devices/phone and /devices/pair forms via /devices.js (no native Origin:null 403).
    let effectivePairLink = req.pairLink;
    let devicesMethod = "cli";
    if (req.ownerLoginUrl) {
      ownerSession = await launchOwnerBrowser(engine);
      const loginResp = await ownerSession.page.goto(req.ownerLoginUrl, {
        waitUntil: "domcontentloaded",
        timeout: 30_000,
      });
      if (!loginResp || loginResp.status() !== 200) {
        throw new Error(`Owner /login returned status=${loginResp ? loginResp.status() : 0}`);
      }
      const devicesResp = await ownerSession.page.goto(`${req.baseUrl}/devices`, {
        waitUntil: "domcontentloaded",
        timeout: 30_000,
      });
      if (!devicesResp || devicesResp.status() !== 200) {
        throw new Error(`GET /devices returned status=${devicesResp ? devicesResp.status() : 0}`);
      }
      const devicesHeaders = await devicesResp.allHeaders();
      if (devicesHeaders["referrer-policy"] !== "no-referrer") {
        throw new Error(
          `Expected Referrer-Policy: no-referrer on GET /devices, got ${devicesHeaders["referrer-policy"] || "(absent)"}`,
        );
      }
      if ((await ownerSession.page.locator('form[action="/devices/phone"] button[type="submit"]').count()) > 0) {
        await submitDevicesForm(ownerSession.page, "/devices/phone");
        await ownerSession.page.locator(".qr svg").first().waitFor({ state: "visible", timeout: 20_000 });
      }
      await submitDevicesForm(ownerSession.page, "/devices/pair");
      await ownerSession.page.locator("p.code").waitFor({ state: "visible", timeout: 20_000 });
      const mintedDigits = ((await ownerSession.page.locator("p.code").textContent()) || "").replace(/\D/g, "");
      if (!/^\d{8}$/.test(mintedDigits)) {
        throw new Error(`/devices/pair did not render an 8-digit pairing code (got length=${mintedDigits.length})`);
      }
      effectivePairLink = `${req.baseUrl}/pair?code=${mintedDigits}`;
      devicesMethod = "real-form-submit(/devices.js)";
    }

    // 3. Pair through the real /pair form (no injected fetch fallback): verify Referrer-Policy:
    // no-referrer stays enforced on GET /pair, verify typing and submitting the real form sends a
    // concrete same-origin Origin header via /pair.js, pairs the device, and unlocks /.
    const pairResp = await page.goto(effectivePairLink, {
      waitUntil: "domcontentloaded",
      timeout: 30_000,
    });
    if (!pairResp || pairResp.status() !== 200) {
      throw new Error(`Pairing link returned status=${pairResp ? pairResp.status() : 0}`);
    }
    const pairHeaders = await pairResp.allHeaders();
    if (pairHeaders["referrer-policy"] !== "no-referrer") {
      throw new Error(
        `Expected Referrer-Policy: no-referrer on GET /pair, got ${pairHeaders["referrer-policy"] || "(absent)"}`,
      );
    }
    const prefilled = await page.locator("#code").inputValue();
    if (!/^\d{8}$/.test(prefilled)) {
      throw new Error(`Pairing code input was not prefilled with 8 digits (length=${prefilled.length})`);
    }
    // Also exercise opening bare /pair without ?code= and typing the 8-digit code into the real form.
    const barePairResp = await page.goto(`${req.baseUrl}/pair`, {
      waitUntil: "domcontentloaded",
      timeout: 30_000,
    });
    if (!barePairResp || barePairResp.status() !== 200) {
      throw new Error(`GET /pair returned status=${barePairResp ? barePairResp.status() : 0}`);
    }
    await page.locator("#code").fill(prefilled);
    await page.locator("#name").fill(req.deviceName || `qa-${engine}`);

    const navToRoot = page.waitForURL((url) => url.pathname === "/", { timeout: 20_000 });
    navToRoot.catch(() => {});
    const [postPairResp] = await Promise.all([
      page.waitForResponse(
        (resp) => new URL(resp.url()).pathname === "/pair" && resp.request().method() === "POST",
        { timeout: 20_000 },
      ),
      page.locator('form[action="/pair"] button[type="submit"]').click(),
    ]);
    const postHeaders = await postPairResp
      .request()
      .allHeaders()
      .catch(() => postPairResp.request().headers());
    const postOrigin = postHeaders["origin"] || "";
    const formOriginNull403 = postPairResp.status() === 403 && postOrigin === "null";
    if (postPairResp.status() !== 303 && postPairResp.status() !== 200) {
      const bodyTxt = (await postPairResp.text().catch(() => "")).slice(0, 240);
      throw new Error(
        `Real form POST /pair failed with status=${postPairResp.status()} origin=${JSON.stringify(postOrigin)}: ${bodyTxt}`,
      );
    }
    if (!postOrigin || postOrigin === "null") {
      throw new Error(
        `Expected concrete same-origin Origin on POST /pair, got origin=${JSON.stringify(postOrigin)}`,
      );
    }
    await navToRoot;
    await page.waitForLoadState("domcontentloaded");
    const pairMethod = "real-form-submit(/pair.js)";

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
    // login.js (ragon-rs/web/static) POSTs the credentials to /api/admin/v1/access/logins, then, in
    // app-session mode, the tokens to /api/admin/v1/access/session; "#done" shows when both succeed.
    const [sessionApiResp] = await Promise.all([
      page.waitForResponse(
        (resp) =>
          resp.url().endsWith("/api/admin/v1/access/logins") && resp.request().method() === "POST",
        { timeout: 30_000 },
      ),
      page.locator("#do-signin").click(),
    ]);
    if (sessionApiResp.status() !== 200) {
      const errBody = await sessionApiResp.text().catch(() => "");
      throw new Error(`/api/admin/v1/access/logins failed with ${sessionApiResp.status()}: ${errBody.slice(0, 160)}`);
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

    // 6. Exercise /devices/scope and /devices/revoke in the real owner browser when staged,
    // then signal the orchestrator and verify unpair in the phone browser.
    let devicesRevokedInBrowser = 0;
    if (ownerSession) {
      const manageResp = await ownerSession.page.goto(`${req.baseUrl}/devices`, {
        waitUntil: "domcontentloaded",
        timeout: 30_000,
      });
      if (!manageResp || manageResp.status() !== 200) {
        throw new Error(`Reload GET /devices returned status=${manageResp ? manageResp.status() : 0}`);
      }
      await submitDevicesForm(ownerSession.page, "/devices/scope");
      await ownerSession.page
        .locator('form[action="/devices/scope"] input[name="scope"][value="control"]')
        .waitFor({ state: "attached", timeout: 20_000 });
      await submitDevicesForm(ownerSession.page, "/devices/revoke");
      await ownerSession.page
        .locator("main")
        .filter({ hasText: "None yet." })
        .waitFor({ state: "visible", timeout: 20_000 });
      devicesRevokedInBrowser = 1;
      await ownerSession.cleanup();
      ownerSession = null;
    }

    emit({
      phase: "ready_for_unpair",
      browserVersion,
      byName,
      pairMethod,
      devicesMethod,
      devicesRevokedInBrowser,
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
      devicesMethod,
      devicesRevokedInBrowser,
      formOriginNull403,
      unpairedVerified: true,
    });
  } finally {
    if (ownerSession) {
      await ownerSession.cleanup();
    }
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
