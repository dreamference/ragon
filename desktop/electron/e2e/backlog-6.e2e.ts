// The parity backlog's B6 end to end (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): the first run.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- backlog-6
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { appServers, main, open, readPrefs } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("B6: the first run names the ways in once, to someone with no threads; a thread with no folder starts from it", async () => {
  const { page, home, close } = await open({ env: { RAGON_STAND_IN_EMPTY: "1" }, waitForThreads: false });
  try {
    const welcome = page.getByRole("dialog", { name: "Welcome to Ragon" });
    await expect(welcome).toBeVisible();
    // Owner answer 10: steps with a Continue button; Continue waits for a choice.
    await expect(welcome.getByRole("button", { name: "Continue" })).toBeDisabled();
    await welcome.getByRole("radio", { name: /Bring over another agent's setup/ }).click();
    await welcome.getByRole("button", { name: "Continue" }).click();
    await expect(welcome).toContainText("/airgapped on");
    await welcome.getByRole("button", { name: "Continue" }).click();
    await expect(welcome).toContainText("Getting started");
    await welcome.getByRole("button", { name: "Start" }).click();
    await expect(welcome).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Settings" }).getByRole("heading", { name: "Import" })).toBeVisible();
    await page.keyboard.press("Escape");
    // The home screen carries the collapsible checklist with our steps.
    const started = page.getByRole("region", { name: "Getting started" });
    await expect(started).toContainText("Find the node");
    await expect(started).toContainText("Pick a folder");
    await expect(started).toContainText("Run your first task");
    await started.getByRole("button", { name: /^Getting started/ }).click();
    await expect(started.getByRole("listitem")).toHaveCount(0);
    await expect.poll(() => readPrefs(home).gettingStarted).toBe("collapsed");
    await expect.poll(() => readPrefs(home).welcomed).toBe(true);
    // Seen once: a reload does not show it again.
    await page.reload();
    await page.getByRole("button", { name: "Mode", exact: true }).waitFor();
    await expect(page.getByRole("dialog", { name: "Welcome to Ragon" })).toHaveCount(0);
    expect(appServers(home)).toBe(1);
  } finally {
    await close();
  }
});
