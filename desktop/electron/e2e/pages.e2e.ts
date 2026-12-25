// The non-chat pages (app-ui wave 3, cards of area Pages): Scheduled is a page with six task templates of
// our own, each filling "Schedule a task" and queuing nothing until Create; Customize shows skills and
// plugins as cards. Needs a display and the Vite build (`npm run package` first).
//   npm run e2e -- pages
import fs from "node:fs";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeLeftovers, mode } from "./apps";
import { main, open } from "./backlog-session";
import { projectFolders, received, runs } from "./stand-in";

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
    // New task and Run now stand in the sidebar; the page repeats them only while the sidebar is away.
    await expect(view.getByRole("button", { name: "New task" })).toBeHidden();
    await expect(view.getByRole("button", { name: "Run now" })).toBeHidden();
    await page.keyboard.press("ControlOrMeta+b");
    await expect(view.getByRole("button", { name: "Run now" })).toBeVisible();
    await page.keyboard.press("ControlOrMeta+b");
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

    await page.getByRole("navigation", { name: "Scheduled sidebar" }).getByRole("button", { name: "New task" }).click();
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

test("Scheduled: under the title stands one line, and the timer's note comes after the templates (tracker #79)", async () => {
  const { page, close } = await open({});
  try {
    await page.getByRole("button", { name: /Scheduled/ }).click();
    const view = page.getByRole("region", { name: "Scheduled" });
    const note = view.locator(".night-timer");
    await note.waitFor();
    await expect(view.locator(".page-hero p")).toHaveCount(1);
    const [grid, at] = [(await view.locator(".template-grid").boundingBox())!, (await note.boundingBox())!];
    expect(at.y).toBeGreaterThanOrEqual(grid.y + grid.height);
    expect(at.height, "the note is one line").toBeLessThanOrEqual(24);
  } finally { await close(); }
});
test("Scheduled stays selected in the rail and filters upcoming tasks", async () => {
  const { page, close } = await open({
    prepare(home) {
      fs.writeFileSync(path.join(home, "repeating.json"), JSON.stringify([{
        id: "r000000000001", repo: projectFolders(home).fetcher, task: "Review draft docs",
        cadence: "daily", created: "2015-10-21T12:00:00Z",
      }]));
    },
  });
  const rail = page.getByRole("navigation", { name: "Spaces" });
  try {
    const scheduled = rail.getByRole("button", { name: "Scheduled" });
    await scheduled.click();
    await expect(scheduled).toHaveAttribute("aria-current", "page");
    const view = page.getByRole("region", { name: "Scheduled" });
    await expect(view.getByRole("button", { name: "Close", exact: true })).toHaveCount(0);
    const sidebar = page.locator(".page-side");
    const repeat = sidebar.getByRole("button", { name: /Review draft docs/ });
    await expect(repeat).toBeVisible();
    const filter = sidebar.getByRole("combobox", { name: "Filter upcoming tasks" });
    await filter.selectOption("queued");
    await expect(repeat).toHaveCount(0);
    await expect(sidebar).toContainText("No task of this kind");
    await filter.selectOption("repeating");
    await expect(repeat).toBeVisible();
    await rail.getByRole("button", { name: "Customize" }).click();
    await expect(view).toHaveCount(0);
  } finally {
    await close();
  }
});

test("Customize: the tools stand on the title's line, tabs and cards start at the title's edge, the banner has the measured size (tracker #79)", async () => {
  const { app, page, close } = await open({});
  try {
    await page.getByRole("button", { name: "Customize" }).click();
    const view = page.getByRole("region", { name: "Skills and tools" });
    const box = async (selector: string) => (await view.locator(selector).first().boundingBox())!;
    const title = await box(".page-title h2");
    const banner = await view.locator(".page-banner").evaluate((element) => {
      const size = (selector: string) => { const { width, height } = element.querySelector(selector)!.getBoundingClientRect(); return [width, height]; };
      return { icon: size("svg"), dismiss: size("button.icon"), add: size(".page-add")[1], note: getComputedStyle(element.querySelector("p")!).fontSize };
    });
    expect(banner).toEqual({ icon: [24, 24], dismiss: [28, 28], add: 28, note: "13px" });
    await view.getByRole("button", { name: "Plugins", exact: true }).click();
    const tools = await box(".page-tools");
    expect(Math.abs(tools.y + tools.height / 2 - title.y - title.height / 2), "the tools are off the title's line").toBeLessThanOrEqual(2);
    // The same with wider letters, as another machine's fonts have them (tracker #2666).
    await view.locator(".page-title p").evaluate((element) => { element.style.letterSpacing = "3px"; });
    const wide = await box(".page-tools");
    expect(Math.abs(wide.y + wide.height / 2 - title.y - title.height / 2), "wide letters push the tools off the title's line").toBeLessThanOrEqual(2);
    expect((await box(".review-scopes button")).x, "the tabs").toBe(title.x);
    expect((await view.locator(".review-scopes button").evaluateAll((all) => all.map((one) => { const s = getComputedStyle(one); return `${s.fontSize} ${s.fontWeight} ${getComputedStyle(one.parentElement!).columnGap}`; }))).filter((look) => look !== "13px 500 4px")).toEqual([]);
    // And in a small window: 1024 px is the width of the smallest screen.
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(1024, 720));
    await expect.poll(() => page.evaluate(() => innerWidth)).toBe(1024);
    const small = await box(".page-tools");
    const heading = await box(".page-title h2");
    expect(Math.abs(small.y + small.height / 2 - heading.y - heading.height / 2), "a small window pushes the tools off the title's line").toBeLessThanOrEqual(2);
  } finally { await close(); }
});
test("Customize header opens marketplace controls and refreshes the real list", async () => {
  const { page, home, close } = await open({});
  try {
    await page.getByRole("button", { name: "Customize" }).click();
    const view = page.getByRole("region", { name: "Skills and tools" });
    await expect(view).not.toContainText("~/");
    await view.getByRole("button", { name: "Plugins", exact: true }).click();
    const header = view.locator("header");
    await expect(header.getByRole("searchbox", { name: "Search plugins" })).toBeVisible();
    const source = view.getByRole("textbox", { name: "Marketplace source" });
    await header.getByRole("button", { name: "Add a plugin or a server" }).click();
    await page.getByRole("menuitem", { name: "Add a marketplace" }).click();
    await expect(source).toBeVisible();
    await expect(view.getByRole("heading", { name: "Team tools" })).toBeVisible();
    const listCalls = () => received(home).filter((request) => request.method === "plugin/list").length;
    const before = listCalls();
    await header.getByRole("button", { name: "Refresh" }).click();
    await expect.poll(listCalls).toBeGreaterThan(before);
  } finally {
    await close();
  }
});

test("The activity options and rail use their updated hit areas", async () => {
  const { page, close } = await open({});
  try {
    const rail = page.getByRole("navigation", { name: "Spaces" });
    await expect(rail.getByRole("button", { name: "Scheduled" })).toHaveCSS("width", "36px");
    await page.getByRole("button", { name: "View activity" }).click();
    const bell = page.getByRole("button", { name: "Turn off activity view" });
    await expect(bell).toHaveCSS("width", "28px");
    const options = page.getByRole("region", { name: "Activity" }).getByRole("button", { name: "More" });
    await expect(options).toHaveCSS("width", "24px");
    await options.click();
    await expect(page.getByRole("menu", { name: "Activity options" })).toBeVisible();
  } finally {
    await close();
  }
});
