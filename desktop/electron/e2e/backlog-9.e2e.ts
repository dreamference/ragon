// The parity backlog's B9 end to end (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): two threads on one checkout.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- backlog-9
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { appServers, main, open } from "./backlog-session";
import { projectFolders, workIn } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("B9: a second thread in a checkout where another is working is told which, with Open and a worktree", async () => {
  const { app, page, home, close } = await open();
  try {
    // A turn that runs a few seconds (the stand-in's plan) in the website project, where nothing else works
    // (in fetcher, the stand-in's flaky retry thread is always working).
    const { website } = projectFolders(home);
    await mode(page, "Work");
    await workIn(app, page, website);
    await page.locator(".composer textarea").fill("Fix the retry with a plan.");
    await page.keyboard.press("Enter");
    await expect(page.getByRole("region", { name: "The agent's plan" })).toBeVisible();
    // A new thread in the same folder: the row names the working one.
    await page.keyboard.press("ControlOrMeta+n");
    await workIn(app, page, website);
    const clash = page.locator(".checkout-clash");
    await expect(clash).toContainText("Another chat is working in this checkout: Fix the retry with a plan.");
    await expect(clash.getByRole("button", { name: "Start it in a worktree" })).toBeVisible();
    // A folder where nothing works: nothing to say.
    await workIn(app, page, `${home}/elsewhere`);
    await expect(clash).toHaveCount(0);
    // When the turn ends the row goes.
    await workIn(app, page, website);
    await expect(clash).toHaveCount(0, { timeout: 15_000 });
    expect(appServers(home)).toBe(1);
  } finally {
    await close();
  }
});
