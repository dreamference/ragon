// Tracker #660: an incognito Ask question leaves no saved session after the app restarts, on the
// PACKAGED app and the REAL `ragon app-server` (incognito.e2e.ts has a stand-in, which only repeats
// the `ephemeral` flag it was sent). A saved question beside it is the control: what the real server
// keeps for that one, it must not keep for the incognito one.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app
import { expect, test, type Page } from "@playwright/test";
import path from "node:path";
import { closeDriven, restartDriven, type DrivenApp } from "./debug-port";
import { appEnv, filesHolding, packagedExe, startApp } from "./real-app-session";
import { startStub, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

let stub: Stub;
let app: DrivenApp | null = null;
test.beforeEach(async () => {
  stub = await startStub("pong");
});
test.afterEach(async () => {
  await closeDriven(app);
  app = null;
  await stub.close();
});

const ask = async (page: Page, question: string): Promise<void> => {
  await page.locator(".composer textarea").fill(question);
  await page.keyboard.press("Enter");
  await expect(page.getByText("pong").first()).toBeVisible({ timeout: 120_000 });
};

test("an incognito Ask question leaves no saved session after a restart; the saved one beside it stays", async () => {
  test.setTimeout(420_000);
  const saved = "marker-saved-7c1e4a";
  const secret = "marker-incognito-d93b02";
  app = await startApp(stub.url);
  let { page } = app;
  await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
  await ask(page, `Remember ${saved}`);

  await page.getByRole("button", { name: "New question" }).click();
  await page.getByRole("button", { name: "Add", exact: true }).click();
  await page.getByRole("menuitemcheckbox", { name: /Temporary chat/ }).click();
  await expect(page.locator(".incognito-banner")).toBeVisible();
  await ask(page, `Remember ${secret}`);
  // It did reach the real server and, through it, the model.
  expect(stub.requests.some((body) => JSON.stringify(body).includes(secret))).toBe(true);
  // Leave it, then quit and start the app again on the same profile.
  await page.getByRole("button", { name: "New question" }).click();
  await expect(page.locator(".incognito-banner")).toHaveCount(0);

  app = await restartDriven(app, packagedExe(), appEnv(stub.url));
  page = app.page;
  await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 90_000 });
  // The real server lists and resumes the saved question; it has nothing of the incognito one.
  const row = page.locator(".thread", { hasText: saved });
  await expect(row).toBeVisible({ timeout: 60_000 });
  await expect(page.locator(".thread", { hasText: secret })).toHaveCount(0);
  await row.click();
  await expect(page.getByText("pong").first()).toBeVisible({ timeout: 60_000 });
  await expect(page.locator("body")).not.toContainText(secret);

  // On disk: every store the server, the app and its recall keep in the profile.
  const holding = filesHolding(app.home, saved);
  expect(holding.some((file) => file.startsWith(path.join(".ragon", "sessions"))), `the control's session file, among ${holding.join(", ")}`).toBe(true);
  expect(filesHolding(app.home, secret)).toEqual([]);
});
