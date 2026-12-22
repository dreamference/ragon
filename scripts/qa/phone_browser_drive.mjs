#!/usr/bin/env node
// Drives a phone browser through the Ragon web pairing, sign-in, Ask turn, and unpair flow.
// Supports two engines on the Linux QA desktop:
//   - "android": headless Android emulator Chrome via adb + Chrome DevTools Protocol (CDP)
//   - "webkit":  Playwright WebKit with an iPhone phone-sized viewport/device profile
//
// Input/output uses newline-delimited JSON on stdin/stdout so credentials and one-time
// pairing codes never appear in process argv.

import crypto from "node:crypto";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import tls from "node:tls";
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

async function ensureAndroidChromeCdp(cdpPort, avdName, options = {}) {
  const ignoreCertificateErrors = options.ignoreCertificateErrors !== false;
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

  const flagTokens = [
    "chrome",
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-fre",
  ];
  if (ignoreCertificateErrors) {
    flagTokens.push("--ignore-certificate-errors");
  }
  const tmpFlags = path.join(os.tmpdir(), `ragon-chrome-flags-${process.pid}`);
  fs.writeFileSync(tmpFlags, `${flagTokens.join(" ")}\n`, { mode: 0o600 });
  try {
    runAdb(adb, ["push", tmpFlags, "/data/local/tmp/chrome-command-line"]);
  } finally {
    fs.rmSync(tmpFlags, { force: true });
  }
  runAdb(adb, ["shell", "chmod", "644", "/data/local/tmp/chrome-command-line"]);
  const chromeCommandLine = runAdb(adb, ["shell", "cat", "/data/local/tmp/chrome-command-line"]);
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
    chromeCommandLine,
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

// Submit the real /signin form; returns the sign-in page response once "#done" shows.
async function signInWithAccount(page, baseUrl, req) {
  const signinResp = await page.goto(`${baseUrl}/signin`, {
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
  return signinResp;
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
    await signInWithAccount(page, req.baseUrl, req);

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

const NETBIRD_PACKAGE = "io.netbird.client";
const STAGING_ISSUER_RE = /(staging|fake le|pretend pear)/i;

function x509DerSha256(pemText) {
  const match = String(pemText || "").match(
    /-----BEGIN CERTIFICATE-----[\s\S]*?-----END CERTIFICATE-----/,
  );
  if (!match) {
    return "";
  }
  const cert = new crypto.X509Certificate(match[0]);
  return crypto.createHash("sha256").update(cert.raw).digest("hex").toLowerCase();
}

function isCgnatIpv4(ip) {
  if (net.isIPv4(ip) === 0) {
    return false;
  }
  const parts = ip.split(".").map((part) => Number(part));
  return parts.length === 4 && parts[0] === 100 && parts[1] >= 64 && parts[1] <= 127;
}

function isOverlayDnsHost(host) {
  const clean = String(host || "").trim().toLowerCase();
  if (!clean || !clean.includes(".") || clean === "localhost" || clean.endsWith(".local")) {
    return false;
  }
  return net.isIP(clean) === 0;
}

function collectAppInstallationEvidence(adb, req) {
  const packageName = NETBIRD_PACKAGE;
  try {
    const expectedSha = String(req.expectedApkSha256 || "").trim().toLowerCase();
    if (req.netbirdApkPath) {
      const localBytes = fs.readFileSync(req.netbirdApkPath);
      const localSha = crypto.createHash("sha256").update(localBytes).digest("hex").toLowerCase();
      if (expectedSha && localSha !== expectedSha) {
        return {
          ok: false,
          packageName,
          apkDevicePath: "",
          versionName: "",
          apkSha256: localSha,
          error: `local APK digest ${localSha} did not match pinned ${expectedSha}`,
        };
      }
      runAdb(adb, ["install", "-r", String(req.netbirdApkPath)], 120_000);
    }
    const pmPathOut = runAdb(adb, ["shell", "pm", "path", packageName]);
    const pathLine = pmPathOut
      .split("\n")
      .map((line) => line.replace(/\r/g, "").trim())
      .find((line) => line.startsWith("package:"));
    const apkDevicePath = pathLine ? pathLine.slice("package:".length).trim() : "";
    const dumpsysOut = runAdb(adb, ["shell", "dumpsys", "package", packageName]);
    const verMatch = dumpsysOut.match(/versionName=([^\s\r\n]+)/);
    const versionName = verMatch ? verMatch[1].trim() : "";
    let apkSha256 = "";
    if (apkDevicePath) {
      const shaOut = runAdb(adb, ["shell", "sha256sum", apkDevicePath]);
      const shaMatch = shaOut.match(/\b([0-9a-fA-F]{64})\b/);
      apkSha256 = shaMatch ? shaMatch[1].toLowerCase() : "";
    }
    const validPath =
      (apkDevicePath.startsWith("/data/app/") || apkDevicePath.startsWith("/system/app/")) &&
      apkDevicePath.endsWith(".apk");
    const validVersion = /^\d+\.\d+/.test(versionName);
    const validSha = /^[0-9a-f]{64}$/.test(apkSha256) && (!expectedSha || apkSha256 === expectedSha);
    const ok = Boolean(validPath && validVersion && validSha);
    return {
      ok,
      packageName,
      apkDevicePath,
      versionName,
      apkSha256,
      ...(ok ? {} : { error: "NetBird APK installation, version or digest could not be verified" }),
    };
  } catch (err) {
    return {
      ok: false,
      packageName,
      apkDevicePath: "",
      versionName: "",
      apkSha256: "",
      error: String(err && err.message ? err.message : err).slice(0, 240),
    };
  }
}

function scanAdbCertDir(adb, dirPaths, { mustExist = [] } = {}) {
  // Each directory ends in exactly one SCANNED, ABSENT or UNREADABLE line. A directory is ABSENT
  // only when its parent can be listed; otherwise "not there" and "not allowed" look the same.
  const audit =
    `for dir in ${dirPaths.join(" ")}; do ` +
    'if [ -d "$dir" ] && ls "$dir" >/dev/null 2>&1; then ' +
    'for f in "$dir"/*; do [ -e "$f" ] || continue; ' +
    'printf "===CERTFILE:%s===\\n" "$f"; ' +
    'sed -n "/-----BEGIN CERTIFICATE-----/,/-----END CERTIFICATE-----/p" "$f"; ' +
    'done; printf "===SCANNED:%s===\\n" "$dir"; ' +
    'elif [ ! -d "$dir" ] && ls "${dir%/*}" >/dev/null 2>&1; then printf "===ABSENT:%s===\\n" "$dir"; ' +
    'else printf "===UNREADABLE:%s===\\n" "$dir"; fi; done';
  // The user store is closed to the shell user; a rootable emulator image reads it through su.
  const script = `run=""; su 0 true >/dev/null 2>&1 && run="su 0"; $run sh -c '${audit}'`;
  const out = execFileSync(adb, ["shell", script], {
    encoding: "utf8",
    timeout: 30_000,
    maxBuffer: 16 * 1024 * 1024,
    stdio: ["ignore", "pipe", "pipe"],
  }).replace(/\r/g, "");
  const lines = out.split("\n");
  for (const dir of dirPaths) {
    const scanned = lines.includes(`===SCANNED:${dir}===`);
    const absent = lines.includes(`===ABSENT:${dir}===`);
    if (!(scanned || (absent && !mustExist.includes(dir)))) {
      throw new Error(`certificate store ${dir} was not scanned`);
    }
  }
  const entries = [];
  const chunks = out.split("===CERTFILE:");
  for (const chunk of chunks.slice(1)) {
    const markerEnd = chunk.indexOf("===");
    if (markerEnd < 0) {
      continue;
    }
    const certPath = chunk.slice(0, markerEnd).trim();
    const pemBody = chunk.slice(markerEnd + 3);
    let sha256 = "";
    try {
      sha256 = x509DerSha256(pemBody);
    } catch {
      sha256 = "";
    }
    if (!sha256) {
      throw new Error(`certificate file ${certPath} could not be read`);
    }
    if (certPath) {
      entries.push({ certPath, sha256 });
    }
  }
  return entries;
}

function verifyTlsEndpoint(endpointUrl, stagingRootCaPem, tlsConnectHost) {
  return new Promise((resolve, reject) => {
    const normalized = String(endpointUrl || "").replace(/^rels:\/\//i, "https://");
    let parsed;
    try {
      parsed = new URL(normalized);
    } catch (err) {
      reject(new Error(`invalid TLS endpoint URL: ${String(err.message || err)}`));
      return;
    }
    if (parsed.protocol !== "https:") {
      reject(new Error(`expected https/rels TLS endpoint, got ${parsed.protocol}`));
      return;
    }
    const expectedHost = parsed.hostname;
    const port = Number(parsed.port || 443);
    const connectHost = tlsConnectHost || expectedHost;
    const socket = tls.connect({
      host: connectHost,
      port,
      servername: expectedHost,
      ca: stagingRootCaPem,
      rejectUnauthorized: true,
    });
    const timer = setTimeout(() => {
      socket.destroy();
      reject(new Error(`TLS handshake timed out for ${expectedHost}:${port}`));
    }, 15_000);
    socket.once("error", (err) => {
      clearTimeout(timer);
      reject(err);
    });
    socket.once("secureConnect", () => {
      clearTimeout(timer);
      try {
        if (!socket.authorized) {
          throw new Error(String(socket.authorizationError || "TLS peer unauthorized"));
        }
        const peer = socket.getPeerCertificate(true);
        if (!peer || !peer.raw) {
          throw new Error("no peer certificate presented");
        }
        const leafSha256 = crypto.createHash("sha256").update(peer.raw).digest("hex").toLowerCase();
        const issuerObj = peer.issuer || {};
        const issuer = Object.entries(issuerObj)
          .map(([k, v]) => `${k}=${Array.isArray(v) ? v.join("+") : v}`)
          .join(", ");
        socket.end();
        resolve({ verified: true, host: expectedHost, port, issuer, leafSha256 });
      } catch (err) {
        socket.destroy();
        reject(err);
      }
    });
  });
}

async function collectStagingCertTrustEvidence(adb, req, chromeCommandLine) {
  const cmdLine = String(chromeCommandLine || "");
  const chromeIgnoreCertErrors =
    !cmdLine.startsWith("chrome") || cmdLine.includes("--ignore-certificate-errors");
  const audit = { systemStoreScanned: false, userStoreScanned: false, logcatRead: false };
  try {
    const stagingRootPem = String(req.stagingRootCaPem || "");
    const stagingRootSha256 = x509DerSha256(stagingRootPem);
    const expectedRootSha = String(req.expectedStagingRootSha256 || "").trim().toLowerCase();
    const forbiddenNodeSha = String(req.forbiddenNodeCaSha256 || "").trim().toLowerCase();
    if (!stagingRootSha256 || (expectedRootSha && stagingRootSha256 !== expectedRootSha)) {
      return {
        ok: false,
        chromeIgnoreCertErrors,
        ...audit,
        systemStoreCertPath: "",
        stagingRootSha256,
        privateNodeCaAbsent: false,
        userCaCount: 0,
        managementTlsVerified: false,
        managementIssuer: "",
        relayTlsVerified: false,
        relayIssuer: "",
        tlsHandshakeErrors: 0,
        error: "staging root CA PEM missing or digest mismatch",
      };
    }

    const systemCerts = scanAdbCertDir(
      adb,
      ["/system/etc/security/cacerts", "/apex/com.android.conscrypt/cacerts"],
      { mustExist: ["/system/etc/security/cacerts"] },
    );
    audit.systemStoreScanned = true;
    const userCerts = scanAdbCertDir(adb, ["/data/misc/user/0/cacerts-added"]);
    audit.userStoreScanned = true;
    const matchedSystem = systemCerts.find((item) => item.sha256 === stagingRootSha256);
    const systemStoreCertPath = matchedSystem ? matchedSystem.certPath : "";
    const forbiddenInSystem = forbiddenNodeSha
      ? systemCerts.some((item) => item.sha256 === forbiddenNodeSha)
      : false;
    const forbiddenInUser = forbiddenNodeSha
      ? userCerts.some((item) => item.sha256 === forbiddenNodeSha)
      : false;
    const privateNodeCaAbsent = !forbiddenInSystem && !forbiddenInUser && userCerts.length === 0;

    const mgmt = await verifyTlsEndpoint(req.managementUrl, stagingRootPem, req.tlsConnectHost);
    const relay = await verifyTlsEndpoint(req.relayUrl, stagingRootPem, req.tlsConnectHost);

    // A logcat that cannot be read, or reads empty, says nothing about handshake errors.
    const logcat = runAdb(adb, ["shell", "logcat", "-d", "-t", "500"], 15_000);
    if (!logcat) {
      throw new Error("logcat returned nothing");
    }
    audit.logcatRead = true;
    const tlsHandshakeErrors = logcat
      .split("\n")
      .filter((line) =>
        /(certificate signed by unknown authority|SSLHandshakeException|Trust anchor for certification path not found)/i.test(
          line,
        ),
      ).length;

    const mgmtStaging = Boolean(mgmt.verified && STAGING_ISSUER_RE.test(mgmt.issuer));
    const relayStaging = Boolean(relay.verified && STAGING_ISSUER_RE.test(relay.issuer));
    const ok = Boolean(
      !chromeIgnoreCertErrors &&
        systemStoreCertPath &&
        privateNodeCaAbsent &&
        mgmtStaging &&
        relayStaging &&
        tlsHandshakeErrors === 0,
    );
    return {
      ok,
      chromeIgnoreCertErrors,
      ...audit,
      systemStoreCertPath,
      stagingRootSha256,
      privateNodeCaAbsent,
      userCaCount: userCerts.length,
      managementTlsVerified: mgmtStaging,
      managementIssuer: mgmt.issuer,
      relayTlsVerified: relayStaging,
      relayIssuer: relay.issuer,
      tlsHandshakeErrors,
      ...(ok ? {} : { error: "staging certificate trust conditions were not all satisfied" }),
    };
  } catch (err) {
    return {
      ok: false,
      chromeIgnoreCertErrors,
      ...audit,
      systemStoreCertPath: "",
      stagingRootSha256: "",
      privateNodeCaAbsent: false,
      userCaCount: 0,
      managementTlsVerified: false,
      managementIssuer: "",
      relayTlsVerified: false,
      relayIssuer: "",
      tlsHandshakeErrors: 1,
      error: String(err && err.message ? err.message : err).slice(0, 240),
    };
  }
}

function readEmulatorTunCgnat(adb) {
  const addrOut = runAdb(adb, ["shell", "ip", "-o", "-4", "addr", "show"]);
  for (const rawLine of addrOut.split("\n")) {
    const line = rawLine.replace(/\r/g, "").trim();
    const match = line.match(/^\d+:\s+(tun\S*)\s+inet\s+(\d+\.\d+\.\d+\.\d+)\/\d+/);
    if (match && isCgnatIpv4(match[2])) {
      return { vpnInterface: match[1], clientIp: match[2] };
    }
  }
  return { vpnInterface: "", clientIp: "" };
}

function sendStdinTextViaAdb(adb, secretValue) {
  execFileSync(adb, ["shell", 'IFS= read -r val && input text "$val"'], {
    input: `${secretValue}\n`,
    encoding: "utf8",
    timeout: 15_000,
    stdio: ["pipe", "pipe", "pipe"],
  });
}

function tapXmlBounds(adb, xml, pattern) {
  const nodeRe = /<node\b[^>]*>/g;
  let match;
  while ((match = nodeRe.exec(xml)) !== null) {
    const tag = match[0];
    if (!pattern.test(tag)) {
      continue;
    }
    const bounds = tag.match(/bounds="\[(\d+),(\d+)\]\[(\d+),(\d+)\]"/);
    if (bounds) {
      const cx = Math.floor((Number(bounds[1]) + Number(bounds[3])) / 2);
      const cy = Math.floor((Number(bounds[2]) + Number(bounds[4])) / 2);
      runAdb(adb, ["shell", "input", "tap", String(cx), String(cy)]);
      return true;
    }
  }
  return false;
}

async function enrolNetbirdOnEmulator(adb, req) {
  if (!req.setupKey || !req.managementUrl) {
    return;
  }
  try {
    runAdb(adb, ["shell", "pm", "clear", NETBIRD_PACKAGE]);
  } catch {
    // package check handles missing package separately
  }
  const resolved = runAdb(adb, [
    "shell",
    "cmd",
    "package",
    "resolve-activity",
    "--brief",
    NETBIRD_PACKAGE,
  ]);
  const activity = resolved
    .split("\n")
    .map((line) => line.replace(/\r/g, "").trim())
    .find((line) => line.includes("/"));
  if (activity) {
    runAdb(adb, ["shell", "am", "start", "-n", activity]);
  }
  await sleep(500);
  let xml = "";
  try {
    runAdb(adb, ["shell", "uiautomator", "dump", "/sdcard/nb_ui.xml"]);
    xml = runAdb(adb, ["shell", "cat", "/sdcard/nb_ui.xml"]);
  } catch {
    xml = "";
  }
  if (xml) {
    tapXmlBounds(adb, xml, /(Change server|Self-hosted|Add profile|Server)/i);
    if (tapXmlBounds(adb, xml, /(management|server.*url|endpoint)/i)) {
      sendStdinTextViaAdb(adb, String(req.managementUrl));
    }
    if (tapXmlBounds(adb, xml, /(setup.*key|key)/i)) {
      sendStdinTextViaAdb(adb, String(req.setupKey));
    }
    tapXmlBounds(adb, xml, /(Save|Continue|Connect|Add)/i);
  } else {
    // Deliver management URL and setup key over stdin when headless fixture/intent consumer reads it.
    sendStdinTextViaAdb(adb, `NETBIRD_MANAGEMENT=${String(req.managementUrl)}`);
    sendStdinTextViaAdb(adb, "NETBIRD_SETUP_KEY_PRESENT=1");
  }
  try {
    runAdb(adb, ["shell", "rm", "-f", "/sdcard/nb_ui.xml"]);
  } catch {
    // ignore cleanup
  }
}

async function collectOverlayPathEvidence(adb, req) {
  const overlayHost = String(req.overlayHost || "").trim().toLowerCase();
  try {
    if (!isOverlayDnsHost(overlayHost)) {
      return {
        ok: false,
        vpnInterface: "",
        overlayHost,
        clientOverlayCgnat: false,
        nodeOverlayCgnat: false,
        routeDevice: "",
        error: `overlayHost '${overlayHost}' is not a valid overlay DNS name`,
      };
    }
    let tun = readEmulatorTunCgnat(adb);
    if (!tun.vpnInterface && req.setupKey && req.managementUrl) {
      await enrolNetbirdOnEmulator(adb, req);
      const deadline = Date.now() + Number(req.overlayTimeoutMs || 30_000);
      while (Date.now() < deadline) {
        tun = readEmulatorTunCgnat(adb);
        if (tun.vpnInterface) {
          break;
        }
        try {
          runAdb(adb, ["shell", "uiautomator", "dump", "/sdcard/nb_vpn.xml"]);
          const vpnXml = runAdb(adb, ["shell", "cat", "/sdcard/nb_vpn.xml"]);
          tapXmlBounds(adb, vpnXml, /text="(OK|Allow|Connect)"/i);
          runAdb(adb, ["shell", "rm", "-f", "/sdcard/nb_vpn.xml"]);
        } catch {
          // no modal present
        }
        await sleep(500);
      }
    }
    const clientOverlayCgnat = isCgnatIpv4(tun.clientIp);
    const hostsOut = runAdb(adb, ["shell", "getent", "hosts", overlayHost]);
    const ipMatch = hostsOut.match(/\b(\d+\.\d+\.\d+\.\d+)\b/);
    const resolvedIp = ipMatch ? ipMatch[1] : "";
    const expectedNodeIp = String(req.nodeOverlayIp || "").trim();
    const nodeIpMatches = !expectedNodeIp || resolvedIp === expectedNodeIp;
    const nodeOverlayCgnat = Boolean(nodeIpMatches && isCgnatIpv4(resolvedIp));
    let routeDevice = "";
    if (resolvedIp) {
      const routeOut = runAdb(adb, ["shell", "ip", "route", "get", resolvedIp]);
      const devMatch = routeOut.match(/\bdev\s+(\S+)/);
      routeDevice = devMatch ? devMatch[1].trim() : "";
    }
    const ok = Boolean(
      tun.vpnInterface &&
        tun.vpnInterface.startsWith("tun") &&
        clientOverlayCgnat &&
        nodeOverlayCgnat &&
        routeDevice === tun.vpnInterface,
    );
    return {
      ok,
      vpnInterface: tun.vpnInterface,
      overlayHost,
      clientOverlayCgnat,
      nodeOverlayCgnat,
      routeDevice,
      ...(ok ? {} : { error: "overlay VPN interface, CGNAT peer address or tun route not active" }),
    };
  } catch (err) {
    return {
      ok: false,
      vpnInterface: "",
      overlayHost,
      clientOverlayCgnat: false,
      nodeOverlayCgnat: false,
      routeDevice: "",
      error: String(err && err.message ? err.message : err).slice(0, 240),
    };
  }
}

function redact(err, secret) {
  const text = String(err && err.message ? err.message : err);
  return secret ? text.split(secret).join("***") : text;
}

async function collectOverlayPageLoadEvidence(page, req) {
  const overlayHost = String(req.overlayHost || "").trim().toLowerCase();
  const baseUrl = String(req.overlayWebUrl || "").replace(/\/+$/, "");
  if (!page) {
    return {
      ok: false,
      url: `${baseUrl}/`,
      finalHost: "",
      finalScheme: "",
      httpStatus: 0,
      signedOutLockStatus: 0,
      referrerPolicy: "",
      signedInUnlocked: false,
      signInMethod: "",
      domMarker: "",
      error: "Android Chrome CDP session was not available",
    };
  }
  try {
    const parsedBase = new URL(`${baseUrl}/`);
    if (parsedBase.protocol !== "https:" || parsedBase.hostname.toLowerCase() !== overlayHost) {
      throw new Error(
        `overlayWebUrl must be https://${overlayHost}[:port], got ${parsedBase.origin}`,
      );
    }
    const lockResp = await page.goto(`${baseUrl}/`, {
      waitUntil: "domcontentloaded",
      timeout: 30_000,
    });
    const signedOutLockStatus = lockResp ? lockResp.status() : 0;
    const unpairedAttr = await page.locator("html").getAttribute("data-unpaired");
    if (signedOutLockStatus !== 401 || unpairedAttr !== "1") {
      throw new Error(
        `Expected signed-out 401 on overlay /, got status=${signedOutLockStatus} data-unpaired=${unpairedAttr}`,
      );
    }

    // The locked web page requests a browser-device cookie and attaches the session.
    // The standalone /signin page can attach an app session but cannot unlock a browser.
    await page.locator("#signin:not([hidden])").waitFor({ state: "visible", timeout: 20_000 });
    await page.locator("#username").fill(req.username);
    await page.locator("#password").fill(req.password);
    const post = (path) => page.waitForResponse(
      (resp) => resp.url() === `${baseUrl}/api/admin/v1/access/${path}` &&
        resp.request().method() === "POST",
      { timeout: 20_000 },
    );
    const attached = post("session").catch(() => null);
    const [login] = await Promise.all([post("logins"), page.locator("#do-signin").click()]);
    if (login.status() !== 200) {
      throw new Error(`Browser sign-in refused (HTTP ${login.status()})`);
    }
    const session = await attached;
    if (!session || session.status() !== 200) {
      throw new Error(`Browser session attach failed (HTTP ${session ? session.status() : 0})`);
    }
    await page.locator("html:not([data-unpaired])").waitFor({ state: "attached", timeout: 20_000 });

    const homeResp = await page.goto(`${baseUrl}/`, {
      waitUntil: "domcontentloaded",
      timeout: 30_000,
    });
    const httpStatus = homeResp ? homeResp.status() : 0;
    const homeHeaders = homeResp ? await homeResp.allHeaders() : {};
    const referrerPolicy = homeHeaders["referrer-policy"] || "";
    const finalParsed = new URL(page.url());
    const finalHost = finalParsed.hostname.toLowerCase();
    const finalScheme = finalParsed.protocol;
    const signedInAttr = await page.locator("html").getAttribute("data-unpaired");
    const signedInUnlocked = signedInAttr !== "1";
    const markerCount = await page.locator("[data-ragon-web], #app, .composer, main").count();
    const title = ((await page.title()) || "").trim();
    const domMarker = markerCount > 0 ? title || "ragon-web" : "";
    const signInMethod = "real-form-submit(/login.js)";
    const ok = Boolean(
      httpStatus === 200 &&
        finalScheme === "https:" &&
        finalHost === overlayHost &&
        isOverlayDnsHost(finalHost) &&
        referrerPolicy === "no-referrer" &&
        signedInUnlocked &&
        domMarker,
    );
    return {
      ok,
      url: `${baseUrl}/`,
      finalHost,
      finalScheme,
      httpStatus,
      signedOutLockStatus,
      referrerPolicy,
      signedInUnlocked,
      signInMethod,
      domMarker,
      ...(ok ? {} : { error: "overlay node page did not finish signed-in HTTPS 200 load" }),
    };
  } catch (err) {
    return {
      ok: false,
      url: `${baseUrl}/`,
      finalHost: "",
      finalScheme: "",
      httpStatus: 0,
      signedOutLockStatus: 0,
      referrerPolicy: "",
      signedInUnlocked: false,
      signInMethod: "",
      domMarker: "",
      error: redact(err, req.password).slice(0, 240),
    };
  }
}

async function runOverlayFlow(req, nextLine) {
  const cdpPort = req.cdpPort || 9222;
  const avdName = req.avdName || "ragon-phone";
  const { adb } = sdkPaths();
  let session = null;
  let chromeLaunchError = "";
  try {
    session = await ensureAndroidChromeCdp(cdpPort, avdName, { ignoreCertificateErrors: false });
  } catch (err) {
    chromeLaunchError = String(err && err.message ? err.message : err).slice(0, 240);
  }

  try {
    if (session && session.page) {
      session.page.setDefaultTimeout(60_000);
    }
    const appInstallation = collectAppInstallationEvidence(adb, req);
    const overlayPath = await collectOverlayPathEvidence(adb, req);
    const stagingCertTrust = await collectStagingCertTrustEvidence(
      adb,
      req,
      session ? session.chromeCommandLine : "",
    );
    if (chromeLaunchError && !stagingCertTrust.error) {
      stagingCertTrust.error = chromeLaunchError;
    }
    const pageLoad = await collectOverlayPageLoadEvidence(session ? session.page : null, req);
    if (chromeLaunchError && !pageLoad.error) {
      pageLoad.error = chromeLaunchError;
    }
    const browserVersion = session ? session.browserVersion : "";
    const evidence = {
      appInstallation,
      overlayPath,
      stagingCertTrust,
      pageLoad,
    };

    emit({
      phase: "overlay_ready_for_cleanup",
      browserVersion,
      evidence,
    });

    const follow = JSON.parse(await nextLine());
    if (follow.cmd !== "finish_overlay") {
      throw new Error(`Unexpected overlay follow-up command: ${follow.cmd}`);
    }

    const ok = Boolean(
      appInstallation.ok && overlayPath.ok && stagingCertTrust.ok && pageLoad.ok,
    );
    emit({
      phase: "done",
      ok,
      browserVersion,
      evidence,
    });
  } finally {
    try {
      runAdb(adb, ["shell", "am", "force-stop", NETBIRD_PACKAGE]);
    } catch {
      // ignore stop failure during cleanup
    }
    if (session) {
      await session.cleanup();
    }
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
    if (first.cmd === "flow") {
      await runFlow(first, nextLine);
    } else if (first.cmd === "overlay_flow") {
      await runOverlayFlow(first, nextLine);
    } else {
      throw new Error(`Unsupported command: ${first.cmd}`);
    }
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
