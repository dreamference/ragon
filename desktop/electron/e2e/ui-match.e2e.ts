// Stage 1 of specs/DREAMFERENCE_APP_UI_MATCH.md (R1 to R9), end to end: the first look of the app
// against the scripted stand-in for `ragon app-server` (stand-in.ts). Selectors are accessible names,
// so the checks survive restyling. With RAGON_LOOK_DIR set it saves a picture of each screen there.
// Needs a display (a private Xvfb is enough) and the Vite build (`npm run package` first).
//   npm run e2e -- ui-match
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test, type Page } from "@playwright/test";

import { closeApp, closeLeftovers, launch } from "./apps";
import { projectFolders, received, writeStandIn } from "./stand-in";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");
const out = process.env.RAGON_LOOK_DIR;

test.skip(!process.env.DISPLAY || !fs.existsSync(main), "needs a display and the Vite build");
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

/** A project with a name and no folder, made through the sidebar's New project dialog. */
async function newProject(page: Page, name: string) {
  await page.getByRole("button", { name: "New project" }).first().click();
  const dialog = page.getByRole("dialog", { name: "New project" });
  await dialog.getByRole("textbox", { name: "Project name" }).fill(name);
  await dialog.getByRole("button", { name: "Create project" }).click();
  await expect(page.locator(".server-project h2", { hasText: name })).toBeVisible();
}

test("R1, R8: Work with nothing selected shows the composer under a heading; the mic comes before Send, which is last", async () => {
  const { page, shoot, close } = await open();
  try {
    await page.getByRole("button", { name: "Work", exact: true }).click();
    const box = page.getByRole("textbox", { name: "Message" });
    await expect(box).toBeVisible();
    await expect(box).toBeEnabled();
    await expect(page.locator("main").getByRole("heading").first()).toBeVisible();
    const buttons = page.locator(".composer-actions").getByRole("button");
    const names = await buttons.evaluateAll((list) => list.map((button) => button.getAttribute("aria-label") ?? button.textContent?.trim() ?? ""));
    expect(names[names.length - 1]).toBe("Send");
    const mic = names.findIndex((name) => /dictat/i.test(name));
    if (mic >= 0) expect(mic).toBe(names.length - 2);
    await shoot("work-home.png");
  } finally {
    await close();
  }
});

test("R2, R3, R4: a project with no folder keeps the composer and offers Add folder; Choose project searches and switches; no path field", async () => {
  const { page, shoot, close } = await open();
  try {
    await page.getByRole("button", { name: "Work", exact: true }).click();
    await newProject(page, "fetcher");
    await newProject(page, "website");
    await expect(page.getByRole("textbox", { name: "Project folder" })).toHaveCount(0);
    await page.locator(".server-project h2", { hasText: "fetcher" }).click();
    await expect(page.getByRole("textbox", { name: "Message" })).toBeEnabled();
    await expect(page.getByRole("button", { name: "Add folder" })).toBeVisible();
    await shoot("work-project-no-folder.png");

    await page.getByRole("button", { name: "fetcher" , exact: true }).click();
    await expect(page.getByRole("searchbox", { name: "Search projects" })).toBeVisible();
    await page.getByRole("searchbox", { name: "Search projects" }).fill("web");
    await expect(page.getByRole("menuitemradio", { name: "fetcher" })).toHaveCount(0);
    await page.getByRole("menuitemradio", { name: "website" }).click();
    await expect(page.getByRole("button", { name: "website", exact: true })).toBeVisible();

    // The project chip's New project opens the dialog; so does + › Work in a project.
    await page.getByRole("button", { name: "website", exact: true }).click();
    await page.getByRole("menuitem", { name: "New project" }).click();
    await expect(page.getByRole("dialog", { name: "New project" })).toBeVisible();
    await page.getByRole("dialog", { name: "New project" }).getByRole("button", { name: "Close" }).click();
    await page.getByRole("button", { name: "Add", exact: true }).click();
    await page.getByRole("menuitem", { name: "Work in a project" }).click();
    await expect(page.getByRole("dialog", { name: "New project" })).toBeVisible();
  } finally {
    await close();
  }
});

test("R2 (Q1): the first message in a project with no folder runs as a chat with no workspace", async () => {
  const { page, home, close } = await open();
  try {
    await page.getByRole("button", { name: "Work", exact: true }).click();
    await newProject(page, "fetcher");
    await page.locator(".server-project h2", { hasText: "fetcher" }).click();
    await page.getByRole("textbox", { name: "Message" }).fill("hello there");
    await page.keyboard.press("Enter");
    await expect.poll(() => received(home).some((line) => line.method === "turn/start" && JSON.stringify(line.params).includes("hello there"))).toBe(true);
    const start = received(home).find((line) => line.method === "thread/start" && line.params?.projectId);
    expect(String(start?.params?.cwd ?? "")).toContain(path.join(".ragon", "ask"));
  } finally {
    await close();
  }
});

test("R5, R6, R7: the permission picker's names, the model chip's effort, the + menu", async () => {
  const { page, shoot, close } = await open();
  try {
    await page.getByRole("button", { name: "Work", exact: true }).click();
    await page.getByRole("button", { name: /^Change permissions/ }).click();
    const options = page.getByRole("menu", { name: "Change permissions" }).getByRole("menuitemradio");
    await expect(options).toHaveText([/^Ask for approval/, /^Approve for me/, /^Full access/]);
    await expect(page.getByRole("menuitem", { name: "Learn more" })).toBeVisible();
    await shoot("work-permissions.png");
    await page.keyboard.press("Escape");

    const chip = page.getByRole("button", { name: /^Model and effort:/ });
    await expect(chip).toHaveAccessibleName(/· Medium$/);
    await chip.click();
    await page.getByRole("menuitemradio", { name: "High" }).click();
    await expect(chip).toHaveAccessibleName(/· High$/);

    await page.getByRole("button", { name: "Add", exact: true }).click();
    const add = page.getByRole("menu", { name: "Add" });
    await expect(add.getByRole("menuitem", { name: "Files and folders" })).toBeVisible();
    await expect(add.getByRole("menuitem", { name: "Work in a project" })).toBeVisible();
    await expect(add.getByRole("menuitemcheckbox", { name: /Plan mode/ })).toBeVisible();
    await expect(page.getByRole("button", { name: "Attach" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: /^Plan/ })).toHaveCount(0);
    await shoot("work-add-menu.png");
  } finally {
    await close();
  }
});

test("R9: the top holds no chips; the header is one row with or without a chat open", async () => {
  const { page, shoot, close } = await open();
  try {
    await page.getByRole("button", { name: "Work", exact: true }).click();
    const header = page.locator("main > header.bar");
    const empty = (await header.boundingBox())?.height ?? 0;
    await expect(page.locator(".bar .chip")).toHaveCount(0);
    await page.locator(".thread", { hasText: "flaky retry" }).click();
    await expect(page.locator(".turns .item").first()).toBeVisible();
    const open = (await header.boundingBox())?.height ?? 0;
    expect(open).toBe(empty);
    await expect(header.getByText(/^Signed in as/)).toHaveCount(0);
    await expect(page.locator(".bar .chip")).toHaveCount(0);
    await shoot("work-chat-top.png");
  } finally {
    await close();
  }
});
