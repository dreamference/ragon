// Settings › Browser, Developer mode (test gap #3219): a preview tab opened while it is on has Chromium's
// developer tools, one opened while it is off has none.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- preview-devtools
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { expect, test, type ElectronApplication, type Page } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open, readPrefs } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

/** Opens `url` in a new preview tab and waits until its page is there. */
async function preview(app: ElectronApplication, page: Page, url: string, title: string): Promise<void> {
  await page.keyboard.press("ControlOrMeta+t");
  const address = page.getByRole("combobox", { name: "Address" });
  await address.fill(url);
  await address.press("Enter");
  await expect(page.getByRole("tab", { name: title })).toBeVisible({ timeout: 20_000 });
  await expect.poll(() => app.windows().some((entry) => entry.url() === url)).toBe(true);
}

/** Whether the tab at `url` shows developer tools, asked of Chromium in the main process. */
const shown = (app: ElectronApplication, url: string) => app.evaluate(({ webContents }, wanted) => webContents.getAllWebContents().find((each) => each.getURL() === wanted)!.isDevToolsOpened(), url);

test("developer tools open for a preview tab only when Settings allowed them before the tab was opened (#3219)", async () => {
  const server = http.createServer((request, response) => {
    response.setHeader("content-type", "text/html");
    response.end(`<!doctype html><title>Page ${request.url!.slice(1)}</title><h1>Hello</h1>`);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`;
  const { app, page, home, close } = await open();
  try {
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "Compress the hero" }).click();
    const tools = page.getByRole("button", { name: "Developer tools", exact: true });

    await preview(app, page, `${base}before`, "Page before");
    await expect(page.getByRole("button", { name: "Copy the address" })).toBeVisible();
    await expect(tools).toHaveCount(0);

    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("region", { name: "Settings" });
    await settings.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Browser", exact: true }).click();
    const allow = settings.getByRole("checkbox", { name: "Developer tools for the preview tab" });
    await expect(allow).not.toBeChecked();
    await allow.click();
    await expect.poll(() => readPrefs(home).previewDevTools).toBe(true);
    await page.keyboard.press("Escape");

    // The tab from before keeps what it was opened with, whatever its button says and whoever asks Chromium.
    await page.getByRole("tab", { name: "Page before" }).click();
    await tools.click();
    await app.evaluate(({ webContents }, wanted) => webContents.getAllWebContents().find((each) => each.getURL() === wanted)!.openDevTools({ mode: "detach" }), `${base}before`);

    await preview(app, page, `${base}after`, "Page after");
    expect(await shown(app, `${base}after`)).toBe(false);
    await tools.click();
    await expect.poll(() => shown(app, `${base}after`)).toBe(true);
    expect(await shown(app, `${base}before`)).toBe(false);
  } finally {
    await close();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});
