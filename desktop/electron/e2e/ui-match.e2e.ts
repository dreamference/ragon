// Stage 1 of specs/DREAMFERENCE_APP_UI_MATCH.md (R1 to R9), end to end: the first look of the app
// against the scripted stand-in for `ragon app-server` (stand-in.ts). Selectors are accessible names,
// so the checks survive restyling. With RAGON_LOOK_DIR set it saves a picture of each screen there.
// Needs a display (a private Xvfb is enough) and the Vite build (`npm run package` first).
//   npm run e2e -- ui-match
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeApp, closeLeftovers, launch, mode } from "./apps";
import { projectFolders, received, workIn, writeStandIn } from "./stand-in";
import { homeEnv } from "./node-bin";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");
const out = process.env.RAGON_LOOK_DIR;

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

/** `folderless`: names of projects the account already has with no folder (made before the dialog gave each one a folder of its own). */
async function open(folderless: string[] = [], editFiles = false) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-uimatch-"));
  const codexHome = path.join(home, ".ragon");
  const askRoot = path.join(codexHome, "ask");
  const { fetcher, website } = projectFolders(home);
  for (const folder of [path.join(askRoot, "q-1a2b3c"), fetcher, website]) fs.mkdirSync(folder, { recursive: true });
  if (folderless.length) fs.writeFileSync(path.join(home, "projects.json"), JSON.stringify(folderless.map((name, index) => ({ id: `proj-${index + 1}`, name, roots: [], metadata: {}, position: index, createdAt: 0, updatedAt: 0, recencyAt: null }))));
  const ragon = writeStandIn(home, askRoot);
  const config = path.join(home, "dreamference.toml");
  if (editFiles) fs.writeFileSync(config, "[features]\ndesktop_file_edit = true\n");
  const app = await launch({ args: [main], env: { ...process.env, ...homeEnv(home), CODEX_HOME: codexHome, DREAMFERENCE_CONFIG_PATH: config, RAGON_BIN: ragon, RAGON_HIDDEN: "1" } });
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

test("R1, R8: Work with nothing selected shows the composer under a heading; the mic comes before Send, which is last", async () => {
  const { page, shoot, close } = await open();
  try {
    await mode(page, "Work");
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
  const { page, shoot, close } = await open(["fetcher", "website"]);
  try {
    await mode(page, "Work");
    await expect(page.getByRole("textbox", { name: "Project folder" })).toHaveCount(0);
    await page.locator(".server-project h2", { hasText: "fetcher" }).click();
    await expect(page.getByRole("textbox", { name: "Message" })).toBeEnabled();
    // Q1: a chat needs no folder; the row asks for one only when the draft is a task on files.
    await expect(page.getByRole("button", { name: "Add folder" })).toHaveCount(0);
    await page.getByRole("textbox", { name: "Message" }).fill("hello there");
    await expect(page.getByRole("button", { name: "Add folder" })).toHaveCount(0);
    await page.getByRole("textbox", { name: "Message" }).fill("fix the failing test in src/app.ts");
    await expect(page.getByRole("button", { name: "Add folder" })).toBeVisible();
    await page.getByRole("textbox", { name: "Message" }).fill("");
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

test("R2: Add folder gives a project with no folder its own, and with no project asks which folder; a folder's row offers no project of it", async () => {
  const { app, page, home, close } = await open(["fetcher"]);
  try {
    const box = page.getByRole("textbox", { name: "Message" });
    const addFolder = page.locator(".start-note").getByRole("button", { name: "Add folder" });
    // In Ask with no project: a new project, which brings its folder.
    await box.fill("fix the failing test in src/app.ts");
    await addFolder.click();
    const dialog = page.getByRole("dialog", { name: "New project" });
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toHaveCount(0);
    await mode(page, "Work");
    // No project and no folder: the folder chooser, as Open Folder.
    const { website } = projectFolders(home);
    await app.evaluate(({ dialog }, chosen) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [chosen] })) as typeof dialog.showOpenDialog;
    }, website);
    await box.fill("fix the failing test in src/app.ts");
    await addFolder.click();
    await expect(page.locator(".project-chip")).toHaveText("website");
    await expect(addFolder).toHaveCount(0);
    // A project only ever gets its own folder: the folder's row offers none made of it.
    await expect(page.getByRole("button", { name: "Make a project of this folder" })).toHaveCount(0);

    // The project with no folder: Ragon makes one for it, and the next task starts there.
    const header = page.locator(".server-project h2", { hasText: "fetcher" });
    await header.click();
    await expect(header).toContainText("no folder");
    await box.fill("fix the failing test in src/app.ts");
    // Clicked twice before the first answer: still one folder and one change, of the folder alone.
    await addFolder.evaluate((button: HTMLElement) => {
      button.click();
      button.click();
    });
    await expect(header).not.toContainText("no folder");
    await expect(addFolder).toHaveCount(0);
    const made = path.join(home, "ragon-projects", "local", "fetcher");
    await expect.poll(() => received(home).filter((m) => m.method === "project/update").map((m) => m.params)).toEqual([{ projectId: "proj-1", roots: [{ path: fs.realpathSync(made) }] }]);
    expect(fs.readdirSync(path.dirname(made))).toEqual(["fetcher"]);
    await box.press("Enter");
    await expect.poll(() => received(home).find((m) => m.method === "thread/start" && m.params?.projectId)?.params).toMatchObject({ projectId: "proj-1", cwd: fs.realpathSync(made) });
  } finally {
    await close();
  }
});

test("choosing a pet picture preserves save access to the opened folder", async () => {
  const { app, page, home, close } = await open([], true);
  try {
    const { website } = projectFolders(home);
    const file = path.join(website, "draft.txt");
    const picture = path.join(home, "pet.svg");
    fs.writeFileSync(file, "initial");
    fs.writeFileSync(picture, '<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>');
    await workIn(app, page, website);
    await page.keyboard.press("ControlOrMeta+Shift+E");
    await page.getByRole("navigation", { name: "Files" }).getByRole("button", { name: "draft.txt" }).click();
    const tab = page.getByRole("tabpanel", { name: "draft.txt" });
    await tab.getByRole("button", { name: "Edit", exact: true }).click();
    await tab.getByRole("textbox", { name: "File contents" }).fill("saved after choosing a picture");

    await app.evaluate(({ dialog }, chosen) => {
      dialog.showOpenDialog = (async () => ({ canceled: false, filePaths: [chosen] })) as typeof dialog.showOpenDialog;
    }, picture);
    await page.keyboard.press("ControlOrMeta+,");
    await page.getByRole("navigation", { name: "Settings pages" }).getByRole("button", { name: "Mini & Pets" }).click();
    await page.getByRole("radio", { name: /^A picture of your own/ }).check();
    await expect(page.getByRole("radio", { name: /pet\.svg/ })).toBeChecked();
    await page.keyboard.press("Escape");
    await tab.getByRole("button", { name: "Save", exact: true }).click();
    await expect(tab.locator(".code-text")).toContainText("saved after choosing a picture");
    expect(fs.readFileSync(file, "utf8")).toBe("saved after choosing a picture");
  } finally {
    await close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("R2 (Q1): the first message in a project with no folder runs as a chat with no workspace", async () => {
  const { page, home, close } = await open(["fetcher"]);
  try {
    await mode(page, "Work");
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
    await mode(page, "Work");
    await page.getByRole("button", { name: /^Change permissions/ }).click();
    const options = page.getByRole("menu", { name: "Change permissions" }).getByRole("menuitemradio");
    await expect(options).toHaveText([/^Ask for approval/, /^Approve for me/, /^Full access/, /^Read only/]);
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
    await mode(page, "Work");
    const header = page.locator("main > header.bar");
    const empty = (await header.boundingBox())?.height ?? 0;
    await expect(page.locator(".bar .chip")).toHaveCount(0);
    await page.locator(".thread", { hasText: "flaky retry" }).first().click();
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

test("A16: the app opens Light, and dark is one click away", async () => {
  const { page, shoot, close } = await open();
  try {
    await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
    await shoot("light-home.png");
    await page.getByRole("button", { name: "Account" }).click();
    await page.getByRole("menuitem", { name: "Dark theme" }).click();
    await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  } finally {
    await close();
  }
});

test("A8, A12: Customize holds Skills and Plugins (MCP servers and Apps under Plugins); Hooks, Import, Notifications and Connections are Settings pages", async () => {
  const { page, shoot, close } = await open();
  try {
    await mode(page, "Work");
    await page.getByRole("navigation", { name: "Spaces" }).getByRole("button", { name: "Customize" }).click();
    const view = page.getByRole("region", { name: "Skills and tools" });
    const kinds = view.getByRole("navigation", { name: "Kinds" });
    await expect(kinds.getByRole("button")).toHaveText(["Skills", "Plugins"]);
    await view.getByRole("button", { name: "Plugins", exact: true }).click();
    const sub = view.getByRole("navigation", { name: "Plugin kinds" });
    await expect(sub.getByRole("button")).toHaveText(["Plugins", "MCP servers", "Apps"]);
    await shoot("customize-plugins.png");
    await view.getByRole("button", { name: "Close" }).click();

    await page.keyboard.press("ControlOrMeta+,");
    const settings = page.getByRole("region", { name: "Settings" });
    const nav = page.getByRole("navigation", { name: "Settings pages" });
    for (const name of ["Notifications", "Connections", "Hooks", "Import"]) await expect(nav.getByRole("button", { name, exact: true })).toBeVisible();
    await nav.getByRole("button", { name: "Hooks", exact: true }).click();
    await expect(settings.getByRole("heading", { name: "Hooks" })).toBeVisible();
    await nav.getByRole("button", { name: "Import", exact: true }).click();
    await expect(settings.getByRole("heading", { name: "Import" })).toBeVisible();
    await nav.getByRole("button", { name: "Notifications", exact: true }).click();
    await expect(settings.getByRole("group", { name: "Messenger bridges" })).toBeVisible();
    await shoot("settings-notifications.png");
    await nav.getByRole("button", { name: "Connections", exact: true }).click();
    await expect(settings.getByRole("table", { name: "Nodes" }).or(settings.getByText(/No Ragon node|Looking for nodes|This machine/)).first()).toBeVisible();
    await expect(settings.getByRole("group", { name: "Pairing and remote access" })).toBeVisible();
    await shoot("settings-connections.png");
  } finally {
    await close();
  }
});
