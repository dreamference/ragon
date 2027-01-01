// A first sign-in from an empty home, in the PACKAGED app, and the same person after a cold start
// (specs/DREAMFERENCE_AUTH.md section 18.1, tracker #6889). gate-signin.e2e.ts starts past the first
// contact and reloads a running app; here the person confirms the primary in the window, and the app and
// its app-server end before the second start.
//
// scripts/desktop_first_signin_check.py starts the primary and sets:
//   RAGON_GATE_FIRST_SIGNIN  `password` or `company`
//   RAGON_GATE_E7_DIR        folder with `user` and `pass`
//   DREAMFERENCE_VLLM_HOST   the primary's address; RAGON_GATE_NODE_ID its id, RAGON_GATE_CA its authority (PEM)
//   RAGON_GATE_USER_ID       the account the primary must name
//   RAGON_GATE_APP           the packaged executable
//   RAGON_GATE_OPENED        company only: a file with every address the app gave the system browser, one on a line
import { chromium, expect, test, type Page } from "@playwright/test";
import { X509Certificate } from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import path from "node:path";
import { storedSignIn } from "../src/stored-sign-in";
import { answerFirstPrimary, closeDriven, credentials, expectSignedInAs, launchOverCdp, packagedApp, restartDriven, stopApp, type DrivenApp } from "./debug-port";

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

/** The app-servers that run with this scratch home. Read from /proc, so on Linux only. */
function appServers(home: string): string[] {
  const read = (pid: string, file: string) => fs.readFileSync(`/proc/${pid}/${file}`, "utf8").split("\0");
  return fs.readdirSync("/proc").filter((pid) => {
    try {
      return /^\d+$/.test(pid) && read(pid, "cmdline").includes("app-server") && read(pid, "environ").includes(`CODEX_HOME=${path.join(home, ".ragon")}`);
    } catch {
      return false; // Gone, or another user's.
    }
  });
}

/** Whether the home holds a sign-in; never the sign-in itself, which a failed check would print. */
const signInStored = (home: string): boolean => storedSignIn(path.join(home, ".ragon")) !== null;

/** Whom the primary names for the stored sign-in; only the authority it was confirmed by is trusted. */
function primaryNames(bearer: string, ca: string): Promise<string> {
  return new Promise((resolve, reject) => {
    const url = new URL("/oauth/userinfo", given("DREAMFERENCE_VLLM_HOST"));
    https.get(url, { ca, headers: { authorization: `Bearer ${bearer}` }, timeout: 10_000 }, (response) => {
      let body = "";
      response.on("data", (chunk) => (body += chunk)).on("end", () => {
        if (response.statusCode === 200) resolve((JSON.parse(body) as { sub: string }).sub);
        else reject(new Error(`the primary answered the stored sign-in with ${response.statusCode}`));
      });
    }).on("error", reject);
  });
}

async function signInByPassword(page: Page, user: string, password: string): Promise<void> {
  await page.locator("#account-username").fill(user);
  await page.locator("#account-password").fill(password);
  await page.locator(".account-gate button[type=submit]").click();
}

/** The address the app gave the system browser for its `n`th sign-in, and the code its window shows. */
async function startCompany(page: Page, n: number): Promise<{ address: string; code: string }> {
  await page.getByRole("button", { name: "Sign in with company account" }).click();
  await expect(page.locator(".account-code")).toBeVisible({ timeout: 30_000 });
  const code = (await page.locator(".account-code").innerText()).match(/\b[A-Z0-9]{4}-?[A-Z0-9]{4,5}\b/)?.[0];
  if (!code) throw new Error("the window shows no code");
  const opened = () => fs.readFileSync(given("RAGON_GATE_OPENED"), "utf8").split("\n").filter(Boolean);
  await expect.poll(() => opened().length, { message: "the app opens the sign-in page in the system browser" }).toBe(n);
  return { address: opened()[n - 1], code };
}

/** The person in their browser: the page the app opened, the company sign-in, the code, checked and then approved. */
async function approve(address: string, code: string): Promise<void> {
  const browser = await chromium.launch();
  try {
    // The fixture's authorities are in no browser's store; the app's own trust in them is not touched.
    const page = await browser.newPage({ ignoreHTTPSErrors: true });
    page.setDefaultTimeout(20_000);
    await page.goto(address);
    await page.locator("#do-company").click();
    await page.locator("#user-code").fill(code);
    await page.locator("#do-approve").click();
    await expect(page.locator("#request-info")).not.toBeEmpty();
    await page.locator("#do-approve").click();
    await expect(page.locator("#message")).toHaveText("Approved. You can go back to the other device.");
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
  test.setTimeout(300_000);
  const exe = packagedApp();
  const { user, password } = credentials(given("RAGON_GATE_E7_DIR"));
  const ca = fs.readFileSync(given("RAGON_GATE_CA"), "utf8");
  const authority = new X509Certificate(ca).fingerprint256.replaceAll(":", "").toLowerCase();

  let app: DrivenApp | null = null;
  try {
    app = await launchOverCdp(exe, {});
    const { home, page } = app;
    const welcome = page.getByRole("dialog", { name: "Welcome to Ragon" });
    await page.addLocatorHandler(welcome, async () => {
      await welcome.getByRole("button", { name: "Not now", exact: true }).click({ timeout: 5_000 }).catch(() => undefined);
    });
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
      const stored = storedSignIn(path.join(home, ".ragon"));
      expect(stored?.primary.id, "the primary on record").toBe(given("RAGON_GATE_NODE_ID"));
      expect(stored?.primary.authority, "the authority on record").toBe(authority);
      expect(await primaryNames(stored!.bearer, ca), "the primary names the account").toBe(given("RAGON_GATE_USER_ID"));
    };
    await signedIn(page);

    if (process.platform === "linux") expect(appServers(home).length, "the app runs its app-server").toBeGreaterThan(0);
    await stopApp(app.child);
    if (process.platform === "linux") await expect.poll(() => appServers(home), { message: "the app-server ends with the app", timeout: 20_000 }).toEqual([]);
    app = await restartDriven(app, exe, {});
    const { page: again } = app;
    await expect.poll(() => serverAccount(again), { message: "a cold start keeps the sign-in", timeout: 20_000 }).toBe(user);
    await signedIn(again);
  } finally {
    await closeDriven(app);
  }
});
