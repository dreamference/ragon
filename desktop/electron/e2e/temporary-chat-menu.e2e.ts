// File > New Temporary Chat in the app's own menu (test gap #3138): the main process tells the window, and
// the question asked there is one the server keeps nothing of.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- temporary-chat-menu
import fs from "node:fs";
import { expect, test, type ElectronApplication } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open } from "./backlog-session";
import { received } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

/** Clicks an entry of the File menu, the way the system's menu bar does. */
const fromFile = (app: ElectronApplication, label: string) => app.evaluate(({ BrowserWindow, Menu }, wanted) => {
  const entry = Menu.getApplicationMenu()?.items.find((item) => item.label === "File")?.submenu?.items.find((item) => item.label === wanted);
  if (!entry) throw new Error(`the File menu has no ${wanted}`);
  entry.click(undefined, BrowserWindow.getAllWindows()[0], undefined);
}, label);

for (const from of ["Ask", "Work"] as const) {
  test(`File > New Temporary Chat, chosen in ${from}, starts a question that is not kept (#3138)`, async () => {
    const { app, page, home, close } = await open();
    try {
      await mode(page, from);
      const banner = page.locator(".incognito-banner");
      await expect(banner).toHaveCount(0);
      const before = received(home).filter((line) => line.method === "thread/start").length;

      await fromFile(app, "New Temporary Chat");
      await expect(banner).toBeVisible();
      await page.locator(".composer textarea").fill("do not keep this");
      await page.locator(".composer textarea").press("Enter");

      await expect.poll(() => received(home).filter((line) => line.method === "turn/start").length).toBe(1);
      const lines = received(home), started = lines.filter((line) => line.method === "thread/start").slice(before);
      expect(started.map((line) => line.params?.ephemeral)).toEqual([true]);
      expect(lines.find((line) => line.method === "turn/start")!.params).toMatchObject({ input: [{ type: "text", text: "do not keep this" }] });
      await expect(page.locator(".thread", { hasText: "do not keep this" })).toHaveCount(0);
    } finally {
      await close();
    }
  });
}
