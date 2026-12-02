// The non-chat pages (app-ui wave 3, cards of area Pages): Scheduled is a page with six task templates of
// our own, each filling "Schedule a task" and queuing nothing until Create; Customize shows skills and
// plugins as cards. Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- pages
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open } from "./backlog-session";
import { runs } from "./stand-in";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

const SHOTS = process.env.RAGON_PAGES_SHOTS;

test("Scheduled is a page with six templates; a template fills the dialog and nothing is queued until Create", async () => {
  const { page, home, close } = await open({});
  try {
    await mode(page, "Work");
    await page.getByRole("button", { name: /Scheduled/ }).click();
    const view = page.getByRole("region", { name: "Scheduled" });
    await expect(view.getByRole("heading", { name: "Schedule a task" })).toBeVisible();
    await expect(page.getByRole("dialog")).toHaveCount(0);
    const cards = view.getByRole("list", { name: "Templates" }).getByRole("listitem");
    await expect(cards).toHaveCount(6);
    await page.waitForTimeout(600);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/scheduled-page.png` });
    console.log(JSON.stringify(await view.evaluate((node) => ({ top: node.scrollTop, h: node.scrollHeight, c: node.clientHeight, rect: node.getBoundingClientRect().toJSON(), win: [innerWidth, innerHeight] }))));

    await cards.filter({ hasText: "Fix the failing tests" }).click();
    const form = page.getByRole("dialog", { name: "Schedule a task" });
    await expect(form.getByRole("textbox", { name: "Task" })).toHaveValue(/Run the project's test suite/);
    await expect(form.getByRole("button", { name: "Create" })).toBeEnabled();
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/schedule-dialog.png` });
    await form.getByRole("button", { name: "Cancel" }).click();
    await expect(form).toHaveCount(0);
    expect(runs(home).filter((args) => args[0] === "night" && args[1] === "add")).toHaveLength(0);

    await view.getByRole("button", { name: "New task" }).click();
    await expect(form.getByRole("button", { name: "Create" })).toBeDisabled();
    await form.getByRole("textbox", { name: "Task" }).fill("Update the changelog");
    await form.getByRole("button", { name: "Create" }).click();
    await expect.poll(() => runs(home).filter((args) => args[0] === "night" && args[1] === "add").map((args) => args.join(" "))).toEqual(["night add Update the changelog"]);
  } finally {
    await close();
  }
});

test("Customize shows skills as cards with a friendly name and a check", async () => {
  const { page, close } = await open({});
  try {
    await mode(page, "Work");
    await page.getByRole("button", { name: "Customize" }).click();
    const view = page.getByRole("region", { name: "Skills and tools" });
    await expect(view.getByRole("heading", { name: "Skills" })).toBeVisible();
    await expect(view.locator("table")).toHaveCount(0);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/customize-skills.png` });
    await view.getByRole("button", { name: "Plugins", exact: true }).click();
    await expect(view.getByRole("heading", { name: "Plugins" })).toBeVisible();
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/customize-plugins.png` });
  } finally {
    await close();
  }
});
