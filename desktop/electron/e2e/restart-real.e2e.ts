// What must survive a restart, through the window on the real `ragon app-server` (the other specs'
// stand-in.ts keeps projects and threads itself, so it would pass if the server lost them): a model
// server of ours (real-stub.ts) is the only thing scripted.
//   - tracker #654: each version of an edited message reopens with its own history;
//   - tracker #655: a two-folder Work project keeps both folders, their order and its instructions,
//     and a new thread is told them.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";
import { expect, test } from "@playwright/test";
import type { Page } from "playwright";

import { realRagon } from "../src/real-ragon";
import { closeApp, closeLeftovers, launch, mode } from "./apps";
import { homeEnv } from "./node-bin";
import { startStub, type Stub } from "./real-stub";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");
/** RAGON_REAL_BIN or PATH, else the `ragon` the release build put into resources/. */
function findRagon(): string | null {
  const bundled = path.join(__dirname, "..", "resources", process.platform === "win32" ? "ragon.exe" : "ragon");
  return realRagon() ?? (fs.existsSync(bundled) ? bundled : null);
}
const ragon = findRagon();

test.skip((process.platform === "linux" && !process.env.DISPLAY && !process.env.RAGON_E2E_ELECTRON) || !fs.existsSync(main) || !ragon, "needs a display, the Vite build, and a real ragon binary");
test.afterEach(closeLeftovers);

/** The environment of the app and of an app-server: this scratch home, our model server, nothing of the machine's. */
function scratchEnv(home: string, url: string): Record<string, string> {
  const env: Record<string, string> = {};
  for (const [name, value] of Object.entries(process.env)) {
    if (value !== undefined && !/^(DREAMFERENCE_|OPENAI_|CODEX_)/.test(name)) env[name] = value;
  }
  return { ...env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), DREAMFERENCE_VLLM_HOST: url, DREAMFERENCE_CONFIG_PATH: path.join(home, "none.toml"), DREAMFERENCE_RAGON_MEMORIES: "0" };
}

function newHome(): string {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-restart-"));
  const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
  fs.mkdirSync(prefs, { recursive: true });
  fs.mkdirSync(path.join(home, ".ragon"), { recursive: true });
  fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
  return home;
}

async function open(home: string, stub: Stub) {
  const app = await launch({ args: [main], env: { ...scratchEnv(home, stub.url), RAGON_BIN: ragon!, RAGON_HIDDEN: "1" } });
  const page = await app.firstWindow();
  await page.waitForLoadState("domcontentloaded");
  await expect(page.locator(".composer textarea")).toBeVisible({ timeout: 90_000 });
  return { page, close: () => closeApp(app) };
}

/** The text of the newest user message in a `/v1/responses` request. */
function asked(body: Record<string, unknown>): string {
  const input = (body.input ?? []) as { role?: string; content?: { text?: string }[] }[];
  return input.filter((item) => item.role === "user").at(-1)?.content?.map((part) => part.text ?? "").join("\n") ?? "";
}

async function send(page: Page, text: string, answers: number): Promise<void> {
  await page.locator(".composer textarea").fill(text);
  await page.keyboard.press("Enter");
  await expect(page.locator(".item.agent")).toHaveCount(answers, { timeout: 90_000 });
}

/** The conversation as it is on screen: the user's messages, then the answers. */
async function shows(page: Page, users: string[]): Promise<void> {
  await expect(page.locator(".item.user")).toHaveText(users, { timeout: 60_000 });
  await expect(page.locator(".item.agent")).toHaveText(users.map((user) => new RegExp(`heard: ${user}\\s*$`)));
}

test("both versions of an edited message reopen with their own history after a restart", async () => {
  test.setTimeout(300_000);
  // The answer names the message it answers (the last line of what was sent), so each history can be told apart.
  const stub = await startStub((body) => `heard: ${asked(body).trim().split("\n").at(-1)}`);
  const home = newHome();
  try {
    let { page, close } = await open(home, stub);
    await send(page, "alpha question", 1);
    await send(page, "beta question", 2);
    await send(page, "gamma question", 3);
    // A message in the middle offers "Edit in a new chat"; "Edit" is on the last one only.
    await page.locator(".turn").nth(1).getByRole("button", { name: "Edit in a new chat" }).click();
    // The new chat opens with the message as sent; typing before that would be overwritten by it.
    await expect(page.locator(".composer textarea")).toHaveValue("beta question", { timeout: 60_000 });
    await page.locator(".composer textarea").fill("beta reworded");
    await page.keyboard.press("Enter");
    await expect(page.locator(".turn").nth(1).getByLabel("Version 2 of 2")).toBeVisible({ timeout: 90_000 });
    await shows(page, ["alpha question", "beta reworded"]);
    await close();

    ({ page, close } = await open(home, stub));
    await page.locator(".thread").first().click();
    const versions = page.getByRole("navigation", { name: "Versions of this message" });
    // Whichever version the sidebar's first thread is, both must be reachable from it.
    await expect(versions).toHaveCount(1, { timeout: 60_000 });
    if (await versions.getByRole("button", { name: "Next version" }).isEnabled()) await versions.getByRole("button", { name: "Next version" }).click();
    await shows(page, ["alpha question", "beta reworded"]);
    await versions.getByRole("button", { name: "Previous version" }).click();
    await expect(page.locator(".turn").nth(1).getByLabel("Version 1 of 2")).toBeVisible();
    await shows(page, ["alpha question", "beta question", "gamma question"]);
    await versions.getByRole("button", { name: "Next version" }).click();
    await shows(page, ["alpha question", "beta reworded"]);
    await close();
  } finally {
    await stub.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

/** Makes a project through a real app-server of its own, then stops it: a project of two folders is
 * one made before each project got its own folder, and no dialog makes or changes its folders. */
async function seedProject(home: string, url: string, params: Record<string, unknown>): Promise<void> {
  const child = spawn(ragon!, ["app-server"], { cwd: home, env: scratchEnv(home, url), stdio: ["pipe", "pipe", "ignore"] });
  const lines = readline.createInterface({ input: child.stdout });
  const waiting = new Map<number, (message: { result?: unknown; error?: unknown }) => void>();
  lines.on("line", (line) => {
    const message = JSON.parse(line) as { id?: number; result?: unknown; error?: unknown };
    if (message.id !== undefined) waiting.get(message.id)?.(message);
  });
  const request = (id: number, method: string, body: unknown) =>
    new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error(`${method}: no answer`)), 60_000);
      waiting.set(id, (message) => {
        clearTimeout(timer);
        if (message.error) reject(new Error(`${method}: ${JSON.stringify(message.error)}`));
        else resolve();
      });
      child.stdin.write(`${JSON.stringify({ id, method, params: body })}\n`);
    });
  try {
    await request(1, "initialize", { clientInfo: { name: "e2e", title: null, version: "0" }, capabilities: { experimentalApi: true } });
    child.stdin.write(`${JSON.stringify({ method: "initialized" })}\n`);
    await request(2, "project/create", { idempotencyKey: "e2e-seed", ...params });
  } finally {
    const gone = new Promise((resolve) => child.once("exit", resolve));
    child.stdin.end();
    child.kill();
    await gone;
  }
}

test("a two-folder project's folders, their order and its edited instructions survive a restart", async () => {
  test.setTimeout(300_000);
  const stub = await startStub("done");
  const home = newHome();
  const [zulu, alpha] = ["zulu-service", "alpha-site"].map((name) => path.join(home, name));
  for (const folder of [zulu, alpha]) fs.mkdirSync(folder);
  try {
    await seedProject(home, stub.url, { name: "Launch", roots: [{ path: zulu }, { path: alpha }], metadata: { "ragon.instructions": "Write for nurses." } });
    const header = (page: Page) => page.locator(".server-project h2", { hasText: "Launch" });
    const edit = async (page: Page) => {
      await mode(page, "Work");
      await header(page).hover({ timeout: 60_000 });
      await header(page).getByRole("button", { name: "Project Launch" }).click();
      await page.getByRole("menuitem", { name: "Edit project…" }).click();
      return page.getByRole("dialog", { name: "Edit project" });
    };

    let { page, close } = await open(home, stub);
    let dialog = await edit(page);
    await dialog.locator("textarea").fill("Write for pharmacists.");
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(dialog).toHaveCount(0);
    await close();

    ({ page, close } = await open(home, stub));
    dialog = await edit(page);
    await expect(dialog.locator("textarea")).toHaveValue("Write for pharmacists.");
    await page.keyboard.press("Escape");
    expect(await header(page).getAttribute("title")).toBe(["Launch", zulu, alpha].join("\n"));
    await header(page).click();
    const before = stub.requests.length;
    await page.locator(".composer textarea").fill("Draft the release notes.");
    await page.keyboard.press("Enter");
    await expect(page.locator(".item.agent")).toHaveCount(1, { timeout: 90_000 });
    const sent = JSON.stringify(stub.requests.slice(before));
    expect(sent).toContain("Write for pharmacists.");
    expect(sent).not.toContain("Write for nurses.");
    // The first folder is where the thread runs; the second is writable beside it.
    expect(sent).toContain(`<cwd>${JSON.stringify(zulu).slice(1, -1)}</cwd>`);
    expect(sent).toContain(JSON.stringify(alpha).slice(1, -1));
    await close();
  } finally {
    await stub.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});
