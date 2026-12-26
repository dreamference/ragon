// The preview tab's Back, Forward, Reload and Copy the address (test gaps #3429 and #3431), pressed in the
// real app over two pages served on loopback. Developer tools is preview-devtools.e2e.ts.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- preview-toolbar
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("Back, Forward and Reload move the previewed page, and Copy the address puts its present address on the clipboard (#3429, #3431)", async () => {
  /** How often each page was asked for: a reload is one more. */
  const served: Record<string, number> = { "/one": 0, "/two": 0 };
  const server = http.createServer((request, response) => {
    if (request.url! in served) served[request.url!] += 1;
    response.setHeader("content-type", "text/html");
    response.setHeader("cache-control", "no-store");
    response.end(`<!doctype html><title>Page ${request.url!.slice(1)}</title><h1>Hello</h1>`);
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const base = `http://127.0.0.1:${(server.address() as AddressInfo).port}/`;
  const { app, page, close } = await open();
  /** The addresses of the pages from this server that Chromium has, asked in the main process. */
  const previewed = () => app.evaluate(({ webContents }, wanted) => webContents.getAllWebContents().map((each) => each.getURL()).filter((url) => url.startsWith(wanted)), base);
  try {
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "Compress the hero" }).click();
    await page.keyboard.press("ControlOrMeta+t");
    const address = page.getByRole("combobox", { name: "Address" });
    // The window has Back and Forward of its own: these are the preview tab's.
    const toolbar = page.locator(".preview-tools");
    const back = toolbar.getByRole("button", { name: "Back", exact: true });
    const forward = toolbar.getByRole("button", { name: "Forward", exact: true });

    await address.fill(`${base}one`);
    await address.press("Enter");
    await expect(page.getByRole("tab", { name: "Page one" })).toBeVisible({ timeout: 20_000 });
    await address.fill(`${base}two`);
    await address.press("Enter");
    await expect(page.getByRole("tab", { name: "Page two" })).toBeVisible({ timeout: 20_000 });

    await back.click();
    await expect.poll(previewed).toEqual([`${base}one`]);
    await expect(page.getByRole("tab", { name: "Page one" })).toBeVisible();
    await forward.click();
    await expect.poll(previewed).toEqual([`${base}two`]);
    await expect(page.getByRole("tab", { name: "Page two" })).toBeVisible();

    const before = served["/two"];
    await toolbar.getByRole("button", { name: "Reload", exact: true }).click();
    await expect.poll(() => served["/two"]).toBe(before + 1);
    expect(await previewed()).toEqual([`${base}two`]);

    // The present address, not the one the tab was opened with.
    await app.evaluate(({ clipboard }) => clipboard.writeText("not copied yet"));
    await toolbar.getByRole("button", { name: "Copy the address" }).click();
    await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText())).toBe(`${base}two`);
  } finally {
    await close();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
});
