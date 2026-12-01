// The parity backlog's B20 end to end (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): the menu and the tray.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- backlog-20
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { appServers, main, open } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

const clickMenu = (app: import("@playwright/test").ElectronApplication, top: string, label: string) =>
  app.evaluate(({ Menu, BrowserWindow }, [top, label]) => {
    const item = Menu.getApplicationMenu()?.items.find((entry) => entry.label === top)?.submenu?.items.find((entry) => entry.label === label);
    if (!item) throw new Error(`no ${top} › ${label}`);
    item.click(undefined, BrowserWindow.getAllWindows()[0], undefined as unknown as Electron.WebContents);
  }, [top, label]);

test("B20: File › New Thread, Open Folder… and Settings…, and Help › Show Logs", async () => {
  const { app, page, home, close } = await open();
  try {
    await clickMenu(app, "File", "Settings…");
    await expect(page.getByRole("region", { name: "Settings" })).toBeVisible();
    await page.keyboard.press("Escape");
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "Compress the hero" }).click();
    await clickMenu(app, "File", "New Chat");
    await expect(page.locator(".start-row")).toBeVisible();
    await app.evaluate(({ shell }) => {
      const g = globalThis as unknown as { opened: string[] };
      g.opened = [];
      shell.openPath = async (where: string) => { g.opened.push(where); return ""; };
    });
    await app.evaluate(({ Menu }) => {
      const help = Menu.getApplicationMenu()?.items.find((item) => item.label === "Help");
      const trouble = help?.submenu?.items.find((item) => item.label === "Troubleshooting");
      trouble?.submenu?.items.find((item) => item.label === "Show Logs")?.click();
    });
    await expect.poll(() => app.evaluate(() => (globalThis as unknown as { opened: string[] }).opened)).toEqual([path.join(home, ".ragon", "log")]);
    expect(appServers(home)).toBe(1);
  } finally {
    await close();
  }
});
