// The parity backlog's B6 end to end (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): the first run.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- backlog-6
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { installKindFile } from "../src/nodes";
import { closeLeftovers } from "./apps";
import { appServers, main, open, prefsFile, readPrefs } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

/** The start screen as the real page renders it: heading, chooser chips and composer, none of the removed pieces. */
async function expectBareStartScreen(page: import("@playwright/test").Page) {
  // RAGON_SHOTS_DIR (with RAGON_SHOTS_TAG) saves the start screen at desktop and phone width before the checks.
  const shots = process.env.RAGON_SHOTS_DIR;
  if (shots) {
    fs.mkdirSync(shots, { recursive: true });
    for (const [name, width, height] of [["desktop", 1440, 900], ["phone", 390, 844]] as const) {
      await page.setViewportSize({ width, height });
      await page.waitForTimeout(400);
      await page.screenshot({ path: path.join(shots, `${process.env.RAGON_SHOTS_TAG ?? "after"}-${name}.png`) });
    }
    await page.setViewportSize({ width: 1440, height: 900 });
  }
  await expect(page.getByRole("heading", { name: "Ask Ragon" })).toBeVisible();
  await expect(page.locator(".project-chip")).toBeVisible();
  await expect(page.locator(".location-chip")).toBeVisible();
  await expect(page.locator(".composer textarea")).toBeVisible();
  await expect(page.getByRole("region", { name: "Getting started" })).toHaveCount(0);
  await expect(page.locator(".getting-started, .home-suggestions")).toHaveCount(0);
  const body = (await page.locator("body").innerText()).replace(/\s+/g, " ");
  for (const gone of ["Getting started", "Find the node", "Pick a folder", "Run your first task", "Explain this codebase", "Find and fix a bug", "Write tests", "Attach images or files", "paste a screenshot"]) {
    expect(body).not.toContain(gone);
  }
}

test("B6: the first run names the ways in once, to someone with no threads; a thread with no folder starts from it", async () => {
  const { page, home, close } = await open({
    env: { RAGON_STAND_IN_EMPTY: "1" }, waitForThreads: false,
    // On a Mac or Windows box with the node installed, a home without the installer's answer is asked it first.
    prepare: (scratch) => {
      fs.mkdirSync(path.dirname(installKindFile(scratch)), { recursive: true });
      fs.writeFileSync(installKindFile(scratch), "first\n");
    },
  });
  try {
    const welcome = page.getByRole("dialog", { name: "Welcome to Ragon" });
    await expect(welcome).toBeVisible();
    // Owner answer 10: steps with a Continue button; Continue waits for a choice.
    await expect(welcome.getByRole("button", { name: "Continue" })).toBeDisabled();
    await welcome.getByRole("radio", { name: /Bring over another agent's setup/ }).click();
    await welcome.getByRole("button", { name: "Continue" }).click();
    await expect(welcome).toContainText("/airgapped on");
    await welcome.getByRole("button", { name: "Continue" }).click();
    await expect(welcome).not.toContainText("Getting started");
    await welcome.getByRole("button", { name: "Start" }).click();
    await expect(welcome).toHaveCount(0);
    await expect(page.getByRole("region", { name: "Settings" }).getByRole("heading", { name: "Import", exact: true })).toBeVisible();
    await page.keyboard.press("Escape");
    // The home screen has no Getting started card, no suggestion chips and no attach sentence.
    await expectBareStartScreen(page);
    expect(readPrefs(home)).not.toHaveProperty("gettingStarted");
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

test("an old profile that stored the Getting started state opens to the same bare start screen", async () => {
  const { page, close } = await open({
    prepare: (dir) => {
      fs.mkdirSync(path.dirname(prefsFile(dir)), { recursive: true });
      fs.writeFileSync(prefsFile(dir), JSON.stringify({ welcomed: true, gettingStarted: "open" }));
    },
  });
  try {
    await expectBareStartScreen(page);
    await page.reload();
    await page.getByRole("button", { name: "Mode", exact: true }).waitFor();
    await expectBareStartScreen(page);
  } finally {
    await close();
  }
});
