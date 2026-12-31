// Stage 4 of specs/DREAMFERENCE_APP_UI_MATCH.md (R21, R22, R23, R24, R36; owner answers 26 to 29),
// end to end against the scripted stand-in (stand-in.ts, RAGON_STAND_IN_CHAT=1: a long chat, the
// first turn fails once). Needs a display (a private Xvfb is enough) and the Vite build.
//   npm run e2e -- chat-match
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test, type Page } from "@playwright/test";

import { closeApp, closeLeftovers, launch, mode } from "./apps";
import { homeEnv } from "./node-bin";
import { projectFolders, writeStandIn } from "./stand-in";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");
const out = process.env.RAGON_LOOK_DIR;

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

async function open() {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-chat-"));
  const codexHome = path.join(home, ".ragon");
  const askRoot = path.join(codexHome, "ask");
  const { fetcher, website } = projectFolders(home);
  for (const folder of [path.join(askRoot, "q-1a2b3c"), fetcher, website]) fs.mkdirSync(folder, { recursive: true });
  const ragon = writeStandIn(home, askRoot);
  const app = await launch({ args: [main], env: { ...process.env, ...homeEnv(home), CODEX_HOME: codexHome, RAGON_BIN: ragon, RAGON_HIDDEN: "1", RAGON_STAND_IN_CHAT: "1" } });
  const page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0]?.setContentSize(1440, 900));
  await mode(page, "Work");
  await page.locator(".thread", { hasText: "A long chat" }).click();
  await expect(page.locator(".item.user").first()).toBeVisible({ timeout: 30_000 });
  const shoot = async (name: string) => {
    if (!out) return;
    fs.mkdirSync(out, { recursive: true });
    await page.screenshot({ path: path.join(out, name) });
  };
  return { app, page, home, shoot, close: () => closeApp(app) };
}

const last = (page: Page) => page.locator(".turn").last();

test("First steps is a white card at the end of the sidebar, 13 px title and 12 px count (tracker #79)", async () => {
  const { page, close } = await open();
  try {
    const card = page.locator(".first-steps");
    await card.waitFor();
    const look = await card.evaluate((element) => {
      const style = (node: Element) => getComputedStyle(node);
      const title = style(element.querySelector("header strong")!);
      return { radius: style(element).borderTopLeftRadius, line: style(element).borderTopWidth, shadow: style(element).boxShadow !== "none", title: `${title.fontSize} ${title.fontWeight}`, count: style(element.querySelector("header span")!).fontSize, bar: Boolean(element.querySelector(".meter")) };
    });
    expect(look).toEqual({ radius: "20px", line: "0px", shadow: true, title: "13px 500", count: "12px", bar: true });
    const [box, side] = [(await card.boundingBox())!, (await page.locator(".sidebar-body").boundingBox())!];
    expect(Math.abs((box.x - side.x) - (side.x + side.width - box.x - box.width)), "as far from the left as from the right").toBeLessThanOrEqual(1);
  } finally { await close(); }
});
test("the Worked for row has a line under it and stands 20 px above what follows (tracker #79)", async () => {
  const { page, close } = await open();
  try {
    const row = page.locator(".worked-for").first();
    await row.waitFor();
    const gap = await row.evaluate((element) => { const own = element.getBoundingClientRect(); return [getComputedStyle(element).borderBottomWidth, Math.round(element.nextElementSibling!.getBoundingClientRect().top - own.bottom)]; });
    expect(gap).toEqual(["1px", 20]);
  } finally { await close(); }
});
test("R24: a step's commands are one folded row; under the reply Copy and Fork from here come before the time", async () => {
  const { page, shoot, close } = await open();
  try {
    const step = page.locator(".item.steps .steps-toggle");
    await expect(step).toHaveCount(1);
    await expect(step).toHaveAttribute("aria-expanded", "false");
    await expect(page.locator(".item.command")).toHaveCount(0);
    await shoot("chat-folded.png");
    await step.click();
    await expect(step).toHaveAttribute("aria-expanded", "true");
    await expect(page.locator(".item.command")).toHaveCount(2);
    await shoot("chat-unfolded.png");
    const actions = last(page).locator(".turn-actions");
    const order = await actions.evaluate((node) => [...node.children].map((child) => child.tagName === "TIME" ? "time" : (child.getAttribute("aria-label") ?? child.textContent ?? "").trim().toLowerCase()));
    expect(order.indexOf("copy")).toBeGreaterThanOrEqual(0);
    expect(order.indexOf("copy")).toBeLessThan(order.indexOf("fork from here"));
    expect(order.indexOf("fork from here")).toBeLessThan(order.indexOf("time"));
    expect(order.indexOf("time")).toBeLessThan(order.indexOf("revert"));
  } finally {
    await close();
  }
});

test("R36: the position rail has a tick per user message, follows the scrolling and jumps on a click", async () => {
  const { page, shoot, close } = await open();
  try {
    const rail = page.getByRole("navigation", { name: "Chat position" });
    await expect(rail.getByRole("button")).toHaveCount(12);
    await page.locator(".turns").evaluate((node) => { node.scrollTop = node.scrollHeight; });
    await expect(rail.getByRole("button").last()).toHaveAttribute("aria-current", "true");
    await shoot("chat-rail.png");
    await rail.getByRole("button").first().click();
    await expect(page.locator(".item.user").first()).toBeInViewport();
    await expect(rail.getByRole("button").first()).toHaveAttribute("aria-current", "true");
  } finally {
    await close();
  }
});

test("R23: the header's More menu lists Codex's eight entries in order, ours after a separator; Ctrl+Alt+R renames", async () => {
  test.fail(process.platform === "darwin", "bug #6692: the spec assumes Linux");
  const { page, shoot, close } = await open();
  try {
    await page.locator("main .bar").getByRole("button", { name: "More" }).click();
    const menu = page.getByRole("menu", { name: "Chat actions" });
    const names = await menu.getByRole("menuitem").evaluateAll((list) => list.map((item) => item.querySelector("span")?.textContent?.trim() ?? ""));
    expect(names.slice(0, 8)).toEqual(["Rename", "Pin", "New side chat", "Fork", "Add scheduled task…", "Copy", "Open in new window", "Archive"]);
    expect(names).toContain("Delete for good…");
    await expect(menu.getByRole("separator")).toHaveCount(1);
    await expect(menu.getByRole("menuitem", { name: /^Rename/ })).toContainText("Ctrl+Alt+R");
    await shoot("chat-menu.png");
    await page.keyboard.press("Escape");
    await expect(menu).toHaveCount(0);
    await page.keyboard.press("Control+Alt+r");
    await expect(page.getByRole("textbox", { name: "Chat name" })).toBeVisible();
  } finally {
    await close();
  }
});

test("R21: the side-panel toggle opens a panel with tabs; New tab › Terminal adds a tab holding the terminal", async () => {
  const { page, shoot, close } = await open();
  try {
    await page.locator("main .bar").getByRole("button", { name: "Review" }).click();
    const tabs = page.getByRole("tablist", { name: "Side panel" });
    await expect(tabs).toBeVisible();
    await page.getByRole("button", { name: "New tab" }).click();
    await page.getByRole("menuitem", { name: "Terminal" }).click();
    await expect(tabs.getByRole("tab", { name: /Terminal/ })).toBeVisible();
    await expect(page.getByRole("tabpanel", { name: /Terminal/ }).locator(".xterm")).toBeVisible({ timeout: 30_000 });
    await shoot("chat-side-panel.png");
  } finally {
    await close();
  }
});

test("R22: a turn that fails is a toast; the chat stays on screen and nothing is lost", async () => {
  const { page, shoot, close } = await open();
  try {
    const box = page.getByRole("textbox", { name: "Message" });
    await box.fill("one more thing");
    await box.press("Enter");
    await expect(page.getByRole("status").filter({ hasText: "did not answer" })).toBeVisible({ timeout: 15_000 });
    await expect(page.locator(".item.user")).toHaveCount(12);
    await shoot("chat-toast.png");
  } finally {
    await close();
  }
});

test("answer 29: no terminal or diff pop-out in the Window menu; New Window stays", async () => {
  const { app, close } = await open();
  try {
    const labels = await app.evaluate(({ Menu }) => {
      const all: string[] = [];
      const walk = (items: Electron.MenuItem[]) => items.forEach((item) => { all.push(item.label); if (item.submenu) walk(item.submenu.items); });
      walk(Menu.getApplicationMenu()?.items ?? []);
      return all;
    });
    expect(labels.some((label) => /own window/i.test(label))).toBe(false);
    expect(labels.some((label) => /new window/i.test(label))).toBe(true);
  } finally {
    await close();
  }
});
