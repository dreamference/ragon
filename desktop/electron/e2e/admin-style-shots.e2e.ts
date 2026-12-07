// Pictures of the app's settings page for the Admin style comparison: light and dark, 1440x900 and 390x844.
// Not an assertion test: it skips unless SHOTS_OUT names a folder. Needs the Vite build (`npm run package` first).
//   SHOTS_OUT=/tmp/shots SHOTS_LABEL=after E2E_HEADLESS=1 DISPLAY=:0 npm run e2e -- admin-style-shots
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open } from "./backlog-session";

const out = process.env.SHOTS_OUT;
test.skip(!out || !fs.existsSync(main), "SHOTS_OUT and the Vite build are needed");
test.afterAll(closeLeftovers);

test("settings page pictures", async () => {
  test.setTimeout(180_000);
  const { app, page, close } = await open();
  try {
    fs.mkdirSync(out!, { recursive: true });
    for (const [width, height] of [[1440, 900], [390, 844]]) {
      await app.evaluate(({ BrowserWindow }, size) => {
        const win = BrowserWindow.getAllWindows()[0];
        win.setMinimumSize(1, 1);
        win.setContentSize(size.width, size.height);
      }, { width, height });
      for (const scheme of ["light", "dark"] as const) {
        // The theme preference is "system": the platform's own scheme drives it, as for a user.
        await app.evaluate(({ nativeTheme }, theme) => { nativeTheme.themeSource = theme; }, scheme);
        await page.waitForTimeout(500);
        await page.keyboard.press("ControlOrMeta+,");
        await expect(page.getByRole("region", { name: "Settings" })).toBeVisible();
        await page.screenshot({ path: `${out}/${process.env.SHOTS_LABEL ?? "shot"}-${scheme}-${width}x${height}-app-settings.png` });
        await page.keyboard.press("Escape");
      }
    }
  } finally {
    await close();
  }
});
