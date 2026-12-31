// Stage 2 of specs/DREAMFERENCE_APP_UI_MATCH.md (R11-R16, R25-R27), end to end: the navigation of the app
// against the scripted stand-in for `ragon app-server` (stand-in.ts). Selectors are accessible names,
// so the checks survive restyling. With RAGON_LOOK_DIR set it saves a picture of each screen there.
// Needs a display (a private Xvfb is enough) and the Vite build (`npm run package` first).
//   npm run e2e -- ui-nav
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeApp, closeLeftovers, launch } from "./apps";
import { projectFolders, writeStandIn } from "./stand-in";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");
const out = process.env.RAGON_LOOK_DIR;

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

async function open() {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-uimatch-"));
  const codexHome = path.join(home, ".ragon");
  const askRoot = path.join(codexHome, "ask");
  const { fetcher, website } = projectFolders(home);
  for (const folder of [path.join(askRoot, "q-1a2b3c"), fetcher, website]) fs.mkdirSync(folder, { recursive: true });
  const ragon = writeStandIn(home, askRoot);
  const app = await launch({ args: [main], env: { ...process.env, HOME: home, CODEX_HOME: codexHome, RAGON_BIN: ragon, RAGON_HIDDEN: "1" } });
  const page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.setContentSize(1440, 900));
  await page.locator(".thread", { hasText: "GB10" }).waitFor({ timeout: 30_000 });
  const shoot = async (name: string) => {
    if (!out) return;
    fs.mkdirSync(out, { recursive: true });
    await page.screenshot({ path: path.join(out, name) });
  };
  return { app, page, home, shoot, close: () => closeApp(app) };
}


const menuLabels = (app: Awaited<ReturnType<typeof open>>["app"], name: string) =>
  app.evaluate(({ Menu }, name) => {
    const top = Menu.getApplicationMenu()?.items.find((item) => item.label === name);
    return (top?.submenu?.items ?? []).filter((item) => item.type !== "separator").map((item) => `${item.label}|${item.accelerator ?? ""}`);
  }, name);

test("R11: the rail holds Home, Scheduled, Customize, More, then the avatar; More lists Activity with a Pin that puts it on the rail", async () => {
  const { page, shoot, close } = await open();
  try {
    const rail = page.getByRole("navigation", { name: "Spaces" });
    const names = await rail.getByRole("button").evaluateAll((list) => list.map((button) => button.getAttribute("aria-label") ?? ""));
    expect(names).toEqual(["Home", "Scheduled", "Customize", "More", "Account"]);
    await expect(rail.getByRole("button", { name: "Code review" })).toHaveCount(0);
    await rail.getByRole("button", { name: "More" }).click();
    const menu = page.getByRole("menu", { name: "More" });
    await expect(menu.getByRole("menuitem", { name: "Activity" })).toBeVisible();
    await shoot("nav-more.png");
    await menu.getByRole("button", { name: "Pin" }).first().click();
    await expect(rail.getByRole("button", { name: "Activity" })).toBeVisible();
  } finally {
    await close();
  }
});

test("R12, R13: the sidebar's headings are Projects then Recents; the bell turns the sidebar into the activity view and back", async () => {
  test.fail(process.platform === "darwin", "bug #6692: the spec assumes Linux");
  const { page, shoot, close } = await open();
  try {
    await page.getByRole("button", { name: "Mode", exact: true }).click();
    await page.getByRole("menuitemradio", { name: /^Work/ }).click();
    const sidebar = page.locator(".sidebar-body");
    await expect(sidebar.getByRole("heading", { name: "Recents" })).toBeVisible();
    const headings = (await sidebar.getByRole("heading").allTextContents()).map((text) => text.trim());
    expect(headings.filter((text) => text === "Projects" || text === "Recents")).toEqual(["Projects", "Recents"]);
    const before = await page.locator("main").innerText();
    const bell = page.getByRole("button", { name: "View activity" });
    await expect(bell).toHaveAttribute("aria-pressed", "false");
    await bell.hover();
    await expect(page.getByRole("tooltip").filter({ hasText: "Ctrl+Alt+U" })).toBeVisible();
    await bell.click();
    const view = page.getByRole("region", { name: "Activity" });
    await expect(view.getByRole("heading").first()).toHaveText("Needs you");
    await expect(page.getByRole("button", { name: "Turn off activity view" })).toHaveAttribute("aria-pressed", "true");
    expect(await page.locator("main").innerText()).toBe(before);
    await view.getByRole("button", { name: "More" }).click();
    const items = await page.getByRole("menu", { name: "Activity options" }).getByRole("menuitem").or(page.getByRole("menu", { name: "Activity options" }).getByRole("menuitemcheckbox")).allTextContents();
    expect(items).toEqual(["Priority section", "Pinned", "Scheduled", "Mark all as read", "Archive chats"]);
    await shoot("nav-activity.png");
    await page.keyboard.press("Escape");
    await page.keyboard.press("ControlOrMeta+Alt+U");
    await expect(page.getByRole("region", { name: "Activity" })).toHaveCount(0);
  } finally {
    await close();
  }
});

test("R14: the search button opens a palette that finds a chat and lists Quick actions", async () => {
  const { page, shoot, close } = await open();
  try {
    await page.getByRole("button", { name: "Search", exact: true }).click();
    const palette = page.getByRole("dialog", { name: "Search" });
    await expect(palette.getByRole("searchbox", { name: "Search chats" })).toBeFocused();
    await expect(palette.getByRole("option", { name: "New chat" })).toBeVisible();
    await expect(palette.getByRole("option", { name: "Open folder" })).toBeVisible();
    await shoot("nav-palette.png");
    await palette.getByRole("searchbox", { name: "Search chats" }).fill("GB10");
    await expect(palette.getByRole("option", { name: /GB10/ })).toBeVisible();
    await expect(page.locator(".sidebar .search input")).toHaveCount(0);
  } finally {
    await close();
  }
});

test("R15, R16: the menu bar is visible; File, View and Help hold the entries and keys of the spec", async () => {
  test.fail(process.platform === "darwin", "bug #6692: the spec assumes Linux");
  const { app, page, close } = await open();
  try {
    await expect(page.getByRole("menubar", { name: "Application menu" }).getByRole("menuitem")).toHaveText(["File", "Edit", "View", "Help"]);
    // The window of this run is never shown (RAGON_HIDDEN), where isMenuBarVisible() is false whatever the setting: the setting and the menu are checked.
    expect(await app.evaluate(({ BrowserWindow, Menu }) => { const window = BrowserWindow.getAllWindows()[0]; return !window.autoHideMenuBar && Menu.getApplicationMenu() !== null; })).toBe(true);
    const file = await menuLabels(app, "File");
    expect(file).toContain("New Temporary Chat|CmdOrCtrl+Shift+N");
    expect(file).toContain("New Chat|CmdOrCtrl+N");
    expect(file.find((entry) => entry.startsWith("New Window"))).toBe("New Window|CmdOrCtrl+Alt+Shift+N");
    expect(file.some((entry) => entry.startsWith("Ask") || entry.startsWith("Work"))).toBe(false);
    const view = (await menuLabels(app, "View")).map((entry) => entry.split("|")[0]);
    expect(view.slice(0, 5)).toEqual(["Toggle Sidebar", "Toggle Bottom Panel", "Open Terminal", "Toggle navigation panel", "Switch between Chat and tabs"]);
    expect((await menuLabels(app, "Help")).map((entry) => entry.split("|")[0])).toEqual(["Documentation", "Keyboard Shortcuts|", "What's New", "Troubleshooting", "About"].map((entry) => entry.replace("|", "")));
  } finally {
    await close();
  }
});

test("R25: Back is disabled at Home and returns from Scheduled; Hide sidebar hides it and the toggle is gone on Settings", async () => {
  const { page, close } = await open();
  try {
    await expect(page.getByRole("button", { name: "Back" })).toBeDisabled();
    await page.getByRole("navigation", { name: "Spaces" }).getByRole("button", { name: "Scheduled" }).click();
    await expect(page.getByRole("button", { name: "Back" })).toBeEnabled();
    // Scheduled is still a dialog over the window (stage 3 makes it a view), so Back is used by its key.
    await page.keyboard.press("ControlOrMeta+[");
    await expect(page.getByRole("dialog", { name: /Scheduled/ })).toHaveCount(0);
    await page.getByRole("button", { name: "Hide sidebar" }).click();
    // The chats go away; the rail stays.
    await expect(page.locator(".sidebar-body")).toBeHidden();
    await expect(page.getByRole("navigation", { name: "Spaces" })).toBeVisible();
    await page.getByRole("button", { name: "Show sidebar" }).click();
    await expect(page.locator(".sidebar-body")).toBeVisible();
    await page.keyboard.press("ControlOrMeta+,");
    await expect(page.getByRole("button", { name: /^(Hide|Show) sidebar$/ })).toHaveCount(0);
  } finally {
    await close();
  }
});

test("R26: the avatar menu holds the account line, Settings, Help and Log out; Help opens What's new and Keyboard shortcuts", async () => {
  test.fail(process.platform === "darwin", "bug #6692: the spec assumes Linux");
  const { page, shoot, close } = await open();
  try {
    await page.getByRole("button", { name: "Account" }).click();
    const menu = page.getByRole("menu", { name: "Account" });
    const items = await menu.getByRole("menuitem").allTextContents();
    expect([items[0], items[2]]).toEqual(["SettingsCtrl+,", "Help"]);
    await menu.getByRole("menuitem", { name: "Help" }).click();
    const help = page.getByRole("menu", { name: "Help" });
    await expect(help.getByRole("menuitem", { name: "What's new" })).toBeVisible();
    await expect(help.getByRole("menuitem", { name: /Keyboard shortcuts/ })).toBeVisible();
    await shoot("nav-avatar.png");
  } finally {
    await close();
  }
});

test("the title row, the rail and the account menu have the measured look (tracker #79)", async () => {
  test.fail(process.platform === "darwin", "bug #6692: the spec assumes Linux");
  const { page, close } = await open();
  const box = async (selector: string) => (await page.locator(selector).first().boundingBox())!;
  const css = (selector: string, name: string) => page.locator(selector).first().evaluate((element, property) => getComputedStyle(element).getPropertyValue(property), name);
  try {
    const [toggle, back, forward] = [await box(".title-row .sidebar-toggle"), await box(".title-row .nav-button >> nth=0"), await box(".title-row .nav-button >> nth=1")];
    expect([back.x - toggle.x - toggle.width, forward.x - back.x - back.width], "the gaps of the title row's buttons").toEqual([6, 6]);
    expect((await box(".title-row .sidebar-toggle svg")).width).toBe(16);
    expect(await css(".title-menus button", "padding-left")).toBe("10px");
    for (const selector of [".rail-button", ".mode-button"]) expect(await css(selector, "border-top-left-radius"), selector).toBe("12.5px");
    expect(await css(".sidebar-foot", "border-top-width"), "a line over the sidebar's foot").toBe("0px");
    // The tile of the open place: #e8e8e8 over the window's frame (the canvas paints both, so any colour notation reads as numbers).
    await page.mouse.move(700, 500);
    await expect.poll(() => page.evaluate(() => {
      const context = document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
      for (const selector of [".rail", ".rail-button.active"]) { context.fillStyle = getComputedStyle(document.querySelector(selector)!).backgroundColor; context.fillRect(0, 0, 1, 1); }
      return Math.max(...[...context.getImageData(0, 0, 1, 1).data].slice(0, 3).map((value) => Math.abs(value - 232)));
    }), "the open place's tile is 232 grey").toBeLessThanOrEqual(3);
    await page.getByRole("button", { name: "Account" }).click();
    const menu = await box(".avatar-menu");
    expect(Math.abs(menu.x - 49), `the account menu's left edge is ${menu.x}`).toBeLessThanOrEqual(1);
  } finally { await close(); }
});

test("a button's hint is the app's own tooltip, on hover and on keyboard focus, and goes with the click (ruling 12-21/6, tracker #79)", async () => {
  const { page, close } = await open();
  try {
    const button = page.locator(".title-row .sidebar-toggle");
    const hint = (await button.getAttribute("title"))!;
    expect(hint).toBeTruthy();
    await button.hover();
    const tip = page.locator(".title-tip");
    await expect(tip).toHaveText(hint);
    await expect(tip).toBeVisible();
    // The system's own tooltip would come on top of it: the title is empty while ours shows.
    expect(await button.getAttribute("title")).toBe("");
    const [look, at, edge] = [await tip.evaluate((element) => { const s = getComputedStyle(element); return [s.fontSize, s.padding, s.backgroundColor, s.pointerEvents]; }), (await tip.boundingBox())!, page.viewportSize() ?? { width: 1440, height: 900 }];
    expect(look).toEqual(["13px", "5px 12px", "rgb(26, 28, 31)", "none"]);
    expect(at.x >= 4 && at.x + at.width <= edge.width - 4 && at.y >= 0, `inside the window: ${JSON.stringify(at)}`).toBe(true);
    await page.mouse.move(700, 500);
    await expect(tip).toBeHidden();
    expect(await button.getAttribute("title")).toBe(hint);
    // A click takes the hint away, though the pointer stays on the button: also the sidebar's own.
    const search = page.locator(".sidebar-header .tip-button").first();
    await search.hover();
    await expect(search.locator(".tip")).toBeVisible();
    await search.click();
    await expect(search.locator(".tip")).toBeHidden();
    await page.mouse.move(700, 500);
    await button.focus();
    await page.keyboard.press("Tab");
    await page.keyboard.press("Shift+Tab");
    await expect(tip).toHaveText(hint);
    await page.keyboard.press("Escape");
    await expect(tip).toBeHidden();
  } finally { await close(); }
});

test("a key in the search palette stands on a grey tile (tracker #79)", async () => {
  const { page, close } = await open();
  try {
    await page.locator(".sidebar-header .tip-button").last().click();
    const key = page.locator(".palette-option kbd").first();
    await key.waitFor();
    expect(await key.evaluate((element) => { const s = getComputedStyle(element); return [s.height, s.borderTopLeftRadius, s.paddingLeft, s.fontSize, s.backgroundColor === "rgba(0, 0, 0, 0)"]; })).toEqual(["18px", "10px", "6px", "12px", false]);
  } finally { await close(); }
});

test("R27: hovering a chat shows Pin and Archive; the selected row shows neither; right-click opens its menu", async () => {
  const { page, close } = await open();
  try {
    await page.getByRole("button", { name: "Mode", exact: true }).click();
    await page.getByRole("menuitemradio", { name: /^Work/ }).click();
    const rows = page.locator(".thread-row");
    const row = rows.filter({ hasText: "flaky retry" }).first();
    await row.hover();
    await expect(row.getByRole("button", { name: "Pin" })).toBeVisible();
    await expect(row.getByRole("button", { name: "Archive" })).toBeVisible();
    await row.locator(".thread").click();
    await page.mouse.move(700, 500);
    await expect(row.getByRole("button", { name: "Pin" })).toBeHidden();
    const other = rows.filter({ hasNotText: "flaky retry" }).first();
    await other.click({ button: "right" });
    await expect(page.getByRole("menu", { name: "Chat" }).getByRole("menuitem", { name: "Rename" }).first()).toBeVisible();
  } finally {
    await close();
  }
});
