// Settings › Pets, "Show the pet" (tracker #3237): the packaged main process and page against the
// scripted stand-in. The switch opens the pet's own window and closes it again; Size resizes that window (#3413).
// Needs a display (or E2E_HEADLESS=1) and the Vite build (`npm run package` first).
//   npm run e2e -- pet-window
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test, type ElectronApplication, type Page } from "@playwright/test";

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

test("Pet size resizes the pet's window from its bottom right corner, and a new start keeps it", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-pet-size-"));
  // Wayland tells a program no window's position (both read 0): on Linux the corner is measured under X11.
  const args = process.platform === "linux" && !process.env.E2E_HEADLESS ? ["--ozone-platform=x11"] : [];
  const corner = async (app: ElectronApplication) => app.evaluate(({ BrowserWindow }) => {
    const pets = BrowserWindow.getAllWindows().filter((window) => window.webContents.getURL().endsWith("#pet"));
    if (pets.length !== 1) return null;
    const { x, y, width, height } = pets[0].getBounds();
    return { width, height, right: x + width, bottom: y + height };
  });
  const petSettings = async (page: Page) => {
    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("region", { name: "Settings" });
    await settings.getByRole("button", { name: "Mini & Pets" }).click();
    return settings;
  };
  try {
    const first = await open({ home, args });
    try {
      const settings = await petSettings(first.page);
      const size = settings.getByLabel("Pet size");
      await expect(size).toHaveValue("medium");
      await settings.getByLabel("Show the pet").click();
      await expect.poll(async () => (await corner(first.app))?.width).toBe(104);
      const { right, bottom } = (await corner(first.app))!;
      for (const [name, side] of [["Large", 144], ["Mini", 72], ["Medium", 104], ["Large", 144]] as const) {
        await size.selectOption({ label: name });
        await expect.poll(() => corner(first.app), name).toEqual({ width: side, height: side, right, bottom });
      }
      await expect.poll(() => readPrefs(home).petSize).toBe("large");
    } finally {
      await first.close();
    }
    // Either window may be the first one now: the main window is the one that is not the pet's.
    const again = await open({ home, args, waitForThreads: false });
    try {
      await expect.poll(async () => { const at = await corner(again.app); return at && [at.width, at.height]; }).toEqual([144, 144]);
      await expect.poll(() => again.app.windows().length).toBe(2);
      const mainWindow = again.app.windows().find((window) => !window.url().endsWith("#pet"))!;
      await mainWindow.locator(".thread", { hasText: "GB10" }).waitFor({ timeout: 30_000 });
      await expect((await petSettings(mainWindow)).getByLabel("Pet size")).toHaveValue("large");
    } finally {
      await again.close();
    }
  } finally {
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
  }
});
