// A first sign-in from an empty home, in the PACKAGED app, and the same person after a cold start
// (specs/DREAMFERENCE_AUTH.md section 18.1, tracker #6889). gate-signin.e2e.ts starts past the first
// contact and reloads a running app; here the person picks the primary among two on the network, confirms it
// in the window, and the app and its app-server end before the second start.
//
// scripts/desktop_first_signin_check.py starts the primary and sets:
//   RAGON_GATE_FIRST_SIGNIN  `password` or `company`
//   RAGON_GATE_E7_DIR        folder with `user` and `pass`
//   RAGON_GATE_PRIMARY       the primary's address, which the app is not told; RAGON_GATE_NODE its name,
//                            RAGON_GATE_NODE_ID its id, RAGON_GATE_CA its authority (PEM)
//   RAGON_GATE_OTHER_NODE    the name of the other primary on the network
//   RAGON_GATE_USER_ID       the account the primary must name
//   RAGON_GATE_APP           the packaged executable
//   RAGON_GATE_BROWSERS      a file with a line for every connection that a real browser made to the primary
//   RAGON_GATE_SECRETS       a file with the run's secrets, one JSON object on a line; the browser's cookies are added
//   RAGON_GATE_OPENED        company on Linux: a file with every address the app gave the system browser, one on a line
//   RAGON_GATE_CHANNEL       optional: the installed browser the person approves in (`chrome`, `msedge`)
import { chromium, expect, test, type Page } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { X509Certificate } from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import path from "node:path";
import { storedSignIn } from "../src/stored-sign-in";
import { answerFirstPrimary, bundledRagon, closeDriven, credentials, expectSignedInAs, launchOverCdp, packagedApp, restartDriven, stopApp, type DrivenApp } from "./debug-port";

function given(name: string): string {
  const value = process.env[name];
  if (!value) throw new Error(`set ${name} (scripts/desktop_first_signin_check.py does)`);
  return value;
}

/** The account the RUNNING app-server holds, over the page's bridge; asked again while the server starts. */
async function serverAccount(page: Page): Promise<string | null> {
  let account: string | null = null;
  await expect(async () => {
    account = await page.evaluate(() => new Promise<string | null>((resolve, reject) => {
      const id = `first-sign-in-${Math.random()}`;
      const timer = setTimeout(() => reject(new Error("the app-server did not answer account/read")), 10_000);
      window.addEventListener("message", function onMessage(event: MessageEvent) {
        const data = event.data as { channel?: string; payload?: { id?: unknown; error?: unknown; result?: { account?: { email?: string } | null } } } | null;
        if (data?.channel !== "work://message" || data.payload?.id !== id) return;
        window.removeEventListener("message", onMessage);
        clearTimeout(timer);
        if (data.payload.error) reject(new Error(JSON.stringify(data.payload.error)));
        else resolve(data.payload.result?.account?.email ?? null);
      });
      const { electronBridge } = window as unknown as { electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> } };
      electronBridge.sendMessageFromView({ type: "work/send", message: { id, method: "account/read", params: {} } }).catch(reject);
    }));
  }).toPass({ timeout: 60_000 });
  return account;
}

/** The running app-servers of this package, by process id. On Linux those with this scratch home alone. */
function appServers(exe: string, home: string): string[] {
  const ragon = fs.realpathSync(bundledRagon(exe));
  if (process.platform === "win32") {
    const list = "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId)`t$($_.ExecutablePath)`t$($_.CommandLine)\" }";
    return execFileSync("powershell.exe", ["-NoProfile", "-Command", list], { encoding: "utf8", timeout: 30_000 }).split(/\r?\n/)
      .map((line) => line.split("\t"))
      .filter(([, file, command]) => file?.toLowerCase() === ragon.toLowerCase() && /\bapp-server\b/.test(command ?? "")).map(([pid]) => pid);
  }
  if (process.platform === "darwin") {
    return execFileSync("/bin/ps", ["-axww", "-o", "pid=,command="], { encoding: "utf8", timeout: 30_000 }).split("\n")
      .filter((line) => line.includes(`${ragon} `) && /\sapp-server\b/.test(line)).map((line) => line.trim().split(/\s/)[0]);
  }
  const read = (pid: string, file: string) => fs.readFileSync(`/proc/${pid}/${file}`, "utf8").split("\0");
  return fs.readdirSync("/proc").filter((pid) => {
    try {
      return /^\d+$/.test(pid) && read(pid, "cmdline").includes("app-server") && read(pid, "environ").includes(`CODEX_HOME=${path.join(home, ".ragon")}`);
    } catch {
      return false; // Gone, or another user's.
    }
  });
}

/** What the fixture tells this test, taken out of the app's environment: to the app it would name the primary. */
const UNTOLD: NodeJS.ProcessEnv = Object.fromEntries(
  ["FIRST_SIGNIN", "PRIMARY", "NODE", "OTHER_NODE", "NODE_ID", "CA", "USER_ID", "APP", "BROWSERS", "SECRETS", "CHANNEL"].map((name) => [`RAGON_GATE_${name}`, undefined]),
);

/** The lines a fixture file holds so far. */
const lines = (name: string): string[] => fs.readFileSync(given(name), "utf8").split("\n").filter(Boolean);

/**
 * The files of the app's home that hold a secret of this run, with its kind and never the secret. The
 * credential store is the one place for the stored sign-in.
 */
function leaks(home: string): string[] {
  const secrets = lines("RAGON_GATE_SECRETS").map((line) => JSON.parse(line) as { kind: string; value: string });
  const store = ["auth.json", "primary.json"].map((name) => path.join(home, ".ragon", name));
  const files = fs.readdirSync(home, { recursive: true, withFileTypes: true }).filter((entry) => entry.isFile()).map((entry) => path.join(entry.parentPath, entry.name));
  const found = files.filter((file) => !store.includes(file)).flatMap((file) => {
    let text: string;
    try {
      text = fs.readFileSync(file, "latin1");
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return []; // Gone since the list was made.
      throw error;
    }
    return secrets.filter(({ value }) => text.includes(value)).map(({ kind }) => `${path.relative(home, file)}: ${kind}`);
  });
  return [...new Set(found)];
}

/**
 * The variables that hold the primary's address or a secret of this run, as the app handed its environment
 * on to its app-server. Read on Linux; Chromium overwrites what the system shows of the app's own.
 */
function told(exe: string, home: string): string[] {
  if (process.platform !== "linux") return [];
  const secrets = lines("RAGON_GATE_SECRETS").map((line) => (JSON.parse(line) as { value: string }).value);
  const telling = [new URL(given("RAGON_GATE_PRIMARY")).host, given("RAGON_GATE_SECRETS"), ...secrets];
  const entries = appServers(exe, home).flatMap((pid) => fs.readFileSync(`/proc/${pid}/environ`, "utf8").split("\0"));
  return entries.filter((entry) => telling.some((text) => entry.includes(text))).map((entry) => entry.split("=")[0]);
}

/** Whether the home holds a sign-in; never the sign-in itself, which a failed check would print. */
const signInStored = (home: string): boolean => storedSignIn(path.join(home, ".ragon")) !== null;

/** Whom the primary names for the stored sign-in; only the authority it was confirmed by is trusted. */
function primaryNames(bearer: string, ca: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const url = new URL("/oauth/userinfo", given("RAGON_GATE_PRIMARY"));
    https.get(url, { ca, headers: { authorization: `Bearer ${bearer}` }, timeout: 10_000 }, (response) => {
      let body = "";
      response.on("data", (chunk) => (body += chunk)).on("end", () => {
        if (response.statusCode === 200) resolve((JSON.parse(body) as { sub: string }).sub);
        else reject(new Error(`the primary answered the stored sign-in with ${response.statusCode}`));
      });
    }).on("error", reject);
  });
}

/** The start page finds the primaries on the network; the person presses the name of theirs. */
async function pickPrimary(page: Page): Promise<void> {
  const nodes = page.locator("main.startup").getByLabel("Ragon nodes");
  // The name alone, or with the model it serves behind a dash.
  const named = (name: string) => nodes.getByRole("button", { name: new RegExp(`^${name.replace(/[^\w-]/g, "\\$&")}( — |$)`) });
  await expect(async () => {
    await nodes.getByRole("button", { name: "Find nodes on this network" }).click({ timeout: 30_000 });
    await expect(named(given("RAGON_GATE_OTHER_NODE"))).toBeVisible({ timeout: 15_000 });
    await expect(named(given("RAGON_GATE_NODE"))).toBeVisible({ timeout: 1_000 });
  }, "both primaries of the network are offered").toPass({ timeout: 90_000 });
  await named(given("RAGON_GATE_NODE")).click();
}

async function signInByPassword(page: Page, user: string, password: string): Promise<void> {
  await page.locator("#account-username").fill(user);
  await page.locator("#account-password").fill(password);
  await page.locator(".account-gate button[type=submit]").click();
}

/** The page the system browser opened for the app's `n`th sign-in, and the code its window shows. */
async function startCompany(page: Page, n: number): Promise<{ address: string; code: string }> {
  const browsers = lines("RAGON_GATE_BROWSERS").length;
  await page.getByRole("button", { name: "Sign in with company account" }).click();
  // The app shows the code once the system browser has opened, else says why it did not.
  await expect(page.locator(".account-code, .account-error")).toBeVisible({ timeout: 30_000 });
  expect(await page.locator(".account-error").allInnerTexts(), "the app says no error").toEqual([]);
  const code = (await page.locator(".account-code").innerText()).match(/\b[A-Z0-9]{4}-?[A-Z0-9]{4,5}\b/)?.[0];
  if (!code) throw new Error("the window shows no code");
  if (process.platform !== "linux") {
    // What the system browser was given cannot be read here. It is seen at the primary's door; it gets no
    // further, as no browser of this machine trusts the fixture, so the person's page is opened below.
    await expect.poll(() => lines("RAGON_GATE_BROWSERS").length, { message: "the system browser goes to the primary", timeout: 60_000 }).toBeGreaterThan(browsers);
    return { address: new URL("/codex/device", given("RAGON_GATE_PRIMARY")).toString(), code };
  }
  await expect.poll(() => lines("RAGON_GATE_OPENED").length, { message: "the app opens the sign-in page in the system browser" }).toBe(n);
  // No browser ran yet: the app's own connections must never pass for one on the other systems.
  expect(lines("RAGON_GATE_BROWSERS").length, "the app itself is not taken for a browser").toBe(browsers);
  return { address: lines("RAGON_GATE_OPENED")[n - 1], code };
}

/** The person in their browser: the page the app opened, the company sign-in, the code, checked and then approved. */
async function approve(address: string, code: string): Promise<void> {
  const before = lines("RAGON_GATE_BROWSERS").length;
  // The primary's own name leads here whatever this machine's resolver knows.
  const args = [`--host-resolver-rules=MAP ${new URL(address).hostname} 127.0.0.1`];
  const browser = await chromium.launch({ args, channel: process.env.RAGON_GATE_CHANNEL || undefined });
  try {
    // The fixture's authorities are in no browser's store; the app's own trust in them is not touched.
    const page = await browser.newPage({ ignoreHTTPSErrors: true });
    page.setDefaultTimeout(20_000);
    // As they are set: the page drops some of them again before it is done.
    const cookies: Promise<string[]>[] = [];
    page.on("response", (response) => cookies.push(response.headerValues("set-cookie").catch(() => [])));
    await page.goto(address);
    expect(lines("RAGON_GATE_BROWSERS").length, "a real browser is seen at the primary").toBeGreaterThan(before);
    await page.locator("#do-company").click();
    await page.locator("#user-code").fill(code);
    await page.locator("#do-approve").click();
    await expect(page.locator("#request-info")).not.toBeEmpty();
    await page.locator("#do-approve").click();
    await expect(page.locator("#message")).toHaveText("Approved. You can go back to the other device.");
    const values = (await Promise.all(cookies)).flat().map((cookie) => cookie.split(";")[0].replace(/^[^=]*=/, "")).filter((value) => value.length >= 8);
    expect(values.length, "the browser was given cookies").toBeGreaterThan(0);
    fs.appendFileSync(given("RAGON_GATE_SECRETS"), values.map((value) => `${JSON.stringify({ kind: "cookie", value })}\n`).join(""));
  } finally {
    await browser.close();
  }
}

async function signInByCompany(page: Page, home: string): Promise<void> {
  const first = await startCompany(page, 1);
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(page.locator(".account-code")).toHaveCount(0);
  // Even an approval of the cancelled code signs nobody in: for two of the client's polls (5 s each) and more.
  await approve(first.address, first.code);
  await page.waitForTimeout(12_000);
  expect(signInStored(home), "a cancelled sign-in stores nothing").toBe(false);
  expect(await serverAccount(page), "a cancelled sign-in signs the app-server in to nothing").toBeNull();
  await expect(page.locator(".account-gate #account-username")).toBeVisible();

  const second = await startCompany(page, 2);
  expect(second.code, "a fresh attempt has its own code").not.toBe(first.code);
  await approve(second.address, second.code);
}

const method = process.env.RAGON_GATE_FIRST_SIGNIN ?? "";

test(`a first sign-in by ${method} from an empty home outlives the app and its app-server`, async () => {
  test.setTimeout(420_000);
  for (const name of ["DREAMFERENCE_VLLM_HOST", "CODEX_HOME"]) expect(process.env[name], `the app is told nothing by ${name}`).toBeUndefined();
  const exe = packagedApp();
  const { user, password } = credentials(given("RAGON_GATE_E7_DIR"));
  const ca = fs.readFileSync(given("RAGON_GATE_CA"), "utf8");
  const authority = new X509Certificate(ca).fingerprint256.replaceAll(":", "").toLowerCase();

  let app: DrivenApp | null = null;
  try {
    app = await launchOverCdp(exe, UNTOLD);
    const { home, page } = app;
    const welcome = page.getByRole("dialog", { name: "Welcome to Ragon" });
    await page.addLocatorHandler(welcome, async () => {
      await welcome.getByRole("button", { name: "Not now", exact: true }).click({ timeout: 5_000 }).catch(() => undefined);
    });
    await pickPrimary(page);
    const print = page.locator(".account-gate .primary-print");
    await expect(print).toBeVisible({ timeout: 90_000 });
    // The start of the authority's fingerprint, in groups: what the person compares with the primary's own.
    const shown = (await print.innerText()).match(/[0-9a-f]{2,}(?:[ :-][0-9a-f]{2,})+/i)?.[0].replace(/[ :-]/g, "").toLowerCase() ?? "";
    expect(shown.length, "the window shows a fingerprint").toBeGreaterThanOrEqual(16);
    expect(authority.startsWith(shown), "the fingerprint shown is the primary's").toBe(true);
    expect(signInStored(home), "an empty home holds no sign-in").toBe(false);
    await answerFirstPrimary(page);

    if (method === "password") await signInByPassword(page, user, password);
    else if (method === "company") await signInByCompany(page, home);
    else throw new Error("RAGON_GATE_FIRST_SIGNIN is password or company");

    /** The window, the running app-server, the home and the primary all name the person. */
    const signedIn = async (now: Page) => {
      await expectSignedInAs(now, user);
      expect(await serverAccount(now), "the running app-server holds the account").toBe(user);
      expect(told(exe, home), "the app is told of no primary and no secret").toEqual([]);
      const stored = storedSignIn(path.join(home, ".ragon"));
      expect(stored?.primary.id, "the primary on record").toBe(given("RAGON_GATE_NODE_ID"));
      expect(stored?.primary.authority, "the authority on record").toBe(authority);
      expect(await primaryNames(stored!.bearer, ca), "the primary names the account").toBe(given("RAGON_GATE_USER_ID"));
    };
    await signedIn(page);

    expect(appServers(exe, home).length, "the app runs its app-server").toBeGreaterThan(0);
    await stopApp(app.child);
    await expect.poll(() => appServers(exe, home), { message: "the app-server ends with the app", timeout: 20_000 }).toEqual([]);
    app = await restartDriven(app, exe, UNTOLD);
    const { page: again } = app;
    await expect.poll(() => serverAccount(again), { message: "a cold start keeps the sign-in", timeout: 60_000 }).toBe(user);
    await signedIn(again);
    await stopApp(app.child);
    expect(leaks(home), "the app's home holds a secret in the credential store alone").toEqual([]);
  } finally {
    await closeDriven(app);
  }
});
