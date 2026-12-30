// The parity backlog's B21 end to end (specs/DREAMFERENCE_RAGON_DESKTOP.md §16): subagent marks.
// Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- backlog-21
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { appServers, main, open } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("B21: each subagent has one mark, the same in the panel and on the sidebar row of the thread that started it", async () => {
  const { page, home, close } = await open();
  try {
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "flaky retry" }).click();
    const panel = page.getByLabel("Subagents", { exact: true });
    await expect(panel).toContainText("1 of 2 working");
    const marks = panel.locator(".subagent .agent-mark");
    await expect(marks).toHaveCount(2);
    const working = panel.locator(".subagent", { has: page.locator(".running") }).locator(".agent-mark");
    const glyph = await working.textContent();
    const colour = await working.evaluate((element) => getComputedStyle(element).color);
    // The sidebar row of the thread shows its working subagent's mark, the same glyph and colour.
    const row = page.locator(".thread-row", { hasText: "flaky retry" }).first().locator(".agent-mark");
    await expect(row).toHaveCount(1);
    await expect(row).toHaveText(glyph ?? "");
    expect(await row.evaluate((element) => getComputedStyle(element).color)).toBe(colour);
    expect(appServers(home)).toBe(1);
  } finally {
    await close();
  }
});

test("bug #5757: a large agent list keeps the composer and transcript in view", async () => {
  const { page, close } = await open({ env: { RAGON_STAND_IN_LONG_AGENT_LIST: "1" } });
  try {
    await page.setViewportSize({ width: 1100, height: 640 });
    await mode(page, "Work");
    await page.locator(".thread", { hasText: "flaky retry" }).click();
    const pane = page.locator(".thread-pane");
    const panel = pane.getByLabel("Subagents", { exact: true });
    const composer = pane.locator(".composer textarea");
    await expect(panel.locator(".subagent")).toHaveCount(42);
    await page.getByRole("button", { name: /^(Deny|Decline)$/ }).click();
    await expect(pane.locator(".approval-host")).toHaveCount(0);
    await expect(composer).toBeVisible();

    test.fail(true, "bug #5757: the unbounded subagent list crowds out the thread");
    expect((await pane.locator(".turns").boundingBox())!.height).toBeGreaterThan(100);
    await expect(composer).toBeInViewport({ ratio: 1 });
    expect(await panel.evaluate((element) => element.scrollHeight > element.clientHeight)).toBe(true);
    await panel.getByRole("button", { name: "Open", exact: true }).last().focus();
    await expect(panel.getByRole("button", { name: "Open", exact: true }).last()).toBeInViewport();
  } finally {
    await close();
  }
});
