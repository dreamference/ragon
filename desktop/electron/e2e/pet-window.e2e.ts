// Settings › Pets, "Show the pet" (tracker #3237): the packaged main process and page against the
// scripted stand-in. The switch opens the pet's own window and closes it again.
// Needs a display (or E2E_HEADLESS=1) and the Vite build (`npm run package` first).
//   npm run e2e -- pet-window
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open, readPrefs } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("Show the pet opens the pet's window, and switching it off closes that window", async () => {
  const { app, page, home, close } = await open();
  try {
    const petWindows = () => app.windows().filter((window) => window.url().endsWith("#pet"));
    expect(petWindows()).toHaveLength(0);
    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("region", { name: "Settings" });
    await settings.getByRole("button", { name: "Mini & Pets" }).click();
    const show = settings.getByLabel("Show the pet");
    await expect(show).not.toBeChecked();

    await show.click();
    await expect.poll(() => petWindows().length).toBe(1);
    // The window draws the pet itself, not another copy of the app.
    await expect(petWindows()[0].locator(".pet")).toBeVisible();
    await expect(petWindows()[0].locator(".composer")).toHaveCount(0);
    await expect.poll(() => readPrefs(home).petShown).toBe(true);
    await expect(show).toBeChecked();

    await show.click();
    await expect.poll(() => petWindows().length).toBe(0);
    await expect.poll(() => readPrefs(home).petShown).toBe(false);
    await expect(show).not.toBeChecked();
  } finally {
    await close();
  }
});
