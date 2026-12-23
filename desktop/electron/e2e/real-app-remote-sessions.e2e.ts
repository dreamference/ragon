// Tracker #873: a second signed-in computer controls this one, and stops when it is told to. Two PACKAGED
// apps with homes of their own, the `ragon` each one bundles, and the REAL gate and accounts service of a
// node over HTTPS (real-accounts-gate.py); only the model behind them is a stand-in. Both sign in to the
// same account. What the second computer sees is asserted there, never read off the first one.
// remote-control-pair.e2e.ts has the window's own details against a scripted relay.
//   RAGON_REAL_E2E=1 RAGON_E2E_ACCOUNTS_PYTHON=<python with this checkout installed> npm run e2e -- real-app-remote-sessions
import { expect, test, type Page } from "@playwright/test";
import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { closeDriven, expectSignedInAs, restartDriven, type DrivenApp } from "./debug-port";
import { homeEnv } from "./node-bin";
import { appEnv, packagedExe, startApp, welcomed } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

const CHAT = "a chat held on the first computer";
const CLOSED = "The remote connection closed.";

let service: ChildProcess;
let stub: Stub;
let url = "";
let home = "";
let apps: DrivenApp[] = [];

test.beforeEach(async () => {
  const python = process.env.RAGON_E2E_ACCOUNTS_PYTHON;
  if (!python) throw new Error("RAGON_E2E_ACCOUNTS_PYTHON is not set: a python with this checkout installed");
  stub = await startStub("pong");
  home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-e2e-remote-"));
  fs.mkdirSync(path.join(home, "creds"), { mode: 0o700 });
  service = spawn(python, [path.join(__dirname, "real-accounts-gate.py"), new URL(stub.url).port, path.join(home, "creds"), "tls"],
    { env: { ...process.env, ...homeEnv(home) }, stdio: ["ignore", "pipe", "inherit"] });
  const line = await new Promise<string>((resolve, reject) => {
    service.once("error", reject);
    service.once("exit", (code) => reject(new Error(`the accounts service exited (${code})`)));
    readline.createInterface({ input: service.stdout! }).once("line", resolve);
  });
  url = line.replace(/^GATE /, "");
  expect(url).toMatch(/^https:/);
});
test.afterEach(async () => {
  await Promise.all(apps.map(closeDriven));
  apps = [];
  await stub?.close();
  const ended = new Promise((resolve) => service.once("exit", resolve));
  if (service.exitCode === null) {
    service.kill();
    await ended;
  }
  fs.rmSync(home, { recursive: true, force: true });
});

const read = (name: string): string => fs.readFileSync(path.join(home, "creds", name), "utf8").trim();
const thisComputer = (page: Page) => page.getByRole("group", { name: "Control this computer" });
const otherDevices = (page: Page) => page.getByRole("group", { name: "Control other devices" });
const access = (page: Page) => page.getByRole("checkbox", { name: "Allow remote control" });
const setSwitch = (appHome: string, on: boolean) =>
  fs.writeFileSync(path.join(appHome, ".ragon", "config.toml"), `[features]\nremote_sessions = ${on}\n`);

/** The packaged app on a home of its own, signed in through its own form to the account both computers share. */
async function signedIn(on: boolean): Promise<DrivenApp> {
  const app = await startApp(url, (appHome) => {
    welcomed(appHome);
    setSwitch(appHome, on);
  });
  apps.push(app);
  const { page } = app;
  await page.locator("#account-username").fill(read("user-user"), { timeout: 90_000 });
  await page.locator("#account-password").fill(read("user-pass"));
  await page.locator(".account-gate button[type=submit]").click();
  await expectSignedInAs(page, read("user-user"));
  return app;
}

async function restarted(app: DrivenApp): Promise<DrivenApp> {
  apps = apps.filter((entry) => entry !== app);
  const next = await restartDriven(app, packagedExe(), appEnv(url));
  apps.push(next);
  await expectSignedInAs(next.page, read("user-user"));
  return next;
}

async function connections(page: Page): Promise<void> {
  await page.keyboard.press("ControlOrMeta+,");
  await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Connections", exact: true }).click();
}

/** An ordinary question in this window, answered by the node with this window's own session. */
async function ask(page: Page, text: string): Promise<void> {
  await page.locator(".composer textarea").fill(text);
  await page.keyboard.press("Enter");
  await expect(page.getByText("pong").first()).toBeVisible({ timeout: 120_000 });
}

/** A code from the first computer, entered on the second one. */
async function pair(host: Page, client: Page): Promise<void> {
  await thisComputer(host).getByRole("button", { name: "Get pairing code" }).click();
  const code = await thisComputer(host).locator("code").innerText({ timeout: 30_000 });
  await otherDevices(client).getByLabel("Pairing code from another computer").fill(code);
  await otherDevices(client).getByRole("button", { name: "Pair device" }).click();
  await expect(otherDevices(client).locator("p > button")).toHaveCount(1, { timeout: 30_000 });
}

/** The second computer opens the first one and reads its chats. */
async function connect(client: Page): Promise<void> {
  await otherDevices(client).locator("p > button").click();
  await expect(otherDevices(client).getByText("Running on")).toBeVisible({ timeout: 30_000 });
}

async function allow(host: Page): Promise<void> {
  await access(host).click();
  await expect(thisComputer(host).getByRole("status")).toHaveText("Connected", { timeout: 60_000 });
  await expect(access(host)).toBeChecked();
}

test("a second signed-in computer controls this one until it is revoked, access is disabled or the app restarts", async () => {
  test.setTimeout(240_000);
  const [first, second] = await Promise.all([signedIn(true), signedIn(true)]);
  let host = first.page;
  const client = second.page;
  await ask(host, CHAT);
  await Promise.all([connections(host), connections(client)]);

  // Enable and pair: the second computer opens a chat of the first one and takes a turn there.
  await expect(thisComputer(host).getByRole("status")).toHaveText("Disabled");
  await allow(host);
  await pair(host, client);
  await connect(client);
  const chats = otherDevices(client).getByLabel("Remote chat");
  await chats.selectOption({ label: CHAT });
  await expect(otherDevices(client).getByText("pong")).toHaveCount(1, { timeout: 30_000 });
  await otherDevices(client).getByRole("textbox", { name: /^Message to / }).fill("a message from the second computer");
  await otherDevices(client).getByRole("button", { name: "Send", exact: true }).click();
  await expect(otherDevices(client).getByText("pong")).toHaveCount(2, { timeout: 60_000 });

  // List and revoke: the open connection ends, and a new one is refused although the device is still offered.
  await thisComputer(host).getByRole("button", { name: "Refresh devices" }).click();
  const paired = thisComputer(host).getByRole("list", { name: "Paired devices" });
  await expect(paired.getByRole("listitem")).toHaveCount(1);
  await paired.getByRole("button", { name: "Revoke Ragon desktop" }).click();
  await expect(otherDevices(client).getByText(CLOSED)).toBeVisible({ timeout: 30_000 });
  await otherDevices(client).locator("p > button").click();
  await expect(client.getByText("The paired device could not be reached")).toBeVisible({ timeout: 30_000 });
  await expect(otherDevices(client).getByText("Running on")).toHaveCount(0);
  await expect(thisComputer(host).getByText("No paired devices.")).toBeVisible();

  // Disable: a newly paired second computer loses its connection and is offered nothing to open.
  await pair(host, client);
  await connect(client);
  await access(host).click();
  await expect(thisComputer(host).getByRole("status")).toHaveText("Disabled", { timeout: 30_000 });
  await expect(otherDevices(client).getByText(CLOSED)).toBeVisible({ timeout: 30_000 });
  await otherDevices(client).getByRole("button", { name: "Show paired devices" }).click();
  await expect(otherDevices(client).getByText("No paired devices are online.")).toBeVisible({ timeout: 30_000 });

  // Restart: access stays off, and the second computer is still offered nothing.
  host = (await restarted(first)).page;
  await connections(host);
  await expect(thisComputer(host).getByRole("status")).toHaveText("Disabled", { timeout: 60_000 });
  await expect(access(host)).not.toBeChecked();
  await otherDevices(client).getByRole("button", { name: "Show paired devices" }).click();
  await expect(otherDevices(client).getByText("No paired devices are online.")).toBeVisible({ timeout: 30_000 });
});

test("with the switch off a computer that was paired is unreachable, shows no remote control and still answers locally", async () => {
  test.setTimeout(240_000);
  const [first, second] = await Promise.all([signedIn(true), signedIn(true)]);
  const client = second.page;
  await Promise.all([connections(first.page), connections(client)]);
  await allow(first.page);
  await pair(first.page, client);
  await connect(client);

  // Access is left on; only the release switch goes off, and the app starts again on the same home.
  setSwitch(first.home, false);
  const host = (await restarted(first)).page;
  await expect(otherDevices(client).getByText(CLOSED)).toBeVisible({ timeout: 30_000 });
  await connections(host);
  // The cards appear only once the app has answered: ask it the same two questions after the page did, and let it draw.
  const answers = await host.evaluate(async () => {
    const { electronBridge } = window as unknown as { electronBridge: { sendMessageFromView(message: unknown): Promise<unknown> } };
    const said = [];
    for (const action of ["status", "controller-status"]) said.push(await electronBridge.sendMessageFromView({ type: "remote-sessions", action }));
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    return said;
  });
  expect(answers).toEqual([null, false]);
  await expect(thisComputer(host)).toHaveCount(0);
  await expect(otherDevices(host)).toHaveCount(0);
  await host.keyboard.press("Escape");
  await ask(host, "an ordinary question with the switch off");
  await otherDevices(client).getByRole("button", { name: "Show paired devices" }).click();
  await expect(otherDevices(client).getByText("No paired devices are online.")).toBeVisible({ timeout: 30_000 });
});
