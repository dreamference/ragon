// Tracker #709: the Work chat's terminal is a real shell in the chat's checkout, on the PACKAGED app and
// the REAL `ragon app-server` (phase2.e2e.ts has a stand-in that prints a greeting and starts nothing).
// What is typed runs: a fixture only the checkout holds is read back, `pwd` names the checkout, and
// closing the tab ends the processes started in it.
//   RAGON_REAL_E2E=1 npm run e2e -- real-app
import { expect, test } from "@playwright/test";
import fs from "node:fs";
import path from "node:path";
import { closeDriven, type DrivenApp } from "./debug-port";
import { openWorkChat, processesRunning, startApp, welcomedWithChat, type SeededChat } from "./real-app-session";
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

test("the Work chat's terminal runs what is typed in the chat's checkout, and closing the tab ends it", async () => {
  test.setTimeout(240_000);
  let chat!: SeededChat;
  app = await startApp(stub.url, (home) => (chat = welcomedWithChat(home)));
  const { page } = app;
  // The word is only in the fixture: it is on screen only if a shell read the file.
  fs.writeFileSync(path.join(chat.repo, "terminal-fixture.txt"), "quetzal-4471-in-the-fixture\n");
  await openWorkChat(page, stub.url, chat);

  await page.keyboard.press("ControlOrMeta+`");
  const panel = page.getByRole("region", { name: "Bottom panel" });
  const rows = panel.locator(".xterm-rows");
  await expect(rows).toBeVisible({ timeout: 30_000 });
  await panel.getByRole("application", { name: "Terminal" }).click();
  await page.keyboard.type("cat terminal-fixture.txt; echo \"cwd=$(pwd)=end\"");
  await page.keyboard.press("Enter");
  await expect(rows).toContainText("quetzal-4471-in-the-fixture", { timeout: 30_000 });
  // The terminal wraps a long path across rows: compare without the line breaks.
  await expect.poll(async () => (await rows.locator("> div").allTextContents()).join("").replace(/\s+$/gm, ""), { timeout: 30_000 }).toContain(`cwd=${chat.repo}=end`);

  await page.keyboard.type("sleep 86947");
  await page.keyboard.press("Enter");
  await expect.poll(() => processesRunning("sleep\u000086947"), { timeout: 30_000 }).toBeGreaterThan(0);
  await panel.getByRole("button", { name: /^Close / }).first().click();
  await expect.poll(() => processesRunning("sleep\u000086947"), { timeout: 30_000 }).toBe(0);
});
