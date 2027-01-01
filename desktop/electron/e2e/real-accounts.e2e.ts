// Tracker #841: the PACKAGED app signs in and out with every kind of account through its own sign-in
// form, the `ragon` it bundles, and the REAL gate and accounts service of a node (real-accounts-gate.py
// starts them with throwaway accounts under a scratch home); only the model behind them is a stand-in.
// gate-signin.e2e.ts signs a user in and out, also against an installed test node.
//   RAGON_REAL_E2E=1 RAGON_E2E_ACCOUNTS_PYTHON=<python with this checkout installed> npm run e2e -- real-accounts
import { expect, test, type Page } from "@playwright/test";
import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { answerFirstPrimary, closeDriven, expectSignedInAs, type DrivenApp } from "./debug-port";
import { homeEnv } from "./node-bin";
import { startApp } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

let service: ChildProcess;
let stub: Stub;
let url = "";
let home = "";
let folder = "";
let app: DrivenApp | null = null;

test.beforeEach(async () => {
  const python = process.env.RAGON_E2E_ACCOUNTS_PYTHON;
  if (!python) throw new Error("RAGON_E2E_ACCOUNTS_PYTHON is not set: a python with this checkout installed");
  stub = await startStub("pong");
  home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-e2e-accounts-"));
  folder = path.join(home, "creds");
  fs.mkdirSync(folder, { mode: 0o700 });
  service = spawn(python, [path.join(__dirname, "real-accounts-gate.py"), new URL(stub.url).port, folder],
    { env: { ...process.env, ...homeEnv(home) }, stdio: ["ignore", "pipe", "inherit"] });
  const line = await new Promise<string>((resolve, reject) => {
    service.once("error", reject);
    service.once("exit", (code) => reject(new Error(`the accounts service exited (${code})`)));
    readline.createInterface({ input: service.stdout! }).once("line", resolve);
  });
  url = line.replace(/^GATE /, "");
});
test.afterEach(async () => {
  await closeDriven(app);
  app = null;
  await stub?.close();
  const ended = new Promise((resolve) => service.once("exit", resolve));
  if (service.exitCode === null) {
    service.kill();
    await ended;
  }
  fs.rmSync(home, { recursive: true, force: true });
});

const read = (name: string): string => fs.readFileSync(path.join(folder, name), "utf8").trim();
const form = (page: Page) => page.locator(".account-gate");

async function sendSignIn(page: Page, user: string, password: string): Promise<void> {
  await form(page).locator("#account-username").fill(user);
  await form(page).locator("#account-password").fill(password);
  await form(page).locator("button[type=submit]").click();
}

const journey = (kind: "admin" | "user") => async (): Promise<void> => {
  test.setTimeout(240_000);
  app = await startApp(url);
  const { page } = app;
  await answerFirstPrimary(page);
  const name = read(`${kind}-user`);

  await sendSignIn(page, name, "wrong-password");
  await expect(form(page).getByRole("alert")).toBeVisible({ timeout: 60_000 });
  await expect(page.locator("#account-password")).toHaveValue("");
  await expect(form(page)).toHaveCount(1);

  await sendSignIn(page, name, read(`${kind}-pass`));
  await expectSignedInAs(page, name);
  // It is a session at the node, not only a closed dialog: the agent's server answers a question with it.
  await page.locator(".composer textarea").fill("ping");
  await page.keyboard.press("Enter");
  await expect(page.getByText("pong").first()).toBeVisible({ timeout: 120_000 });
  await page.getByRole("button", { name: "Account", exact: true }).click();
  const logOut = page.getByRole("menuitem", { name: /^Log out/ });
  await expect(logOut.locator(".menu-key")).toHaveText(`Signed in as ${name} (${kind})`);
  await logOut.click();
  // The sign-out forgot the primary with the account: the window asks about it again.
  await answerFirstPrimary(page);
};

// Two calls, not a loop: the release build counts the `test(` lines of these files.
test("the packaged app signs in and out as an admin; a wrong password does not", journey("admin"));
test("the packaged app signs in and out as a user; a wrong password does not", journey("user"));

test("the packaged app takes the one-time password of an admin's reset only for choosing a new one", async () => {
  test.setTimeout(240_000);
  app = await startApp(url);
  const { page } = app;
  await answerFirstPrimary(page);
  await sendSignIn(page, read("reset-user"), read("reset-pass"));
  // Not a session: the form stays and asks for the new password, twice.
  await expect(page.locator("#account-confirm")).toBeVisible({ timeout: 60_000 });
  await expect(page.locator("#account-password")).toHaveValue("");
  await expect(form(page)).toHaveCount(1);

  const chosen = `chosen-${read("reset-pass")}`;
  await page.locator("#account-password").fill(chosen);
  await page.locator("#account-confirm").fill(chosen);
  await form(page).locator("button[type=submit]").click();
  await expectSignedInAs(page, read("reset-user"));
});
