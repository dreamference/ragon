// What `main` does when the app quits (main.ts), run with Electron and the app's windows, menus and server
// stood in: a handoff the quit cuts off is kept for the next start to tell (tracker #2178).
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { EventEmitter } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const desktop = vi.hoisted(() => {
  // Answers any name and any call with itself: the parts of Electron that say nothing here.
  const anything = (): any => {
    const made = new Map<PropertyKey, unknown>();
    const self: any = new Proxy(function () {}, {
      get: (_target, key) => {
        if (key === "then") return undefined;
        if (key === Symbol.toPrimitive) return () => 0;
        if (!made.has(key)) made.set(key, anything());
        return made.get(key);
      },
      apply: () => self,
      construct: () => self,
    });
    return self;
  };
  return { anything, openWork: vi.fn(), openQuick: vi.fn(), openPet: vi.fn(), installTray: vi.fn(), quit: vi.fn(), stop: vi.fn(), allStopped: vi.fn(), startServer: null as null | (() => unknown), server: null as null | import("./server").AppServer, home: "", heard: [] as [string, (event: unknown) => void][], handled: new Map<string, (event: unknown, data: unknown) => unknown>() };
});

vi.mock("electron", () => {
  const { anything } = desktop;
  const known: Record<PropertyKey, unknown> = {
    quit: desktop.quit, isPackaged: false, getPath: () => desktop.home, getVersion: () => "0.0.0",
    on: (name: string, listener: (event: unknown) => void) => { desktop.heard.push([name, listener]); },
  };
  return {
    app: new Proxy(anything(), { get: (target, key) => known[key] ?? target[key] }),
    dialog: anything(), BrowserWindow: anything(), globalShortcut: anything(), Menu: anything(), nativeImage: anything(),
    ipcMain: { on: () => {}, handle: (channel: string, listener: (event: unknown, data: unknown) => unknown) => { desktop.handled.set(channel, listener); } },
    nativeTheme: anything(), Notification: anything(), powerMonitor: anything(), powerSaveBlocker: anything(), protocol: anything(),
    screen: anything(), session: anything(), shell: anything(), Tray: anything(), WebContentsView: anything(),
  };
});
vi.mock("./app-protocol", () => ({ serve: () => {} }));
vi.mock("./shell", () => ({
  installMenu: () => {}, installTray: desktop.installTray, keepAwake: () => {}, notify: () => {}, setMenuLanguage: () => {},
  showAppMenu: () => {}, showContextMenu: () => {}, updateTray: () => {},
}));
vi.mock("./work", () => ({ openWork: () => desktop.openWork() ?? desktop.anything() }));
vi.mock("./quick", async (original) => ({ ...await original<typeof import("./quick")>(), openQuick: desktop.openQuick, placeQuick: () => {} }));
vi.mock("./pet", async (original) => ({ ...await original<typeof import("./pet")>(), openPet: desktop.openPet }));
// With `startServer` the app's own server class runs, and each program it starts is what that gives.
vi.mock("./server", async (original) => {
  const real = await original<typeof import("./server")>();
  return {
    AppServer: function (...args: ConstructorParameters<typeof real.AppServer>) {
      if (desktop.startServer) return desktop.server = new real.AppServer(...args);
      return new Proxy(desktop.anything(), { get: (target, key) => key === "stop" ? desktop.stop : key === "allStopped" ? desktop.allStopped : target[key] });
    },
  };
});
vi.mock("./sync-host", () => ({ SyncHost: function () { return desktop.anything(); } }));
// Nothing of the machine is started or asked: only the handoff's git runs. On Windows git's holder is started, and
// what a holder is told to start is checked where the app starts it.
const gitFile = vi.hoisted(() => /(?:^|[\\/])git(?:\.exe)?$/i);
vi.mock("../../shared/leader", async (original) => {
  const real = await original<typeof import("../../shared/leader")>();
  const gitOnly = <T extends (...args: any[]) => unknown>(start: T): T => ((file: string, ...rest: unknown[]) => {
    if (desktop.startServer && file === process.env.RAGON_BIN) return desktop.startServer();
    if (!gitFile.test(file)) throw new Error("unexpected program in the quit fixture");
    return start(file, ...rest);
  }) as T;
  return { ...real, lead: gitOnly(real.lead), startProgram: gitOnly(real.startProgram), readProgram: gitOnly(real.readProgram) };
});
vi.mock("node:child_process", async (original) => {
  const real = await original<typeof import("node:child_process")>();
  const gitOnly = <T extends (...args: any[]) => unknown>(start: T): T => new Proxy(start, {
    apply: (target, self, args) => {
      // Answer the read-only developer tools probe without starting a system tool.
      if (target === real.execFileSync && args[0] === "/usr/bin/xcode-select" &&
          Array.isArray(args[1]) && args[1].length === 1 && args[1][0] === "-p") return desktop.home;
      const holder = process.platform === "win32" && target === real.spawn &&
          (/[\\/]ragon-holder\.exe$/i.test(args[0]) || (/[\\/]powershell\.exe$/i.test(args[0]) && /RagonLeader|ragon-holder\.exe/.test(args[1]?.at(-1))));
      if (!holder && !gitFile.test(String(args[0]))) throw new Error("unexpected subprocess in the quit fixture");
      return Reflect.apply(target, self, args);
    },
  });
  const methods = { ...real, execFile: gitOnly(real.execFile), execFileSync: gitOnly(real.execFileSync), exec: gitOnly(real.exec),
    execSync: gitOnly(real.execSync), spawn: gitOnly(real.spawn), spawnSync: gitOnly(real.spawnSync) };
  return { ...methods, default: methods };
});

import { CHANNEL_FROM_VIEW } from "./api";
import { gitEnv, gitMissing } from "./git";
import { interrupted, send } from "./handoff";
import { main } from "./main";

beforeEach(() => {
  desktop.home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "desktop-quit-")));
  // gitMissing checks for usr/bin/git under the developer directory returned by the probe.
  const tools = path.join(desktop.home, "usr", "bin");
  fs.mkdirSync(tools, { recursive: true });
  fs.writeFileSync(path.join(tools, "git"), "");
  desktop.heard = [];
  desktop.handled.clear();
  for (const mock of [desktop.openWork, desktop.openQuick, desktop.openPet, desktop.installTray, desktop.quit, desktop.stop, desktop.allStopped]) mock.mockReset();
  desktop.startServer = desktop.server = null;
  for (const name of ["HOME", "USERPROFILE"]) vi.stubEnv(name, desktop.home);
  vi.stubEnv("CODEX_HOME", path.join(desktop.home, ".ragon"));
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllEnvs();
  fs.rmSync(desktop.home, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
});

/** A handoff that fails: its file's name is taken by a folder. Its own folder is what the next start reads. */
async function failedHandoff(): Promise<{ id: string; text: string }[]> {
  const home = path.join(desktop.home, ".ragon");
  const project = path.join(desktop.home, "project");
  const file = path.join(desktop.home, "chat.ragon-handoff");
  const id = randomUUID();
  const history = path.join(home, "sessions", `rollout-2026-01-01T00-00-00-${id}.jsonl`);
  for (const folder of [path.dirname(history), project, path.join(file, "taken")]) fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(path.join(home, "config.toml"), "[features]\nremote_sessions = true\n");
  fs.writeFileSync(history, JSON.stringify({ type: "session_meta", payload: { id, cwd: project } }) + "\n");
  const git = (...args: string[]) => execFileSync("git", args, { cwd: project, env: gitEnv() });
  git("init", "-q", "-b", "main");
  git("remote", "add", "origin", "https://example.invalid/project.git");
  git("-c", "user.name=Quit Test", "-c", "user.email=quit@example.invalid", "commit", "-q", "--allow-empty", "-m", "Start");
  const thread = { id, path: history, cwd: project, ephemeral: false, status: { type: "idle" }, turns: [] };
  await expect(send(home, async () => ({ result: { thread } }), id, project, file)).rejects.toMatchObject({ syscall: "rename", dest: file });
  return interrupted(home);
}

it("keeps for the next start the handoff that a quit cut off, and none before that", async () => {
  // Exercise the system Git discovery path even on machines that have a different Git on PATH.
  expect(gitMissing({ platform: "darwin", pathEnv: "" })).toBeNull();
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  vi.useRealTimers();
  expect(await failedHandoff()).toEqual([]);
  const quit = desktop.heard.filter(([name]) => name === "before-quit");
  expect(quit.length).toBeGreaterThan(0);
  for (const [, listener] of quit) listener({ preventDefault() {} });
  fs.rmSync(path.join(desktop.home, "project"), { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  expect(await failedHandoff()).toEqual([{ id: expect.stringMatching(/^handoff-/), text: expect.stringContaining("Ragon closed while it saved a chat handoff") }]);
});

function windowFixture(id: number) {
  const events = new EventEmitter();
  let destroyed = false;
  let visible = true;
  return Object.assign(events, {
    webContents: Object.assign(new EventEmitter(), { id, isDestroyed: () => destroyed, send() {} }),
    isDestroyed: () => destroyed,
    isVisible: () => visible,
    getNormalBounds: () => ({ x: 0, y: 0, width: 800, height: 600 }),
    isMinimized: () => false,
    isMaximized: () => false,
    setResizable() {},
    setContentSize() {},
    setPosition() {},
    getBounds: () => ({ x: 0, y: 0, width: 400, height: 200 }),
    show() { visible = true; },
    focus() {},
    hide() { visible = false; },
    close() {
      let prevented = false;
      events.emit("close", { preventDefault() { prevented = true; } });
      if (!prevented) {
        destroyed = true;
        events.emit("closed");
      }
    },
  });
}

it.each(["Quick Entry", "pet"] as const)("quits after the last full window closes with %s (#5656)", async (auxiliary) => {
  const full = windowFixture(1);
  const extra = windowFixture(2);
  desktop.openWork.mockReturnValue(full);
  desktop.openQuick.mockReturnValue(extra);
  desktop.openPet.mockReturnValue(extra);
  fs.writeFileSync(path.join(desktop.home, "prefs.json"), JSON.stringify({ petShown: auxiliary === "pet" }));
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  if (auxiliary === "Quick Entry") {
    const tray = desktop.installTray.mock.calls[0][1] as { quickQuestion(): void };
    tray.quickQuestion();
    tray.quickQuestion();
    expect(desktop.openQuick).toHaveBeenCalledOnce();
    expect(extra.isVisible()).toBe(false);
  } else {
    expect(desktop.openPet).toHaveBeenCalledOnce();
  }
  expect(desktop.quit).not.toHaveBeenCalled();
  desktop.quit.mockImplementation(() => {
    for (const [name, listener] of desktop.heard) {
      if (name === "before-quit") listener({ preventDefault() {} });
    }
  });
  full.close();
  expect(full.isDestroyed()).toBe(true);
  expect(extra.isDestroyed()).toBe(false);
  expect(desktop.quit).toHaveBeenCalledOnce();
  expect(desktop.stop).toHaveBeenCalledOnce();
});

it("stays running while a popped-out chat window is open and quits when it closes last (bug #6605)", async () => {
  const full = windowFixture(1);
  const popout = windowFixture(2);
  desktop.openWork.mockReturnValueOnce(full).mockReturnValueOnce(popout);
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  await desktop.handled.get(CHANNEL_FROM_VIEW)!({ sender: { id: 1 } }, { type: "window/popout", thread: "thread-1" });
  expect(desktop.openWork).toHaveBeenCalledTimes(2);
  full.close();
  expect(popout.isDestroyed()).toBe(false);
  expect(desktop.quit).not.toHaveBeenCalled();
  expect(desktop.stop).not.toHaveBeenCalled();
  popout.close();
  expect(desktop.quit).toHaveBeenCalledOnce();
});

it.each([true, false])("the last window closes when what was sent from it has gone, and is there again when it has not: %s (#6311)", async (goes) => {
  const full = windowFixture(1);
  desktop.openWork.mockReturnValue(full);
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  const say = (message: object) => desktop.handled.get(CHANNEL_FROM_VIEW)!({ sender: { id: 1 } }, message);
  await say({ type: "send-queue/put", message: { id: "m", chat: "thread-1", account: null, incognito: false, message: true, words: "words", files: [], about: null } });
  full.close();
  expect([full.isDestroyed(), full.isVisible()]).toEqual([false, false]);
  await say({ type: "send-queue/settle", id: "m", ...(goes ? {} : { error: "refused" }) });
  await vi.advanceTimersByTimeAsync(0);
  expect([full.isDestroyed(), full.isVisible()]).toEqual(goes ? [true, false] : [false, true]);
  full.close();
  expect(full.isDestroyed()).toBe(true);
});

it.each(["did-navigate", "render-process-gone"])("a page that is loaded again or gone holds up no chat, and its message comes back: %s (#6311)", async (event) => {
  const full = windowFixture(1);
  desktop.openWork.mockReturnValue(full);
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  const say = (message: object) => desktop.handled.get(CHANNEL_FROM_VIEW)!({ sender: { id: 1 } }, message);
  const put = (id: string) => say({ type: "send-queue/put", message: { id, chat: "thread-1", account: null, incognito: false, message: true, words: id, files: [], about: null } });
  await put("before");
  full.webContents.emit(event, {}, { reason: "crashed" });
  let turn = false;
  void Promise.resolve(put("after")).then(() => { turn = true; });
  await vi.advanceTimersByTimeAsync(0);
  expect(turn).toBe(true);
  // It had been given back already, when the chat's queue was empty.
  expect(await say({ type: "window/state" })).toMatchObject({ returned: true });
  expect(await say({ type: "send-queue/take" })).toMatchObject([{ id: "before", error: expect.stringContaining("before this message was sent") }]);
});

it("the last window does not wait for ever for an answer (#6311)", async () => {
  const full = windowFixture(1);
  desktop.openWork.mockReturnValue(full);
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  await desktop.handled.get(CHANNEL_FROM_VIEW)!({ sender: { id: 1 } }, { type: "send-queue/put", message: { id: "m", chat: "thread-1", account: null, incognito: false, message: true, words: "words", files: [], about: null } });
  full.close();
  await vi.advanceTimersByTimeAsync(10_000);
  expect([full.isDestroyed(), full.isVisible()]).toEqual([false, true]);
  full.close();
  expect(full.isDestroyed()).toBe(true);
});

it("keeps the last full window in the tray when enabled (#5656)", async () => {
  const full = windowFixture(1);
  const pet = windowFixture(2);
  desktop.openWork.mockReturnValue(full);
  desktop.openPet.mockReturnValue(pet);
  fs.writeFileSync(path.join(desktop.home, "prefs.json"), JSON.stringify({ keepInTray: true, petShown: true }));
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  pet.close();
  expect(desktop.quit).not.toHaveBeenCalled();
  full.close();
  expect(full.isVisible()).toBe(false);
  expect(full.isDestroyed()).toBe(false);
  expect(desktop.quit).not.toHaveBeenCalled();
});

// macOS sends `activate` when the Dock icon is clicked; the listener is run here on every platform.
it("activate shows the window hidden to the tray (bug #6718)", async () => {
  const full = windowFixture(1);
  desktop.openWork.mockReturnValue(full);
  fs.writeFileSync(path.join(desktop.home, "prefs.json"), JSON.stringify({ keepInTray: true }));
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  full.close();
  expect(full.isVisible()).toBe(false);
  for (const [name, listener] of desktop.heard) if (name === "activate") listener({ preventDefault() {} });
  expect(full.isVisible()).toBe(true);
  expect(desktop.openWork).toHaveBeenCalledOnce();
});

it("activate shows the hidden full window when a popped-out chat was focused last (bug #6718)", async () => {
  const full = windowFixture(1);
  const popout = windowFixture(2);
  desktop.openWork.mockReturnValueOnce(full).mockReturnValueOnce(popout);
  fs.writeFileSync(path.join(desktop.home, "prefs.json"), JSON.stringify({ keepInTray: true }));
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  await main({ work: null, audit: null });
  await desktop.handled.get(CHANNEL_FROM_VIEW)!({ sender: { id: 1 } }, { type: "window/popout", thread: "thread-1" });
  popout.emit("focus");
  full.close();
  expect(full.isVisible()).toBe(false);
  for (const [name, listener] of desktop.heard) if (name === "activate") listener({ preventDefault() {} });
  expect(full.isVisible()).toBe(true);
});

/** Starts the app as on `platform`; answers what `will-quit` does: 1 where it holds the quit back. */
async function startedOn(platform: string): Promise<() => number> {
  const real = Object.getOwnPropertyDescriptor(process, "platform")!;
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval"] });
  Object.defineProperty(process, "platform", { ...real, value: platform });
  try {
    await main({ work: null, audit: null });
  } finally {
    Object.defineProperty(process, "platform", real);
    vi.useRealTimers();
  }
  desktop.quit.mockClear();
  return () => {
    const event = { preventDefault: vi.fn() };
    for (const [name, listener] of desktop.heard) if (name === "will-quit") listener(event);
    return event.preventDefault.mock.calls.length;
  };
}
const soon = () => new Promise((resolve) => setTimeout(resolve, 20));

// The holder that ends the server on Windows ends with the app, and with it what it had still to do (ragon-tracker#6913).
it.each([["win32", 1], ["linux", 0]] as const)("ends on %s only once the server has (bug #6913)", async (platform, held) => {
  let ended = () => {};
  desktop.allStopped.mockReturnValue(new Promise<void>((resolve) => { ended = resolve; }));
  const willQuit = await startedOn(platform);
  expect(willQuit()).toBe(held);
  await soon();
  expect(desktop.quit).not.toHaveBeenCalled();
  ended();
  await soon();
  expect(desktop.quit).toHaveBeenCalledTimes(held);
  expect(willQuit()).toBe(0);
});

it("ends on win32 only once every server it stopped has, the older one last (bug #6913)", async () => {
  // A program whose holder is still busy after the stop, until the test lets it close.
  const holders: EventEmitter[] = [];
  desktop.startServer = () => {
    const holder = Object.assign(new EventEmitter(), {
      stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough(), kill: vi.fn(() => true),
    });
    holders.push(holder);
    return holder;
  };
  const ragon = path.join(desktop.home, process.platform === "win32" ? "ragon.exe" : "ragon");
  fs.writeFileSync(ragon, "", { mode: 0o755 });
  vi.stubEnv("RAGON_BIN", ragon);
  const willQuit = await startedOn("win32");
  const server = desktop.server!;
  server.start();
  void server.stop();
  server.start();
  for (const [name, listener] of desktop.heard) if (name === "before-quit") listener({ preventDefault() {} });
  expect(holders.map((holder) => (holder as unknown as { kill: ReturnType<typeof vi.fn> }).kill.mock.calls.length)).toEqual([1, 1]);
  expect(willQuit()).toBe(1);
  holders[1].emit("close", null, "SIGKILL");
  await soon();
  expect(desktop.quit).not.toHaveBeenCalled();
  holders[0].emit("close", null, "SIGKILL");
  await soon();
  expect(desktop.quit).toHaveBeenCalledOnce();
  expect(willQuit()).toBe(0);
});
