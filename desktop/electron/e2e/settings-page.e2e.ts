// Settings as a page, page by page (specs/DREAMFERENCE_APP_UI_MATCH.md R17, R29-R35).
// Needs a display and the Vite build (`npm run package` first); on a box with none, run it under xvfb-run elsewhere.
//   npm run e2e -- settings-page
import fs from "node:fs";
import { expect, test } from "@playwright/test";

import { closeLeftovers } from "./apps";
import { main, open, readPrefs } from "./backlog-session";

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

test("R17: Ctrl+, shows the Settings navigation in the sidebar, grouped, and its search narrows it", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    await expect(nav).toBeVisible();
    await expect(page.getByRole("dialog", { name: "Settings" })).toHaveCount(0);
    await expect(page.locator("aside.sidebar").getByRole("navigation", { name: "Settings pages" })).toBeVisible();
    const headings = await nav.getByRole("heading").allTextContents();
    expect(headings).toEqual(expect.arrayContaining(["Personal", "Coding", "Archived"]));
    expect(headings.indexOf("Personal")).toBeLessThan(headings.indexOf("Coding"));
    expect(headings.indexOf("Coding")).toBeLessThan(headings.indexOf("Archived"));
    await page.getByRole("searchbox", { name: "Search settings" }).fill("worktree");
    await expect(nav.getByRole("button")).toHaveText(["Worktrees"]);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("navigation", { name: "Settings pages" })).toHaveCount(0);
  } finally {
    await close();
  }
});

test("R29: General holds the file and terminal destinations and a Notifications group; no Notifications or Project page", async () => {
  const { page, home, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("region", { name: "Settings" });
    await expect(settings.getByRole("combobox", { name: "Default file open destination" })).toBeVisible();
    await settings.getByRole("combobox", { name: "Default terminal location" }).selectOption("tabs");
    await expect.poll(() => readPrefs(home).terminalPlace).toBe("tabs");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    await expect(nav.getByRole("button", { name: "Project and terminal" })).toHaveCount(0);
    // Owner answer 12: the notices have a page of their own, with the messenger bridges.
    await nav.getByRole("button", { name: "Notifications", exact: true }).click();
    const group = settings.getByRole("group", { name: "Notifications" });
    await expect(group.getByRole("combobox", { name: "Turn completion notifications" })).toBeVisible();
    await expect(settings.getByRole("group", { name: "Messenger bridges" })).toBeVisible();
    await nav.getByRole("button", { name: "Connections", exact: true }).click();
    await expect(settings.getByRole("group", { name: "Pairing and remote access" })).toBeVisible();
  } finally {
    await close();
  }
});

test("R30: Appearance has Mode, Theme, Accent, Background, Foreground, Font in that order", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Appearance" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    await expect(settings.getByRole("radiogroup", { name: "Mode", exact: true }).getByRole("radio")).toHaveText([/System/, /Light/, /Dark/]);
    const legends = await settings.locator("legend").allTextContents();
    expect(legends.slice(0, 6)).toEqual(["Mode", "Theme", "Accent", "Background", "Foreground", "Font"]);
    await expect(settings.getByLabel("Text colour")).toHaveCount(0);
  } finally {
    await close();
  }
});

test("R32: Configuration opens config.toml and offers approval policy and sandbox settings", async () => {
  const { app, page, close } = await open();
  try {
    await app.evaluate(({ shell }) => {
      const g = globalThis as unknown as { opened: string[] };
      g.opened = [];
      shell.openPath = async (file: string) => { g.opened.push(file); return ""; };
    });
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Configuration" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    await settings.getByRole("button", { name: "Open config.toml" }).click();
    await expect.poll(() => app.evaluate(() => (globalThis as unknown as { opened: string[] }).opened.some((file) => file.endsWith("config.toml")))).toBe(true);
    await expect(settings.getByRole("combobox", { name: "Approval policy" }).locator("option")).toHaveText(["On request", "Never ask"]);
    await expect(settings.getByRole("combobox", { name: "Sandbox settings" }).locator("option", { hasText: "Read only" })).toHaveCount(1);
  } finally {
    await close();
  }
});

test("R33: Personalization holds Memory, then Custom instructions; there is no Memories page", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    await expect(nav.getByRole("button", { name: "Memories" })).toHaveCount(0);
    await nav.getByRole("button", { name: "Personalization" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    await expect(settings.getByRole("heading", { level: 4 })).toHaveText(["Memory", "Custom instructions"]);
  } finally {
    await close();
  }
});

test("R34: shortcuts are searched by name or by recorded keys, with several keys per action", async () => {
  const { page, home, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Keyboard shortcuts" }).click();
    const settings = page.getByRole("region", { name: "Settings" });
    const search = settings.getByRole("searchbox", { name: "Search shortcuts" });
    await search.fill("sidebar");
    await expect(settings.locator("tr", { hasText: "Toggle sidebar" })).toBeVisible();
    await search.fill("");
    await settings.getByRole("button", { name: "Record keys" }).click();
    await page.keyboard.press("ControlOrMeta+Shift+S");
    const row = settings.locator("tbody tr:not(.shortcut-group)");
    await expect(row).toHaveCount(1);
    await expect(row).toContainText("Toggle sidebar");
    await search.fill("sidebar");
    const sidebar = settings.locator("tr", { hasText: "Toggle sidebar" });
    await expect(sidebar.getByRole("button", { name: "Edit" }).first()).toBeVisible();
    await expect(sidebar.getByRole("button", { name: "Delete" }).first()).toBeVisible();
    await sidebar.getByRole("button", { name: "Add a key" }).click();
    await page.keyboard.press("ControlOrMeta+Alt+Y");
    await expect(sidebar.locator("kbd")).toHaveCount(3);
    // The preferences file is written a moment after the key is recorded.
    // (a loaded machine takes longer than expect.poll's default five seconds, which is what made this fail)
    await expect.poll(() => { try { return (readPrefs(home).keyOverrides as Record<string, string[]>).toggleSidebar?.length; } catch { return -1; } }, { timeout: 30_000, intervals: [250, 500, 1000] }).toBe(3);
  } finally {
    await close();
  }
});

test("R35: Git and Worktrees use Codex's labels in Codex's order", async () => {
  const { page, close } = await open();
  try {
    await page.keyboard.press("ControlOrMeta+,");
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    const settings = page.getByRole("region", { name: "Settings" });
    await nav.getByRole("button", { name: "Git" }).click();
    const git = await settings.innerText();
    const at = ["Branch prefix", "Always force push", "Commit instructions", "Pull request instructions"].map((label) => git.indexOf(label));
    expect(at.every((index) => index >= 0)).toBe(true);
    expect([...at].sort((a, b) => a - b)).toEqual(at);
    await nav.getByRole("button", { name: "Worktrees" }).click();
    const worktrees = await settings.innerText();
    expect(worktrees.indexOf("Automatically delete")).toBeGreaterThanOrEqual(0);
    expect(worktrees.indexOf("Automatically delete")).toBeLessThan(worktrees.indexOf("Auto-delete limit"));
  } finally {
    await close();
  }
});
