// What must survive a restart, through the PACKAGED app's window on its bundled `ragon app-server` (the other specs'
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

import { mode } from "./apps";
import { activePortFiles, launchInHome, stopApp } from "./debug-port";
import { homeEnv } from "./node-bin";
import { appEnv, packagedExe, packagedRagon } from "./real-app-session";
import { startStub, userTexts, type Stub } from "./real-stub";

test.skip(process.env.RAGON_REAL_E2E !== "1", "the packaged-app specs only (RAGON_REAL_E2E=1, after `npm run package`)");

/** The apps still open: a failed test ends its own before its model server and scratch home go. */
const running = new Set<() => Promise<void>>();
async function closeAll(): Promise<void> {
  for (const close of running) await close();
}

/** The environment of an app-server beside the app: this scratch home, our model server, nothing of the machine's. */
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
  const { DREAMFERENCE_VLLM_HOST, DREAMFERENCE_CONFIG_PATH, DREAMFERENCE_RAGON_MEMORIES } = scratchEnv(home, stub.url);
  // An earlier window's endpoint file is not this one's.
  for (const file of activePortFiles(home)) fs.rmSync(file, { force: true });
  const app = await launchInHome(packagedExe(), { ...appEnv(stub.url), DREAMFERENCE_VLLM_HOST, DREAMFERENCE_CONFIG_PATH, DREAMFERENCE_RAGON_MEMORIES }, home, 90_000);
  // The whole app ends, its app-server with it: what the next window shows was read from the disk.
  const close = async () => {
    running.delete(close);
    await app.browser.close().catch(() => undefined);
    await stopApp(app.child);
  };
  running.add(close);
  await expect(app.page.locator(".composer textarea")).toBeVisible({ timeout: 90_000 });
  return { page: app.page, close };
}

/** The text of the newest user message in a `/v1/responses` request. */
function asked(body: Record<string, unknown>): string {
  const input = (body.input ?? []) as { role?: string; content?: { text?: string }[] }[];
  return input.filter((item) => item.role === "user").at(-1)?.content?.map((part) => part.text ?? "").join("\n") ?? "";
}

/** The turn is over: until then a new message steers it, and a closed window cuts it off. */
async function turnEnded(page: Page): Promise<void> {
  await expect(page.getByRole("button", { name: "Stop", exact: true })).toHaveCount(0, { timeout: 90_000 });
}

async function send(page: Page, text: string, answers: number): Promise<void> {
  await page.locator(".composer textarea").fill(text);
  await page.keyboard.press("Enter");
  await expect(page.locator(".item.agent")).toHaveCount(answers, { timeout: 90_000 });
  await turnEnded(page);
}

/** The conversation as it is on screen: the user's messages, then the answers. */
async function shows(page: Page, users: string[]): Promise<void> {
  await expect(page.locator(".item.user")).toHaveText(users, { timeout: 60_000 });
  await expect(page.locator(".item.agent")).toHaveText(users.map((user) => new RegExp(`heard: ${user}\\s*$`)));
}

test("both versions of an edited message reopen with their own history after a restart", async () => {
  test.setTimeout(300_000);
  // The answer names the message it answers (the last line of what was sent), so each history can be told apart.
  // The turn ends a second after its answer is on screen, as it can on a busy machine.
  const stub = await startStub((body) => `heard: ${asked(body).trim().split("\n").at(-1)}`, "ci", undefined, undefined, 1000);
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
    await turnEnded(page);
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
    await closeAll();
    await stub.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a fork from the first of two turns and its parent continue separately after restart", async () => {
  test.fail(true, "tracker #6896: the packaged fork proof starts with a broken cutoff");
  test.setTimeout(300_000);
  const stub = await startStub((body) => `heard: ${asked(body).trim().split("\n").at(-1)}`);
  const home = newHome();
  const first = "fork test: common question";
  const second = "fork test: parent question";
  const forkNext = "fork test: continue the fork";
  const parentNext = "fork test: continue the parent";
  const historyFor = (prompt: string) => {
    const request = stub.requests.find((body) => asked(body).trim().endsWith(prompt));
    expect(request, `missing model request for ${prompt}`).toBeDefined();
    return userTexts(request!).flatMap((text) => text.split("\n").filter((line) => line.startsWith("fork test: ")));
  };
  try {
    let { page, close } = await open(home, stub);
    await send(page, first, 1);
    await send(page, second, 2);
    const selected = () => page.locator(".thread-row.selected[data-thread-id]");
    await expect(selected()).toHaveCount(1);
    const parentId = await selected().getAttribute("data-thread-id");
    const firstTurn = page.locator(".turn").first();
    await firstTurn.hover();
    await firstTurn.getByRole("button", { name: "Fork from here" }).click();
    await shows(page, [first]);
    await expect(selected()).toHaveCount(1);
    await expect(selected()).not.toHaveAttribute("data-thread-id", parentId!);
    const forkId = await selected().getAttribute("data-thread-id");
    await close();

    ({ page, close } = await open(home, stub));
    const reopen = (id: string) => page.locator(`.thread-row[data-thread-id="${id}"] .thread`).click({ timeout: 60_000 });
    await reopen(forkId!);
    await shows(page, [first]);
    await send(page, forkNext, 2);
    expect(historyFor(forkNext)).toEqual([first, forkNext]);

    await reopen(parentId!);
    await shows(page, [first, second]);
    await send(page, parentNext, 3);
    expect(historyFor(parentNext)).toEqual([first, second, parentNext]);
    await close();
  } finally {
    await closeAll();
    await stub.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});

/** Makes a project through a real app-server of its own, then stops it: a project of two folders is
 * one made before each project got its own folder, and no dialog makes or changes its folders. */
async function seedProject(home: string, url: string, params: Record<string, unknown>): Promise<void> {
  const child = spawn(packagedRagon(), ["app-server"], { cwd: home, env: scratchEnv(home, url), stdio: ["pipe", "pipe", "ignore"] });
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
    // The app's own tooltip holds the title of the element under the pointer (titletips.ts): leave the header.
    await page.mouse.move(0, 0);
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
    await closeAll();
    await stub.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});
