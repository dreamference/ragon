// The app as a whole: Electron starts, the app window's page is served from `app://`, the preload
// exposes the one bridge object, and the page starts a scripted stand-in for `ragon app-server`
// through it; an Ask question gets its prompt and folder from the main process, and the menu's Ask
// and Work switch that one window.
// Runs against the Vite build in `.vite/` (`npm run package` first); windows are hidden
// (`RAGON_HIDDEN=1`) so a test does not take the screen.
import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { expect, test } from "@playwright/test";

import { closeApp, closeLeftovers, launch, mode } from "./apps";
import { workIn } from "./stand-in";
import { binName, homeEnv, writeBin } from "./node-bin";

const main = path.join(__dirname, "..", ".vite", "build", "early-bootstrap.cjs");

// Playwright starts Electron with `--no-sandbox`; the tests that spawn it themselves do the same where
// the SUID helper is not set up (root-owned, mode 4755), or Electron aborts before the app runs.
const sandboxFlags = ((): string[] => {
  try {
    const helper = path.join(path.dirname(require("electron") as unknown as string), "chrome-sandbox");
    const info = fs.statSync(helper);
    return info.uid === 0 && (info.mode & 0o4000) !== 0 ? [] : ["--no-sandbox"];
  } catch {
    return ["--no-sandbox"];
  }
})();

test.skip((process.platform === "linux" && !process.env.DISPLAY) || !fs.existsSync(main), "needs a display and the Vite build");
test.afterEach(closeLeftovers);

/**
 * A stand-in `ragon`: composes the `ask` prompt, reports the air-gap level, and as the app-server
 * answers `initialize`, lists no threads, starts a thread in the folder it is given, and records
 * every line it reads in `received.jsonl` and every command line it is run with in `runs.jsonl`.
 * It lists no threads, so the first-run page (DESKTOP §16 B6, its own test) is marked seen.
 */
function standIn(home: string, { failFirstInitialize = false, rtlFixture = false } = {}): string {
  const prefs = path.join(home, ".local", "share", "dev.dreamference.ragon");
  fs.mkdirSync(prefs, { recursive: true });
  fs.writeFileSync(path.join(prefs, "prefs.json"), JSON.stringify({ welcomed: true }));
  const ragon = path.join(home, binName("ragon"));
  writeBin(ragon, `#!/usr/bin/env node
const fs = require("fs");
fs.appendFileSync(${JSON.stringify(path.join(home, "runs.jsonl"))}, JSON.stringify(process.argv.slice(2)) + "\\n");
if (process.argv.includes("app-server")) fs.writeFileSync(${JSON.stringify(path.join(home, "server.pid"))}, String(process.pid));
if (process.argv[2] === "airgapped") { console.log('{"level":"off","tier":"default","source":"default","invalid":[]}'); process.exit(0); }
if (process.argv[2] === "prompt") { process.stdout.write("THE ASK PROMPT"); process.exit(0); }
// A node without accounts, as the launcher says it: the app acts only once it is confirmed who is in (tracker #4645).
if (process.argv[2] === "login" && process.argv[3] === "status") { console.log('{"lang":"en","text":{},"reachable":true,"accounts":false,"setup":false,"local":true,"node":"stub-node","primary":"stub-node","primaryId":"stub-node-id","signedIn":false,"user":null,"role":null,"apiKey":false,"error":null}'); process.exit(0); }
const log = ${JSON.stringify(path.join(home, "received.jsonl"))};
const rl = require("readline").createInterface({ input: process.stdin });
let started = null;
const projects = [];
rl.on("line", (line) => {
  fs.appendFileSync(log, line + "\\n");
  const m = JSON.parse(line);
  if (m.method === "initialize" && ${failFirstInitialize}) {
    const marker = ${JSON.stringify(path.join(home, "first-initialize-failed"))};
    if (!fs.existsSync(marker)) {
      fs.writeFileSync(marker, "");
      fs.writeSync(2, "fixture startup failure\\n");
      process.exit(1);
    }
  }
  if (m.method === "initialize") console.log(JSON.stringify({ id: m.id, result: { userAgent: "stand-in" } }));
  else if (${rtlFixture} && m.method === "config/read") {
    console.log(JSON.stringify({ id: m.id, result: { config: { features: { desktop_languages: true } } } }));
  }
  else if (${rtlFixture} && m.method === "thread/list") {
    const thread = { id: "rtl-fixture", cwd: ${JSON.stringify(home)}, preview: "ملف", name: "ملف", turns: [],
      status: { type: "idle" }, ephemeral: false, parentThreadId: null, createdAt: 1, updatedAt: 1,
      recencyAt: null, model: "m", modelProvider: "p", source: "vscode" };
    console.log(JSON.stringify({ id: m.id, result: { data: [thread], nextCursor: null } }));
  }
  else if (m.method === "project/list") console.log(JSON.stringify({ id: m.id, result: { data: projects, nextCursor: null } }));
  else if (m.method === "project/create") {
    const made = { id: "proj-" + (projects.length + 1), name: m.params.name, roots: m.params.roots || [], metadata: m.params.metadata || {}, position: projects.length, createdAt: 0, updatedAt: 0, recencyAt: null };
    projects.push(made);
    console.log(JSON.stringify({ method: "project/changed", params: { projectId: made.id, changeType: "created" } }));
    console.log(JSON.stringify({ id: m.id, result: { project: made } }));
  }
  else if (m.method === "thread/start") {
    started = { id: "thread-1", cwd: m.params.cwd, preview: "", name: null, turns: [], status: { type: "idle" }, ephemeral: false,
      parentThreadId: null, createdAt: 1, updatedAt: 1, recencyAt: null, model: "m", modelProvider: "p" };
    console.log(JSON.stringify({ id: m.id, result: { thread: started } }));
  }
  // Reopening the thread it started (its title in the sidebar) reads or resumes that thread, as the server would.
  else if ((m.method === "thread/resume" || m.method === "thread/read") && started && m.params.threadId === started.id) {
    console.log(JSON.stringify({ id: m.id, result: { thread: started } }));
  }
  else if (m.method === "turn/start") console.log(JSON.stringify({ id: m.id, result: { turn: { id: "turn-1", items: [], status: "inProgress", error: null } } }));
  else if (m.id !== undefined && m.method) console.log(JSON.stringify({ id: m.id, result: { data: [] } }));
});
`);
  return ragon;
}

const received = (home: string): { method?: string; params?: Record<string, unknown> }[] => {
  try {
    return fs.readFileSync(path.join(home, "received.jsonl"), "utf8").trim().split("\n").filter(Boolean).map((line) => JSON.parse(line));
  } catch {
    return [];
  }
};

const runs = (home: string): string[][] => {
  try {
    return fs.readFileSync(path.join(home, "runs.jsonl"), "utf8").trim().split("\n").filter(Boolean).map((line) => JSON.parse(line));
  } catch {
    return [];
  }
};

test("ragon app alone opens the one app window on Ask, and the menu switches it rather than opening another", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-e2e-one-"));
  const ragon = standIn(home);
  const app = await launch({
    args: [main],
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: ragon, RAGON_HIDDEN: "1" },
  });
  try {
    const page = await app.firstWindow();
    await page.waitForLoadState("domcontentloaded");
    // No argument: the app window, on Ask, served from app:// (not a page from `ragon web`).
    expect(page.url()).toBe("app://-/index.html");
    await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 30_000 });
    await expect.poll(() => runs(home).some((args) => args.includes("app-server")), { timeout: 30_000 }).toBe(true);
    // The sidebar's mode switch: Work, then Ask: the same window switches view; no second one opens.
    await mode(page, "Work");
    await expect.poll(() => page.url()).toBe("app://-/index.html#work");
    await mode(page, "Ask");
    await expect.poll(() => page.url()).toBe("app://-/index.html#");
    expect(await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows().length)).toBe(1);
    // One app-server, the window's own, and no `ragon web`: nothing else shares the home.
    expect(runs(home).filter((args) => args.includes("app-server"))).toHaveLength(1);
    expect(runs(home).filter((args) => args[0] === "web")).toEqual([]);
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("Work opens on app:// and reaches the agent through electronBridge", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-e2e-"));
  const ragon = standIn(home);
  const app = await launch({
    args: [main, "--work"],
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: ragon, RAGON_HIDDEN: "1" },
  });
  try {
    const page = await app.firstWindow();
    await page.waitForLoadState("domcontentloaded");
    // Asked for Work, the window opens on Work; Ask is one click away.
    expect(page.url()).toBe("app://-/index.html#work");
    const type = await page.evaluate(() => (window as unknown as { ragonWindowType?: string }).ragonWindowType);
    expect(type).toBe("electron");
    // The page asks the main process to start the agent and initialises it.
    await expect.poll(async () => page.evaluate(() => document.body.innerText), { timeout: 30_000 }).toContain("Ragon");
    // Only the allow-list gets through: a forbidden method is refused by the bridge, not sent.
    const refused = await page.evaluate(async () => {
      try {
        await (window as unknown as { electronBridge: { sendMessageFromView(m: unknown): Promise<unknown> } }).electronBridge.sendMessageFromView({ type: "work/send", message: { id: 99, method: "feedback/upload", params: {} } });
        return "sent";
      } catch (error) {
        return String(error);
      }
    });
    expect(refused).toContain("does not send feedback/upload");
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("Start again recovers from an app-server exit during initialization", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-e2e-retry-"));
  try {
    const ragon = standIn(home, { failFirstInitialize: true });
    const app = await launch({
      args: [main],
      env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: ragon, RAGON_HIDDEN: "1" },
    });
    try {
      const page = await app.firstWindow();
      await expect(page.getByRole("heading", { name: "The agent's server stopped" })).toBeVisible({ timeout: 15_000 });
      await expect(page.locator(".startup .log")).toContainText("fixture startup failure");
      await expect(page.getByPlaceholder("Ask anything…")).toHaveCount(0);

      await page.getByRole("button", { name: "Start again" }).click();
      await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 15_000 });
      await expect.poll(() => received(home).filter((message) => message.method === "initialize").length).toBe(2);
      expect(runs(home).filter((args) => args.includes("app-server"))).toHaveLength(2);
    } finally {
      await closeApp(app);
    }
  } finally {
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
});

test("Ask in the app window: the main process composes the prompt, makes the folder and takes the attachment", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-e2e-ask-"));
  const ragon = standIn(home);
  const codexHome = path.join(home, ".ragon");
  const app = await launch({
    args: [main, "--work"],
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: codexHome, RAGON_BIN: ragon, RAGON_HIDDEN: "1" },
  });
  try {
    const page = await app.firstWindow();
    await page.waitForLoadState("domcontentloaded");
    await expect.poll(async () => page.evaluate(() => document.body.innerText), { timeout: 30_000 }).toContain("Work");
    await mode(page, "Ask");
    expect(page.url()).toBe("app://-/index.html#");
    await page.locator("input[type=file]").setInputFiles({ name: "shot.png", mimeType: "image/png", buffer: Buffer.from([0x89, 0x50, 0x4e, 0x47]) });
    await page.getByPlaceholder("Ask anything…").fill("What is in this picture?");
    await page.getByRole("button", { name: "Send" }).click();
    await expect.poll(() => received(home).some((m) => m.method === "turn/start"), { timeout: 30_000 }).toBe(true);
    const start = received(home).find((m) => m.method === "thread/start")!;
    const askRoot = fs.realpathSync(path.join(codexHome, "ask"));
    // The page named the prompt; the main process sent its text, a fresh folder and the sandbox.
    expect(start.params!.baseInstructions).toBe("THE ASK PROMPT");
    expect(start.params!.prompt).toBeUndefined();
    expect(start.params!.sandbox).toBe("workspace-write");
    const folder = start.params!.cwd as string;
    expect(path.dirname(folder)).toBe(askRoot);
    // The folder is named after the thread, and the image is in it, sent as `localImage`.
    expect(fs.realpathSync(path.join(askRoot, "thread-1"))).toBe(folder);
    const turn = received(home).find((m) => m.method === "turn/start")!;
    const input = turn.params!.input as { type: string; path?: string }[];
    expect(input).toContainEqual({ type: "localImage", path: path.join(folder, "shot.png") });
    expect(fs.readFileSync(path.join(folder, "shot.png"))).toEqual(Buffer.from([0x89, 0x50, 0x4e, 0x47]));
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

test("a refusal reaches the page without an error in the main process's log", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-e2e-refused-"));
  const ragon = standIn(home);
  const app = await launch({
    args: [main, "--work"],
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: ragon, RAGON_HIDDEN: "1" },
  });
  let log = "";
  app.process().stderr?.on("data", (chunk: Buffer) => (log += chunk.toString("utf8")));
  try {
    const page = await app.firstWindow();
    await page.waitForLoadState("domcontentloaded");
    await expect.poll(() => runs(home).some((args) => args.includes("app-server")), { timeout: 30_000 }).toBe(true);
    // Refused twice (a method the bridge does not send, a repository that is not one): the page gets each as an error.
    const refusals = await page.evaluate(async (folder) => {
      const bridge = (window as unknown as { electronBridge: { sendMessageFromView(m: unknown): Promise<unknown> } }).electronBridge;
      const errors: string[] = [];
      for (const message of [{ type: "work/send", message: { id: 98, method: "feedback/upload", params: {} } }, { type: "git/status", root: folder }]) {
        await bridge.sendMessageFromView(message).then(() => errors.push("answered"), (error: Error) => errors.push(error.message));
      }
      return errors;
    }, home);
    expect(refusals[0]).toContain("does not send feedback/upload");
    expect(refusals[1]).toContain("not a git repository");
    expect(log).not.toContain("Error occurred in handler");
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

// Started as a user starts it, not through Playwright: a debugger attached (as Playwright attaches
// one) holds a quitting app until it lets go, which would hide what this checks.
test("SIGTERM quits the app, the agent's server with it", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-e2e-term-"));
  const ragon = standIn(home);
  const electronBinary = require("electron") as unknown as string;
  const child = spawn(electronBinary, [...sandboxFlags, main, "--work"], {
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: ragon, RAGON_HIDDEN: "1" },
    stdio: "ignore",
  });
  try {
    await expect.poll(() => runs(home).some((args) => args.includes("app-server")), { timeout: 30_000 }).toBe(true);
    const ended = new Promise<boolean>((resolve) => {
      child.once("exit", () => resolve(true));
      setTimeout(() => resolve(false), 10_000);
    });
    child.kill("SIGTERM");
    expect(await ended).toBe(true);
    // The agent's server went with it.
    const server = Number(fs.readFileSync(path.join(home, "server.pid"), "utf8"));
    await expect.poll(() => {
      try {
        process.kill(server, 0);
        return "running";
      } catch {
        return "gone";
      }
    }, { timeout: 5_000 }).toBe("gone");
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
});

test("New thread with a folder named starts nothing until the first message, which starts the thread there", async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-e2e-new-"));
  const ragon = standIn(home);
  const project = path.join(home, "project");
  fs.mkdirSync(project);
  const app = await launch({
    args: [main, "--work"],
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: ragon, RAGON_HIDDEN: "1" },
  });
  try {
    const page = await app.firstWindow();
    await page.waitForLoadState("domcontentloaded");
    await expect.poll(() => received(home).some((m) => m.method === "initialize"), { timeout: 30_000 }).toBe(true);
    await workIn(app, page, project);
    await page.getByRole("button", { name: "New chat" }).click();
    await page.waitForTimeout(1_000);
    // No empty thread was started by the click.
    expect(received(home).filter((m) => m.method === "thread/start")).toEqual([]);
    await page.getByPlaceholder(/^Ask Ragon/).fill("Run the tests");
    await page.getByRole("button", { name: "Send" }).click();
    await expect.poll(() => received(home).some((m) => m.method === "turn/start"), { timeout: 30_000 }).toBe(true);
    const starts = received(home).filter((m) => m.method === "thread/start");
    expect(starts).toHaveLength(1);
    expect(starts[0].params!.cwd).toBe(project);
    // Drafts are the thread's: one typed here stays here, and New thread opens an empty composer
    // (it once came up holding the message that started the last thread).
    // The new thread is the one in front (its title), so what is typed now is its draft.
    await expect(page.locator(".bar .title")).toHaveText("New chat");
    await page.getByPlaceholder(/^Ask Ragon/).fill("half a thought");
    await page.getByRole("button", { name: "New chat", exact: true }).click();
    await expect(page.getByPlaceholder(/^Ask Ragon/)).toHaveValue("");
    await page.getByRole("button", { name: "(new chat)" }).click();
    await expect(page.getByPlaceholder(/^Ask Ragon/)).toHaveValue("half a thought");
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true });
  }
});

/** The command lines of the processes started for `home` that still run (Linux; elsewhere none are looked for). */
function running(home: string): string[] {
  if (process.platform !== "linux") return [];
  return fs.readdirSync("/proc").filter((pid) => /^\d+$/.test(pid)).flatMap((pid) => {
    const read = (file: string) => { try { return fs.readFileSync(`/proc/${pid}/${file}`, "utf8"); } catch { return ""; } };
    const command = read("cmdline");
    return command && (command.includes(home) || read("environ").includes(home)) ? [`${pid} ${command.replaceAll("\0", " ").slice(0, 200)}`] : [];
  });
}

// A read the file system never answers (a macOS folder-access prompt left open, here a FIFO nobody
// writes) holds a libuv worker, and Node's teardown waits for it: a Mac kept the main process alive,
// windowless, after SIGTERM. Started without Playwright, as the SIGTERM test above.
test("SIGTERM quits the app while a read of the user's folders hangs", async () => {
  test.skip(process.platform === "win32", "a FIFO is POSIX");
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-e2e-hang-"));
  const ragon = standIn(home);
  const fifo = path.join(home, "never-written");
  execFileSync("mkfifo", [fifo]);
  const electronBinary = require("electron") as unknown as string;
  const child = spawn(electronBinary, [...sandboxFlags, main, "--work"], {
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: ragon, RAGON_HIDDEN: "1", RAGON_TEST_PENDING_READ: fifo },
    stdio: "ignore",
  });
  try {
    await expect.poll(() => runs(home).some((args) => args.includes("app-server")), { timeout: 30_000 }).toBe(true);
    const ended = new Promise<boolean>((resolve) => {
      child.once("exit", () => resolve(true));
      setTimeout(() => resolve(false), 15_000);
    });
    child.kill("SIGTERM");
    expect(await ended).toBe(true);
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
    // Chromium's helpers end a little after the main process and still write into the home (tracker #2473).
    await expect.poll(() => running(home), { message: "processes the app left behind", timeout: 15_000 }).toEqual([]);
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
});

/** The app window on Ask, up and past its agent's start, with the message box holding the keys. */
async function windowForKeys(prefix: string) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
  const app = await launch({
    args: [main],
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: standIn(home) },
  });
  const page = await app.firstWindow();
  await expect(page.getByPlaceholder("Ask anything…")).toBeVisible({ timeout: 30_000 });
  await expect.poll(() => runs(home).some((args) => args.includes("app-server")), { timeout: 30_000 }).toBe(true);
  await page.getByPlaceholder("Ask anything…").click();
  return { home, app, page };
}

test("F11 makes the real window full screen, and the next press leaves it (#3073)", async () => {
  const { home, app, page } = await windowForKeys("ragon-app-e2e-f11-");
  const fullScreen = () => app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].isFullScreen());
  try {
    expect(await fullScreen()).toBe(false);
    await page.keyboard.press("F11");
    await expect.poll(fullScreen).toBe(true);
    await page.keyboard.press("F11");
    await expect.poll(fullScreen).toBe(false);
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
});

test("the quit key ends the app's process (#3077)", async () => {
  const { home, app, page } = await windowForKeys("ragon-app-e2e-quit-");
  const child = app.process();
  try {
    // A quit within a second of the agent's start never ends under Playwright (see apps.ts).
    await page.waitForTimeout(3_000);
    expect(child.exitCode).toBeNull();
    // The app can be gone before Playwright hears the key go up.
    await page.keyboard.press(process.platform === "darwin" ? "Meta+q" : "Control+q").catch((error: Error) => {
      if (!/has been closed/.test(error.message)) throw error;
    });
    await expect.poll(() => child.exitCode !== null || child.signalCode !== null, { timeout: 15_000 }).toBe(true);
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
});


test("bug #5810: rtl_sidebar_titles_drawer_and_tree_use_logical_start", async () => {
  test.fail();
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-app-rtl-"));
  const app = await launch({
    args: [main, "--work"],
    env: { ...process.env, ...homeEnv(home), CODEX_HOME: path.join(home, ".ragon"), RAGON_BIN: standIn(home, { rtlFixture: true }), RAGON_HIDDEN: "1" },
  });
  try {
    const page = await app.firstWindow();
    await expect(page.locator(".thread-label").filter({ hasText: "ملف" })).toBeVisible();
    await page.evaluate(() => localStorage.setItem("ragon.language", "ar"));
    await page.reload();
    await expect(page.locator(".work")).toHaveAttribute("dir", "rtl");
    await app.evaluate(({ BrowserWindow }) => BrowserWindow.getAllWindows()[0].setContentSize(680, 720));

    const sidebar = page.locator(".sidebar");
    const drawer = page.locator(".menu-toggle");
    await expect(drawer).toBeVisible();
    const viewport = await page.evaluate(() => innerWidth);
    await expect.poll(async () => (await sidebar.boundingBox())?.x).toBe(viewport);
    await drawer.click();
    const box = await sidebar.boundingBox();
    expect(box!.x + box!.width).toBe(viewport);

    const label = sidebar.locator(".thread-label").filter({ hasText: "ملف" });
    await expect(label).toHaveCSS("text-align", "start");
    await expect(label).toHaveCSS("mask-image", /linear-gradient\((?:to left|270deg),/);
  } finally {
    await closeApp(app);
    fs.rmSync(home, { recursive: true, force: true });
  }
});
