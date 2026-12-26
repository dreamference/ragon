// The preview tab's Back, Forward, Reload and Copy the address (test gaps #3429 and #3431), pressed in the
// real app over two pages served on loopback. Developer tools is preview-devtools.e2e.ts. Copy the address
// is a case of its own: it writes the clipboard, so it runs only where that is nobody's (private-clipboard.ts).
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- preview-toolbar
import fs from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open } from "./backlog-session";
import { needsOwnClipboard, type OwnClipboard } from "./private-clipboard";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

/** The app with its preview on page one and then page two, both from a server of the test's own. */
async function twoPages(own?: OwnClipboard) {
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
  const { app, page, close } = await open(own ? { args: own.args, env: own.env } : {});
  const end = async () => {
    await close();
    await new Promise<void>((resolve) => server.close(() => resolve()));
  };
  try {
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "Compress the hero" }).click();
    await page.keyboard.press("ControlOrMeta+t");
    const address = page.getByRole("combobox", { name: "Address" });

    await address.fill(`${base}one`);
    await address.press("Enter");
    await expect(page.getByRole("tab", { name: "Page one" })).toBeVisible({ timeout: 20_000 });
    await address.fill(`${base}two`);
    await address.press("Enter");
    await expect(page.getByRole("tab", { name: "Page two" })).toBeVisible({ timeout: 20_000 });
  } catch (error) {
    await end();
    throw error;
  }
  // The window has Back and Forward of its own: these are the preview tab's.
  return { app, page, base, served, toolbar: page.locator(".preview-tools"), end };
}

test("Back, Forward and Reload move the previewed page (#3429)", async () => {
  const { app, page, base, served, toolbar, end } = await twoPages();
  /** The addresses of the pages from this server that Chromium has, asked in the main process. */
  const previewed = () => app.evaluate(({ webContents }, wanted) => webContents.getAllWebContents().map((each) => each.getURL()).filter((url) => url.startsWith(wanted)), base);
  try {
    const back = toolbar.getByRole("button", { name: "Back", exact: true });
    const forward = toolbar.getByRole("button", { name: "Forward", exact: true });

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
  } finally {
    await end();
  }
});

test("Copy the address puts the preview's present address on the clipboard (#3431)", async () => {
  const own = await needsOwnClipboard();
  try {
    const { app, base, toolbar, end } = await twoPages(own);
    try {
      // The present address, not the one the tab was opened with.
      await app.evaluate(({ clipboard }) => clipboard.writeText("not copied yet"));
      await toolbar.getByRole("button", { name: "Copy the address" }).click();
      await expect.poll(() => app.evaluate(({ clipboard }) => clipboard.readText())).toBe(`${base}two`);
    } finally {
      await end();
    }
  } finally {
    await own.end();
  }
});
