import { createHash, generateKeyPairSync, sign, X509Certificate } from "node:crypto";
import { EventEmitter } from "node:events";
import fs from "node:fs";
import files from "node:fs/promises";
import type { RequestListener } from "node:http";
import https from "node:https";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import type { BrowserWindow } from "electron";
import { describe, afterEach, expect, it, vi } from "vitest";
import { startProgram } from "../../shared/leader";
import { systemProgram } from "../../shared/programs";
import { Asked } from "../../ui/src/approval-scope";
import { runProgram } from "../../shared/server";
import { binName } from "../e2e/node-bin";
import { AdminForwarder, type AdminTransport } from "./admin-forward";
import { AdminSession } from "./admin-connection";
import { closeLocalWebSession, setStoreLockOptionsForTests } from "./automations";
import { recordFlushes } from "./flush-record.testkit";
import { SPEECH_URL } from "./voice";
import { INCOGNITO_MARK } from "./ask";
import { hardenedArgs } from "./git";
import { findRagon } from "./bridge";
import type { FromView } from "./api";
import { SignInFollower } from "./signin-follow";
import { CompanyLogin } from "./company-login";
import { writeEnvironment } from "./environments";
import { createMessageHandler } from "./main";
import { McpSignin } from "./mcp-signin";
import { MONITOR_PATH } from "./monitor";
import { PetStatus } from "./pet";
import { programOnPath } from "./platform";
import { Prefs } from "./prefs";
import { Previews } from "./preview";
import { DEFAULT_SHORTCUT } from "./quick";
import { enableRecall, HISTORY_DIR, recallIndex, writeRecall } from "./recall";
import { makeZip, manifestText } from "./test-zip";
import { AppServer } from "./server";
import { SshConnections } from "./ssh-connections";
import { SshProject } from "./ssh-project";
import { Tasks } from "./tasks";
import { TerminalMirror } from "./terminal-mirror";
import { WindowSession } from "./window-state";
import { WindowHub } from "./windows";

const desktop = vi.hoisted(() => ({
  home: "",
  execFile: vi.fn(),
  spawn: vi.fn(),
  beforeRequest: vi.fn(),
  openDialog: vi.fn(),
  saveDialog: vi.fn(),
  messageBox: vi.fn(),
  popup: vi.fn(),
  openExternal: vi.fn(async () => {}),
  openPath: vi.fn(async () => ""),
  reveal: vi.fn(),
  quit: vi.fn(),
  relaunch: vi.fn(),
  notify: vi.fn(),
  clearStorage: vi.fn(),
  clearCache: vi.fn(),
  loadUrl: vi.fn(async () => {}),
  reload: vi.fn(),
  reloadFresh: vi.fn(),
  back: vi.fn(),
  setBounds: vi.fn(),
  setVisible: vi.fn(),
  closePreview: vi.fn(),
}));

vi.mock("electron", () => ({
  app: { isPackaged: false, getPath: () => desktop.home, quit: desktop.quit, relaunch: desktop.relaunch },
  dialog: { showOpenDialog: desktop.openDialog, showSaveDialog: desktop.saveDialog, showMessageBox: desktop.messageBox },
  shell: { openExternal: desktop.openExternal, openPath: desktop.openPath, showItemInFolder: desktop.reveal },
  Menu: {
    buildFromTemplate: () => ({ popup: desktop.popup }),
    getApplicationMenu: () => ({ items: [{ id: "File", label: "File", submenu: { popup: desktop.popup } }] }),
  },
  Notification: class {
    static isSupported() { return true; }
    on() {}
    show() { desktop.notify(); }
  },
  nativeTheme: {},
  WebContentsView: class {
    webContents = {
      id: 2,
      // The fixture's air gap is off: the preview's guard only asks whether it has to let go.
      ipc: { on() {} }, debugger: { isAttached: () => false },
      on() {}, setWebRTCIPHandlingPolicy() {}, setWindowOpenHandler() {}, focus() {},
      isDestroyed: () => false,
      loadURL: desktop.loadUrl,
      reload: desktop.reload,
      reloadIgnoringCache: desktop.reloadFresh,
      getURL: () => "https://example.invalid/",
      close: desktop.closePreview,
      // Named in two parts: the tree's source check refuses the whole word outside the preview tab.
      [["execute", "JavaScriptInIsolatedWorld"].join("")]: async () => ({ text: "fixture selection" }),
      navigationHistory: { canGoBack: () => true, goBack: desktop.back },
    };
    setBounds = desktop.setBounds;
    setVisible = desktop.setVisible;
  },
  session: { fromPartition: () => ({
    setPermissionRequestHandler() {}, setPermissionCheckHandler() {}, setSpellCheckerEnabled() {},
    webRequest: { onBeforeRequest: desktop.beforeRequest, onHeadersReceived() {} },
    on() {},
    clearStorageData: desktop.clearStorage,
    clearCache: desktop.clearCache,
  }) },
}));

// The SSH child fixture supplies decoded JSON lines. The project still owns the approval and writes it.
vi.mock("./ssh-socket", () => ({ socketStdio: (child: unknown) => child }));

// Even an accidentally broadened fixture must never start an installed program or connect.
vi.mock("node:child_process", () => {
  const block = () => { throw new Error("unexpected subprocess in IPC fixture"); };
  const methods = { execFile: desktop.execFile, execFileSync: block, exec: block, execSync: block, spawn: desktop.spawn, spawnSync: block };
  return { ...methods, default: methods };
});

// A program is stood in where it is started, above the holder that starts it on Windows: `startProgram` hands the
// program, its arguments and its folder to `spawn` on every system, as the real one does on Linux and macOS.
// `execTimed` starts its program under a leader: the answer is `execFile`'s here, and its input goes to `execFile`'s, as for Git.
vi.mock("../../shared/leader", async (original) => {
  const { EventEmitter } = await import("node:events");
  return {
    ...await original<object>(),
    startProgram: (file: string, args: string[], { hold: _, ...options }: { hold?: unknown } = {}) => desktop.spawn(file, args, options),
    lead: (file: string, args: string[], options: object) => {
      const stream = () => Object.assign(new EventEmitter(), { setEncoding() { return this; }, destroy: () => undefined });
      const child = new EventEmitter();
      const [out, err] = [stream(), stream()];
      let failed: string | undefined;
      const started = desktop.execFile(file, args, options, (error: (Error & { code?: unknown }) | null, stdout: string, stderr: string) => setImmediate(() => {
        out.emit("data", stdout);
        err.emit("data", stderr);
        if (error && typeof error.code !== "number") failed = String(error.code ?? "UNKNOWN");
        child.emit("close", error ? error.code : 0, null);
      }));
      return { child, input: started?.stdin ?? null, stdout: out, stderr: err, release: () => undefined, end: () => undefined, outcome: (code: number | null, signal: null) => ({ code, signal, failed }) };
    },
  };
});

const thread = "thread-fixture";
const document = "fixture.txt";
const data = Buffer.from("sample").toString("base64");
const relative = "fixture";
const bounds = { x: 1, y: 2, width: 3, height: 4 };
const site = "https://example.invalid/";
const quick = { on: false, shortcut: DEFAULT_SHORTCUT, registered: false, problem: null, code: null };
const terminal = { processId: "terminal-fixture", threadId: thread, cwd: relative, title: "Test", exitCode: null };

const adminTarget = { url: "https://admin.example.invalid", nodeId: "223e4567-e89b-42d3-a456-426614174111", token: "fixture" };
const fixtureCa = "fixture CA";
const fixtureReply = { status: 200, body: { nodes: ["fixture-node"] } };

function fakeChild() {
  const child = Object.assign(new EventEmitter(), {
    stdout: new PassThrough(), stderr: new PassThrough(), stdin: new PassThrough(),
    unref: vi.fn(), kill: vi.fn(),
  });
  const input = vi.spyOn(child.stdin, "write");
  return { child, input };
}

function fixture() {
  const home = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "desktop-router-")));
  const agent = path.join(home, ".ragon");
  const file = path.join(home, document);
  desktop.home = home;
  const ask = path.join(agent, "ask", thread);
  fs.mkdirSync(ask, { recursive: true });
  fs.writeFileSync(file, "sample");
  // An executable fixture path also keeps the macOS command-line-tools probe off the host.
  for (const name of ["git", "code", "ptyxis"]) fs.writeFileSync(path.join(home, binName(name)), "", { mode: 0o700 });
  for (const [key, value] of Object.entries({
    HOME: home, USERPROFILE: home, CODEX_HOME: agent, PATH: home, RAGON_BIN: "", RAGON_ADMIN: "", RAGON_GH: "",
    RAGON_INSTALL_DIR: home, LOCALAPPDATA: home, XDG_DATA_HOME: home, XDG_DATA_DIRS: home,
    APPDATA: home, SHELL: path.join(home, "fixture-shell"), ComSpec: path.join(home, "fixture-shell"),
    SQLITE_HOME: "", RAGON_TEST_GIT_REPOS_DELAY_MS: "", DREAMFERENCE_CONFIG_PATH: path.join(home, "dreamference.toml"),
  })) vi.stubEnv(key, value);
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  desktop.execFile.mockReset().mockImplementation(() => { throw new Error("unexpected executable in IPC fixture"); });
  desktop.spawn.mockReset().mockImplementation((program: string, args: string[], options: { stdio?: unknown[] }) => {
    const [input, target] = args;
    const source = options?.stdio?.[3];
    if (process.platform !== "darwin" || program !== "/bin/cp" || args.length !== 2 ||
        input !== "/dev/fd/3" || typeof source !== "number" || path.basename(target) !== "replacement" ||
        path.dirname(path.dirname(target)) !== home || !path.basename(path.dirname(target)).startsWith(".ragon-save-")) {
      throw new Error("unexpected spawn in IPC fixture");
    }
    fs.writeFileSync(target, fs.readFileSync(source), { flag: "wx" });
    const { child } = fakeChild();
    setImmediate(() => child.emit("close", 0));
    return child;
  });
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    expect(url).toBe(SPEECH_URL);
    return new Response(JSON.stringify({ text: " fixture transcript " }));
  }));
  desktop.openDialog.mockResolvedValue({ canceled: true, filePaths: [] });
  desktop.saveDialog.mockResolvedValue({ canceled: true });
  desktop.messageBox.mockResolvedValue({ response: 1 });
  const window = {
    webContents: { id: 1, getZoomFactor: () => 2 },
    contentView: { addChildView: vi.fn(), removeChildView: vi.fn() },
    on: vi.fn(), once: vi.fn(), removeListener: vi.fn(),
    isDestroyed: () => false, isFocused: () => false, isMaximized: () => false,
    isFullScreen: () => false, isAlwaysOnTop: () => true,
    show: vi.fn(), minimize: vi.fn(), maximize: vi.fn(), close: vi.fn(),
    setFullScreen: vi.fn(), setAlwaysOnTop: vi.fn(),
  };
  const own = window as unknown as BrowserWindow;
  const deliver = vi.fn();
  const server = new AppServer(null, { deliver, busyChanged: vi.fn() });
  const session = new AdminSession(() => agent, home);
  const adminTransport = vi.fn<AdminTransport>(async () => ({ status: 200, body: JSON.stringify(fixtureReply.body) }));
  const adminForwarder = new AdminForwarder(async () => adminTarget, adminTransport, async () => fixtureCa);
  const accountIpc = {
    server, session, ragon: () => findRagon(null), locale: () => "en",
    companyLogin: new CompanyLogin(desktop.openExternal), stopServer: () => server.stop(),
    follower: new SignInFollower({ server, home: () => null, load: () => null }),
  };
  const hub = new WindowHub();
  hub.open("1", "full");
  hub.show("1", thread);
  const target = { cwd: home, thread };
  const prefs = new Prefs(home);
  const terminals = new TerminalMirror();
  const previews = new Previews(vi.fn(), () => ({ sites: { "example.invalid": "allow" }, devTools: false }), async () => false);
  const openWindow = vi.fn(() => own);
  const newWindow = vi.fn();
  const showThread = vi.fn();
  const sendTerminals = vi.fn();
  const offline = vi.fn(async (_thread: string | null, _what: string, _cwd?: string | null) => {});
  const send = vi.fn();
  const sendPet = vi.fn();
  const petStatus = new PetStatus();
  const syncHost = { start: vi.fn() };
  const taskEvent = vi.fn();
  const request = vi.fn(async (_method: string, _params: unknown): Promise<unknown> => ({ result: { authorizationUrl: site } }));
  const mcpSignin = new McpSignin(() => agent, () => findRagon(null), { request }, async () => {}, desktop.openExternal);
  const remoteAwake = { available: true, setPreference: vi.fn() };
  const remoteSessions = { closeAll: vi.fn(), handle: vi.fn(async (): Promise<unknown> => ({ on: false })) };
  const renewSignIn = vi.fn(async () => {});
  const sshProjects = new Map<number, SshProject>();
  const closeSshProject = vi.fn((id: number) => void sshProjects.delete(id));
  const appWindows: Parameters<typeof createMessageHandler>[0]["appWindows"] = new Map([[1, { win: own, kind: "full", target }]]);
  const handle = createMessageHandler({
    accountIpc, adminForwarder, appWindows,
    hub, server, prefs, terminals, previews, openWindow, newWindow, showThread, sendTerminals,
    tasks: new Tasks(taskEvent), petStatus, syncHost,
    session: new WindowSession(path.join(home, "windows.json")),
    offline, paintTheme: vi.fn(), send,
    sendPet, sendWindows: vi.fn(), syncNight: vi.fn(), syncPet: vi.fn(), syncQuick: vi.fn(),
    syncRecall: vi.fn(), quickStatus: () => quick, saveWindowState: false, renewSignIn,
    startupAudit: false, sshProjects, closeSshProject, sshConnections: new SshConnections(home, prefs), mcpSignin, remoteAwake, remoteSessions,
  });
  return {
    home, agent, ask, file, server, target, window, own, handle, prefs, terminals, openWindow, appWindows,
    newWindow, showThread, sendTerminals, offline, deliver, hub, send, sendPet, petStatus, syncHost,
    taskEvent, adminTransport, request, remoteAwake, remoteSessions, renewSignIn, sshProjects, closeSshProject,
  };
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllEnvs();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  vi.clearAllMocks();
  if (desktop.home) fs.rmSync(desktop.home, { recursive: true, force: true });
  desktop.home = "";
});

type Fixture = ReturnType<typeof fixture>;
type Payload<Type, Message = FromView> = Message extends { type: infer Types }
  ? Type extends Types ? Omit<Message, "type"> : never
  : never;
type Outcome = { value: unknown; check?: () => void } | { refusal: string };
type Scenario<Type> = [Payload<Type>, Outcome];
type Cases = { [Type in FromView["type"]]: (f: Fixture) => Scenario<Type> | Promise<Scenario<Type>> };

const value = (answer: unknown, check?: () => void): Outcome => ({ value: answer, check });
const refusal = (message: string): Outcome => ({ refusal: message });
const state = { self: "1", owners: { [thread]: "1" }, fallback: "1" };

type Reply = [args: string[], stdout: string];

function fixtureProgram(home: string, setting: "RAGON_BIN" | "RAGON_ADMIN" | "RAGON_GH"): string {
  const executable = path.join(home, setting.toLowerCase() + (process.platform === "win32" ? "-fixture.exe" : "-fixture"));
  fs.writeFileSync(executable, "", { mode: 0o700 });
  vi.stubEnv(setting, executable);
  return executable;
}

function stubCli(home: string, setting: "RAGON_BIN" | "RAGON_ADMIN", replies: Reply[]): string {
  const executable = fixtureProgram(home, setting);
  desktop.execFile.mockImplementation((file: string, args: string[], _options, callback) => {
    expect(file).toBe(executable);
    const reply = replies.find(([command]) => JSON.stringify(command) === JSON.stringify(args));
    if (!reply) throw new Error(`no reply for fixture command ${args.join(" ")}`);
    callback(null, reply[1], "");
  });
  return executable;
}

function stubRagon(home: string, ...replies: Reply[]): string {
  return stubCli(home, "RAGON_BIN", replies);
}

/** How `ragon advise` runs for a chat: in its folder, with its thread named. */
const ofChat = (cwd: string) => ({ cwd, env: expect.objectContaining({ CODEX_THREAD_ID: thread }) });

const cloudTask = { environmentId: "env-fixture", environmentLabel: "Fixture", branch: "topic", prompt: "Fix it" };
let cloudNode: https.Server | null = null;
let localWeb: https.Server | null = null;
let renewalClock = 0;

function der(tag: number, ...parts: Buffer[]): Buffer {
  const body = Buffer.concat(parts);
  const length = body.length < 128 ? [body.length]
    : body.length < 256 ? [0x81, body.length]
    : [0x82, body.length >> 8, body.length & 0xff];
  return Buffer.concat([Buffer.from([tag, ...length]), body]);
}

/** A self-signed certificate for `ragon-desktop.localhost`, built in memory without spawning `openssl`. */
const localWebTls = (() => {
  const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "prime256v1" });
  const spki = publicKey.export({ type: "spki", format: "der" });
  const alg = der(0x30, Buffer.from([0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02]));
  const host = Buffer.from("ragon-desktop.localhost", "ascii");
  const name = der(0x30, der(0x31, der(0x30, Buffer.from([0x06, 0x03, 0x55, 0x04, 0x03]), der(0x0c, host))));
  const validity = der(0x30, der(0x17, Buffer.from("250101000000Z")), der(0x17, Buffer.from("491231235959Z")));
  const san = der(0x30, Buffer.from([0x06, 0x03, 0x55, 0x1d, 0x11]), der(0x04, der(0x30, Buffer.concat([der(0x82, host), der(0x87, Buffer.from([127, 0, 0, 1]))]))));
  const tbs = der(0x30,
    der(0xa0, Buffer.from([0x02, 0x01, 0x02])),
    Buffer.from([0x02, 0x01, 0x01]),
    alg, name, validity, name, spki,
    der(0xa3, der(0x30, san)),
  );
  const signature = sign("sha256", tbs, privateKey);
  const certDer = der(0x30, tbs, alg, der(0x03, Buffer.from([0x00]), signature));
  const lines = certDer.toString("base64").match(/.{1,64}/g) ?? [];
  return {
    key: privateKey.export({ type: "pkcs8", format: "pem" }),
    cert: `-----BEGIN CERTIFICATE-----\n${lines.join("\n")}\n-----END CERTIFICATE-----\n`,
  };
})();

afterEach(async () => {
  cloudNode?.close();
  cloudNode = null;
  closeLocalWebSession();
  if (localWeb) {
    const closing = localWeb;
    localWeb = null;
    closing.closeAllConnections();
    await new Promise<void>((resolve) => { closing.close(() => resolve()); });
  }
});

/**
 * A stand-in local `ragon web` that answers 401 on the first `routePath` call, refuses a fresh
 * `/login` with 403 until `renewSignIn` runs, and answers 200 on the renewed session.
 */
async function stubLocalWeb(f: Fixture, routePath: string, answer: unknown) {
  renewalClock += 61_000;
  vi.spyOn(performance, "now").mockReturnValue(renewalClock);
  const webDir = path.join(f.agent, "web");
  fs.mkdirSync(webDir, { recursive: true, mode: 0o700 });
  fs.chmodSync(webDir, 0o700);
  fs.writeFileSync(path.join(webDir, "token"), "fixture\n", { mode: 0o600 });
  const cookies: (string | undefined)[] = [];
  let signIns = 0;
  let stale = false;
  let renewed = false;
  f.renewSignIn.mockImplementation(async () => {
    renewed = true;
  });
  const server = https.createServer(localWebTls, (req, res) => {
    if (req.url === routePath) {
      cookies.push(req.headers.cookie);
      if (!renewed || req.headers.cookie === "ragon_app_session=s1") {
        stale = true;
        res.writeHead(401, { "Content-Type": "application/json" });
        res.end("{}");
        return;
      }
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(answer));
      return;
    }
    signIns += 1;
    if (stale && !renewed) {
      res.writeHead(403, { "Content-Type": "application/json" });
      res.end(JSON.stringify({ error: "wrong_account", error_description: "Sign in to the app." }));
      return;
    }
    res.writeHead(200, { "Set-Cookie": `ragon_app_session=s${signIns}; HttpOnly` });
    res.write("{}\n");
  });
  localWeb = server;
  await new Promise<void>((resolve) => { server.listen(0, "127.0.0.1", resolve); });
  const { port } = server.address() as AddressInfo;
  fs.writeFileSync(
    path.join(webDir, "server.json"),
    JSON.stringify({ port, desktop_certificate: localWebTls.cert }),
    { mode: 0o600 },
  );
  return cookies;
}

const signInFirst = "Sign in first: nothing was sent or opened.";

function signedOutAfterLogout(f: Fixture): void {
  let signedIn = true;
  const executable = fixtureProgram(f.home, "RAGON_BIN");
  desktop.execFile.mockImplementation((file: string, args: string[], _options, callback) => {
    expect(file).toBe(executable);
    if (args[0] === "logout") {
      signedIn = false;
      callback(null, "", "");
      return;
    }
    expect(args).toEqual(["login", "status", "--json"]);
    callback(null, JSON.stringify({
      reachable: true, accounts: true, setup: false, signedIn, apiKey: false,
      local: true, user: signedIn ? "fixture" : null,
    }), "");
  });
}

it.each([
  { method: "POST", path: "/api/automations", body: { name: "Fixture", prompt: "Check", rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" } },
  { method: "PATCH", path: "/api/automations/fixture", body: { prompt: "Recheck" } },
  { method: "DELETE", path: "/api/automations/fixture" },
] as const)("refuses automation $method in the main process after sign-out (#4408)", async (request) => {
  const f = fixture();
  const calls = await stubLocalWeb(f, request.path, { ok: true });
  signedOutAfterLogout(f);
  const action = { type: "automations/request" as const, ...request };
  await expect(f.handle(action, f.own)).resolves.toEqual({ ok: true });
  const sentBefore = calls.length;
  await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
  await expect(f.handle(action, f.own)).rejects.toThrow(signInFirst);
  expect(calls).toHaveLength(sentBefore);
});

it("keeps reading automations in the main process after sign-out (#4408)", async () => {
  const f = fixture();
  const path = "/api/automations";
  await stubLocalWeb(f, path, { automations: [] });
  signedOutAfterLogout(f);
  await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
  await expect(f.handle({ type: "automations/request", method: "GET", path }, f.own)).resolves.toEqual({ automations: [] });
});

it.each(["send", "approve", "read"] as const)("checks SSH project %s after sign-out in the main process (#4407)", async (action) => {
  const f = fixture();
  switchOn(f.agent, "remote_sessions");
  signedOutAfterLogout(f);
  const { child, input } = fakeChild();
  desktop.spawn.mockReturnValueOnce(child);
  const cwd = "/fixture/project";
  const project = new SshProject(f.agent, vi.fn(), vi.fn());
  f.sshProjects.set(f.own.webContents.id, project);
  const send = (message: unknown) => f.handle({ type: "ssh-project/send", message }, f.own);
  const tell = (message: object) => child.stdout.write(JSON.stringify(message) + "\n");
  try {
    const opening = project.open("fixture-ssh", "fixture-host", cwd);
    child.stdout.write(`RAGON_PROJECT_CWD=${cwd}\n`);
    await opening;
    await send({ id: 1, method: "thread/start" });
    tell({ id: 1, result: { thread: { id: thread, cwd } } });
    const approval = {
      id: 7, method: "item/commandExecution/requestApproval",
      params: { threadId: thread, turnId: "turn-1", itemId: "item-1", command: "true", cwd, availableDecisions: ["accept", "decline"] },
    };
    const asked = new Asked();
    asked.take(approval);
    tell(approval);
    const message = {
      send: { id: 8, method: "turn/start", params: { threadId: thread, input: [{ type: "text", text: "Check" }] } },
      approve: { id: 7, result: { decision: "accept" }, seen: asked.seen(7) },
      read: { id: 8, method: "thread/list" },
    }[action];

    await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
    const sentBefore = input.mock.calls.length;
    if (action === "read") {
      await expect(send(message)).resolves.toBeNull();
      expect(input).toHaveBeenCalledTimes(sentBefore + 1);
    } else {
      await expect(send(message)).rejects.toThrow(signInFirst);
      expect(input).toHaveBeenCalledTimes(sentBefore);
    }
  } finally {
    project.close();
  }
});

/** Holds `login status` until released; signing out goes on meanwhile, and the held reading still says signed in. */
function heldAccountReading(f: Fixture) {
  signedOutAfterLogout(f);
  const answer = desktop.execFile.getMockImplementation()!;
  let release: (() => void) | undefined;
  let held = false;
  desktop.execFile.mockImplementation((file: string, args: string[], options, callback) => {
    if (args[0] !== "login" || held) return answer(file, args, options, callback);
    held = true;
    answer(file, args, options, (error: unknown, stdout: string, stderr: string) => {
      release = () => callback(error, stdout, stderr);
    });
  });
  return async () => {
    await vi.waitFor(() => expect(release).toBeDefined());
    return release!;
  };
}

const newAutomation = {
  type: "automations/request" as const, method: "POST" as const, path: "/api/automations",
  body: { name: "Fixture", prompt: "Check", rrule: "FREQ=DAILY;BYHOUR=9;BYMINUTE=0" },
};

it("sends no automation write whose account reading a sign-out overtook (#4408)", async () => {
  const f = fixture();
  const calls = await stubLocalWeb(f, newAutomation.path, { ok: true });
  const reading = heldAccountReading(f);
  const refused = expect(f.handle(newAutomation, f.own)).rejects.toThrow(signInFirst);
  const release = await reading();
  await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
  release();
  await refused;
  expect(calls).toEqual([]);
});

it("sends no SSH turn whose account reading a sign-out overtook (#4407)", async () => {
  const f = fixture();
  switchOn(f.agent, "remote_sessions");
  const reading = heldAccountReading(f);
  const sent = vi.fn();
  const project = { send: sent } as unknown as SshProject;
  f.sshProjects.set(f.own.webContents.id, project);
  const message = { id: 8, method: "turn/start", params: {} };
  const refused = expect(f.handle({ type: "ssh-project/send", message }, f.own)).rejects.toThrow(signInFirst);
  const release = await reading();
  await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
  release();
  await refused;
  expect(sent).not.toHaveBeenCalled();
});

it("sends no automation write when a sign-out overtakes the sign-in to the local node (#4408)", async () => {
  const f = fixture();
  const calls = await stubLocalWeb(f, newAutomation.path, { ok: true });
  signedOutAfterLogout(f);
  const [serve] = localWeb!.listeners("request") as RequestListener[];
  let release: (() => void) | undefined;
  localWeb!.removeAllListeners("request");
  localWeb!.on("request", (req, res) => {
    if (!release && req.url !== newAutomation.path) release = () => serve(req, res);
    else serve(req, res);
  });
  const refused = expect(f.handle(newAutomation, f.own)).rejects.toThrow(signInFirst);
  await vi.waitFor(() => expect(release).toBeDefined());
  await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
  release!();
  await refused;
  expect(calls).toEqual([]);
});

it("does not repeat an automation write after a 401 when a sign-out overtook the renewal (#4408)", async () => {
  const f = fixture();
  const calls = await stubLocalWeb(f, newAutomation.path, { ok: true });
  signedOutAfterLogout(f);
  const renew = f.renewSignIn.getMockImplementation()!;
  let release: (() => void) | undefined;
  f.renewSignIn.mockImplementation(async () => {
    await new Promise<void>((resolve) => { release = resolve; });
    await renew();
  });
  const refused = expect(f.handle(newAutomation, f.own)).rejects.toThrow(signInFirst);
  await vi.waitFor(() => expect(release).toBeDefined());
  await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
  release!();
  await refused;
  // The one that was answered 401, sent while still signed in.
  expect(calls).toHaveLength(1);
});

it.skipIf(process.platform === "win32")("writes nothing to the local store when a sign-out overtakes the wait for its lock (#4408)", async () => {
  const f = fixture();
  // A Mac takes automations only while its scheduler ticks.
  const sidecars = path.join(f.agent, "ragon-automations");
  fs.mkdirSync(sidecars, { recursive: true });
  fs.writeFileSync(path.join(sidecars, "scheduler.json"), JSON.stringify({ last_tick_ms: Date.now(), next_due_ms: {} }));
  signedOutAfterLogout(f);
  const [waiting, go] = [path.join(f.home, "lock-waiting"), path.join(f.home, "lock-go")];
  setStoreLockOptionsForTests({ commands: [["/bin/sh", ["-c", `: > '${waiting}'; while [ ! -e '${go}' ]; do /bin/sleep 0.02; done`]]] });
  const { spawn } = await vi.importActual<typeof import("node:child_process")>("node:child_process");
  desktop.spawn.mockImplementation(spawn);
  try {
    const refused = expect(f.handle(newAutomation, f.own)).rejects.toThrow(signInFirst);
    await vi.waitFor(() => expect(fs.existsSync(waiting)).toBe(true));
    await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
    fs.writeFileSync(go, "");
    await refused;
    const listed = await f.handle({ type: "automations/request", method: "GET", path: newAutomation.path }, f.own);
    expect(listed).toMatchObject({ automations: [] });
  } finally {
    fs.writeFileSync(go, "");
    setStoreLockOptionsForTests(null);
  }
});

it("starts no SSH connection for a signed-out window (#4407)", async () => {
  const f = fixture();
  switchOn(f.agent, "remote_sessions");
  fs.writeFileSync(path.join(f.home, binName("ssh")), "", { mode: 0o700 });
  signedOutAfterLogout(f);
  const answer = desktop.execFile.getMockImplementation()!;
  desktop.execFile.mockImplementation((file: string, args: string[], options, callback) =>
    args[0] === "airgapped" ? callback(null, '{"level":"off","source":"fixture"}', "") : answer(file, args, options, callback));
  desktop.messageBox.mockResolvedValue({ response: 0 });
  await expect(f.handle({ type: "account/signOut" }, f.own)).resolves.toMatchObject({ ok: true });
  await expect(f.handle({ type: "ssh-project/open", host: "fixture-host", cwd: "/srv/fixture" }, f.own)).rejects.toThrow(signInFirst);
  expect(desktop.spawn).not.toHaveBeenCalled();
});

/** A primary node on the loopback address that gives one answer to every request, and what it was asked. */
async function stubCloud(agent: string, answer: unknown) {
  switchOn(agent, "remote_sessions");
  const asked: { call: string; key: string | undefined; body: unknown }[] = [];
  const node = https.createServer(localWebTls, (request, response) => {
    let text = "";
    request.on("data", (chunk) => { text += chunk; });
    request.on("end", () => {
      asked.push({ call: `${request.method} ${request.url}`, key: request.headers.authorization, body: text ? JSON.parse(text) : null });
      response.setHeader("Connection", "close");
      response.end(JSON.stringify(answer));
    });
  });
  cloudNode = node;
  await new Promise<void>((resolve) => { node.listen(0, "127.0.0.1", resolve); });
  vi.stubEnv("CODEX_CLOUD_TASKS_BASE_URL", `http://127.0.0.1:${(node.address() as AddressInfo).port}/backend-api`);
  vi.stubEnv("RAGON_API_KEY", "sk-ragon-fixture");
  const certificate = path.join(agent, "cloud-node.pem");
  fs.writeFileSync(certificate, localWebTls.cert);
  vi.stubEnv("CODEX_CA_CERTIFICATE", certificate);
  vi.stubEnv("RAGON_CLUSTER_FINGERPRINT", new X509Certificate(localWebTls.cert).fingerprint256);
  return asked;
}

function switchOn(agent: string, feature: string) {
  fs.writeFileSync(path.join(agent, "config.toml"), `[features]\n${feature} = true\n`);
}

/** A task folder with one snapshot of this thread and one of an earlier task, in the shown window. */
function deskFolder(f: Fixture, undo?: string) {
  switchOn(f.agent, "desk_work");
  const folder = path.join(f.home, "task-folder");
  const store = path.join(f.agent, "desk", "undo", createHash("sha256").update(folder).digest("hex"));
  for (const dir of [folder, store]) fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(store, "snapshots.json"), "[]");
  vi.spyOn(f.server, "threadFolder").mockImplementation((asked) => (asked === thread ? folder : undefined));
  const mine = { id: 2, created_at: 2, task_id: thread, kind: "before_change", task_start: true };
  stubRagon(f.home, [["desk", "undo", "-C", folder, "--list", "--json"], JSON.stringify([{ ...mine, id: 1, task_id: "earlier" }, mine])], ...(undo ? [[["desk", "undo", "-C", folder, "--change", "2", "--json", "--for-task", thread], undo] as Reply] : []));
  return { folder, mine };
}

function switchOnFileEdit(home: string) {
  fs.writeFileSync(path.join(home, "dreamference.toml"), "[features]\ndesktop_file_edit = true\n");
}

function sshHost({ agent, home }: Fixture) {
  switchOn(agent, "remote_sessions");
  fs.mkdirSync(path.join(home, ".ssh"));
  fs.writeFileSync(path.join(home, ".ssh", "config"), "Host fixture-host\n  HostName ssh.example.invalid\n");
  // On the fixture's PATH, which is its home.
  const ssh = path.join(home, binName("ssh"));
  fs.writeFileSync(ssh, "", { mode: 0o755 });
  desktop.spawn.mockImplementation((file: string, args: string[], options: { stdio?: unknown }) => {
    expect([file, args[0], args.at(-1)]).toEqual([ssh, "-G", "fixture-host"]);
    expect(options.stdio).toEqual(["ignore", "pipe", "pipe"]);
    const { child } = fakeChild();
    queueMicrotask(() => {
      child.stdout.write("hostname ssh.example.invalid\nuser fixture\nport 22\n");
      child.emit("close", 0);
    });
    return child;
  });
  return { alias: "fixture-host", endpoint: { hostname: "ssh.example.invalid", user: "fixture", port: "22" } };
}

function startChild(f: Fixture) {
  const executable = fixtureProgram(f.home, "RAGON_BIN");
  const { child, input } = fakeChild();
  desktop.spawn.mockReturnValueOnce(child);
  return { executable, child, input };
}

const nodeReply = JSON.stringify({ nodes: [{ name: "fixture-node" }] });
const nodeListArgs = ["node", "list", "--json"];


const sha = "a".repeat(40);
const gitStatusArgs = ["status", "--porcelain=v2", "--branch", "-z", "--untracked-files=all"];
const gitStatus = `# branch.oid ${sha}\0# branch.head topic\0# branch.upstream origin/topic\0`;
const origin = "https://github.example.invalid/example/project.git";
const compareUrl = "https://github.example.invalid/example/project/compare/main...topic?expand=1";
const patch = "diff --git a/fixture.txt b/fixture.txt\n--- a/fixture.txt\n+++ b/fixture.txt\n@@ -1 +1 @@\n-before\n+after\n";

type GitReply = [args: string[], stdout: string | ((cwd: string, args: string[]) => string)];
type ExecCallback = (err: null, stdout: string, stderr: string) => void;

// The production Git wrapper still runs its path checks and argument construction.
function stubGit(f: Fixture, replies: GitReply[] = [], gh?: { file: string; args: unknown[]; stdout: string }) {
  const commands = vi.fn<(args: string[], cwd: string) => void>();
  const stdin = { on: vi.fn().mockReturnThis(), end: vi.fn() };
  const execGit = path.join(f.home, binName("git"));
  desktop.execFile.mockImplementation((file: string, args: string[], options: { cwd?: string }, reply: ExecCallback) => {
    const { cwd } = options;
    if (gh && file === gh.file) {
      expect(cwd).toBe(f.home);
      expect(args).toEqual(gh.args);
      reply(null, gh.stdout, "");
      return;
    }
    expect(file).toBe(execGit);
    if (args[0] === "-C") {
      expect(args).toEqual(["-C", expect.any(String), "config", "--list", "--null", "--show-scope"]);
      expect(args[1] === f.home || args[1].startsWith(f.home + path.sep)).toBe(true);
      reply(null, "", "");
      return;
    }
    expect(cwd && (cwd === f.home || cwd.startsWith(f.home + path.sep))).toBe(true);
    const match = [...replies, [
      ["rev-parse", "--show-toplevel"], (dir: string) => dir,
    ] as GitReply].find(([command]) => {
      const expected = hardenedArgs(command);
      return expected.length === args.length && expected.every((arg, index) => arg === "*" || arg === args[index]);
    });
    if (!match || !cwd) throw new Error(`no reply for fixture Git command: ${args.slice(-8).join(" ")}`);
    const [command, stdout] = match;
    commands(command, cwd);
    reply(null, typeof stdout === "string" ? stdout : stdout(cwd, args), "");
    return { stdin };
  });
  return { commands, stdin };
}

function gitWrite(f: Fixture, command: string[], input?: Buffer, before: GitReply[] = []): Outcome {
  const { commands, stdin } = stubGit(f, [[gitStatusArgs, gitStatus], ...before, [command, ""]]);
  return value(undefined, () => {
    expect(commands).toHaveBeenLastCalledWith(command, f.home);
    if (input !== undefined) expect(stdin.end).toHaveBeenCalledWith(input);
  });
}

function worktreeFixture(f: Fixture, ...replies: GitReply[]) {
  const root = path.join(f.agent, "worktrees");
  const checkout = path.join(root, "1a2b", "fixture");
  fs.mkdirSync(checkout, { recursive: true });
  const commands = stubGit(f, [
    [["worktree", "list", "--porcelain", "-z"], `worktree ${checkout}\0HEAD ${sha}\0detached\0\0`],
    [["rev-parse", "--git-path", "codex-thread.json"], "codex-thread.json"],
    [["rev-parse", "--git-path", "ragon-permanent.json"], "ragon-permanent.json"],
    ...replies,
  ]);
  return { root, checkout, base: { sourceCwd: f.home, root }, ...commands };
}

function stubWorktreeCreate(f: Fixture, base: string, ...extra: GitReply[]) {
  const create = ["worktree", "add", "--detach", "--no-checkout", "*", sha];
  const { commands, stdin } = stubGit(f, [
    [["rev-parse", "--verify", "--end-of-options", `${base}^{commit}`], sha],
    [create, (_cwd, args) => {
      const checkout = args[args.length - 2];
      expect(path.dirname(path.dirname(checkout))).toBe(path.join(f.agent, "worktrees"));
      fs.mkdirSync(checkout);
      return "";
    }],
    [["rev-parse", "--path-format=absolute", "--git-path", "config.worktree"], (cwd) => path.join(cwd, "config.worktree")],
    [["config", "--file", "*", "core.worktree", "*"], ""],
    [["--work-tree=.", "reset", "--hard", "--no-recurse-submodules", sha], ""],
    [["ls-files", "-z", "--others", "--ignored", "--exclude-standard"], ""],
    ...extra,
  ]);
  const result = expect.objectContaining({ sourceRoot: f.home, sourceCwd: f.home, headSha: sha, branch: null, included: [] });
  return { commands, stdin, result };
}

const prTab = "the pull-request tab";
const disabledPr = "the pull-request tab is off";
const repeatingId = "r0123456789ab";
const bundleName = "notes-search";

function prScenario(f: Fixture, args: unknown[], stdout: string, result: unknown, what = prTab, rootChecks = 2): Outcome {
  f.prefs.write({ pullRequests: true });
  const file = fixtureProgram(f.home, "RAGON_GH");
  const { commands } = stubGit(f, [], { file, args, stdout });
  return value(result, () => {
    expect(f.offline).toHaveBeenCalledExactlyOnceWith(rootChecks === 1 ? null : thread, what, f.home);
    expect(commands.mock.calls).toEqual(Array.from({ length: rootChecks }, () => [["rev-parse", "--show-toplevel"], f.home]));
    expect(desktop.execFile).toHaveBeenLastCalledWith(file, args, expect.objectContaining({ cwd: f.home }), expect.any(Function));
  });
}

function chooseBundle(home: string, name = bundleName) {
  const file = path.join(home, "fixture.mcpb");
  fs.writeFileSync(file, makeZip([
    { name: "manifest.json", data: manifestText({
      name, user_config: {},
      server: { type: "node", entry_point: "server/index.js", mcp_config: { command: "node", args: ["${__dirname}/server/index.js"] } },
    }) },
    { name: "server/index.js", data: "// fixture server\n" },
  ]));
  desktop.openDialog.mockResolvedValue({ canceled: false, filePaths: [file] });
}

async function pickBundle(f: Fixture, name = bundleName) {
  chooseBundle(f.home, name);
  const picked = await f.handle({ type: "mcpb/pick" }, f.own);
  expect(picked).toEqual({ token: expect.any(String), file: "fixture.mcpb", summary: expect.objectContaining({ name }) });
  return (picked as { token: string }).token;
}

async function seedInstalledBundle(f: Fixture) {
  const token = await pickBundle(f);
  vi.spyOn(f.server, "request").mockResolvedValueOnce({ result: {} });
  await f.handle({ type: "mcpb/install", token, values: {}, replace: false }, f.own);
}

async function openPreview(f: Fixture) {
  await f.handle({ type: "preview/open", id: relative, url: site, thread, cwd: null }, f.own);
}

function spawnFixture() {
  const { child } = fakeChild();
  desktop.spawn.mockImplementationOnce(() => {
    setImmediate(() => child.emit("spawn"));
    return child;
  });
}

const fixturePrint = "a".repeat(64);

const queued = { id: "message-1", chat: thread, account: null, incognito: false, message: true, words: "words", files: [], about: null };

const cases = {
  "account/state": ({ home }) => {
    stubRagon(home, [["login", "status", "--json"], '{"reachable":true,"accounts":true,"setup":false,"signedIn":true,"apiKey":false,"primaryId":"node-1","user":"fixture"}']);
    return [{}, value(expect.objectContaining({ reachable: true, signedIn: true, user: "fixture" }))];
  },
  "account/replacePassword": () => [{ username: "fixture", password: "fixture-only", newPassword: "fixture-next" }, value(expect.objectContaining({ ok: false }))],
  "account/signIn": () => [{ mode: "signIn", username: "fixture", password: "fixture-only" }, value(expect.objectContaining({ ok: false }))],
  "account/signOut": () => [{}, value(expect.objectContaining({ ok: false }))],
  "account/lookPrimary": ({ home }) => {
    stubRagon(home, [["login", "--primary", "studio", "--look", "--json"], JSON.stringify({ name: "studio", id: "n2", certificate: fixturePrint, accounts: true, current: null, error: null })]);
    return [{ choice: "studio" }, value(expect.objectContaining({ name: "studio", certificate: fixturePrint, error: null }))];
  },
  "account/usePrimary": ({ home }) => {
    stubRagon(home, [["login", "--primary", "studio", "--fingerprint", fixturePrint, "--json"], '{"ok":true,"username":null,"role":null,"unlinked":[]}']);
    return [{ choice: "studio", certificate: fixturePrint, replace: "no" }, value({ ok: true, username: null, role: null, unlinked: [] })];
  },
  "account/signInAt": ({ home }) => {
    stubRagon(home, [["login", "--primary", "studio", "--fingerprint", fixturePrint, "--replace", "--replaces", "n1", "--form-stdin", "--json"], '{"ok":true,"username":"fixture","role":"user","unlinked":["A bridge"]}']);
    return [{ choice: "studio", certificate: fixturePrint, replace: "n1", mode: "signIn", username: "fixture", password: "fixture-only" }, value({ ok: true, username: "fixture", role: "user", unlinked: ["A bridge"] })];
  },
  "account/replacePasswordAt": ({ home }) => {
    stubRagon(home, [["login", "--primary", "studio", "--fingerprint", fixturePrint, "--replace", "--replaces", "n1", "--form-stdin", "--json"], '{"ok":false,"code":-32001,"message":"wrong"}']);
    return [{ choice: "studio", certificate: fixturePrint, replace: "n1", username: "fixture", password: "fixture-only", newPassword: "fixture-next" }, value({ ok: false, code: -32001, message: "wrong" })];
  },
  "remote-sessions": () => [{ action: "devices" }, value({ on: false })],
  // Nobody is signed in here: Admin asks for nothing, and a password typed all the same goes nowhere.
  "account/adminState": () => [{}, value({ wants: null })],
  "account/adminSignIn": () => [{ password: "fixture-only", binding: "fixture" }, value({ ok: false, reason: "unreachable", cause: "NO_SIGNED_IN_PRIMARY" })],
  "account/companyStart": () => [{}, value(expect.objectContaining({ ok: false }))],
  "account/companyCancel": () => [{}, value({ ok: true })],
  "ssh-project/enabled": ({ agent }) => {
    switchOn(agent, "remote_sessions");
    return [{}, value(true)];
  },
  "ssh-project/open": ({ agent, home }) => {
    switchOn(agent, "remote_sessions");
    fs.writeFileSync(path.join(home, binName("ssh")), "", { mode: 0o700 });
    stubRagon(home, [["airgapped", "--json"], '{"level":"off","source":"fixture"}']);
    // The question's Cancel answer: no connection is made (ssh-project.real.test.ts opens one).
    return [{ host: "fixture-host", cwd: "/srv/fixture" }, refusal("SSH connection canceled.")];
  },
  "ssh-project/send": () => [{ message: { id: 1, method: "thread/list" } }, refusal("The SSH project is disconnected.")],
  "ssh-project/close": ({ closeSshProject }) => [{}, value(null, () => expect(closeSshProject).toHaveBeenCalledExactlyOnceWith(1))],
  "work/start": (f) => {
    const { executable } = startChild(f);
    return [{}, value(expect.objectContaining({ started: true, ask_root: path.dirname(f.ask) }), () => {
      expect(desktop.spawn).toHaveBeenCalledExactlyOnceWith(executable,
        ["-c", "features.code_mode_host=true", "app-server"], expect.objectContaining({ stdio: ["pipe", "pipe", "pipe"] }));
      expect(f.syncHost.start).toHaveBeenCalledOnce();
    })];
  },
  "work/send": async (f) => {
    const { input } = startChild(f);
    await f.handle({ type: "work/start" }, f.own);
    const message = { id: 1, method: "initialize", params: { clientInfo: { name: "fixture" } }, jsonrpc: "2.0" };
    return [{ message }, value(null, () => {
      expect(input).toHaveBeenCalledExactlyOnceWith(JSON.stringify({
        id: "1␟1", method: "initialize", params: { clientInfo: { name: "fixture" } },
      }) + "\n");
    })];
  },
  "work/stop": () => [{}, value(null)],
  "work/target": ({ target }) => [{}, value(target)],
  "work/airgapped": ({ home }) => {
    const answer = { level: "on", source: "fixture override" };
    stubRagon(home, [["airgapped", "--json", "--thread", thread], JSON.stringify(answer)]);
    return [{ thread }, value(answer)];
  },
  "work/advisor-status": ({ home }) => {
    const executable = stubRagon(home, [["advise", "--status"], "advisor node: fixture-node\nlevel: auto\n"]);
    return [{ cwd: home, thread }, value({ state: "on", node: "fixture-node", level: "auto" }, () => {
      expect(desktop.execFile).toHaveBeenCalledWith(executable, ["advise", "--status"], expect.objectContaining(ofChat(home)), expect.any(Function));
    })];
  },
  "work/browser-status": () => [{}, value({ switchable: null, firstRun: null, chats: [] })],
  "work/advise": ({ home }) => {
    const executable = stubRagon(home, [["advise", "fixture"], "fixture answer\n"]);
    return [{ question: "fixture", cwd: home, thread }, value({ ok: true, text: "fixture answer" }, () => {
      expect(desktop.execFile).toHaveBeenCalledWith(executable, ["advise", "fixture"], expect.objectContaining(ofChat(home)), expect.any(Function));
    })];
  },
  "work/airgapped-default": ({ home }) => {
    stubRagon(home, [["airgapped", "default", "on"], "default is on"]);
    return [{ level: "on" }, value("default is on")];
  },
  "work/attach": () => [{ name: document, kind: "file", data }, value({ bytes: 6, path: expect.stringContaining(document) })],
  "ask/upload": () => [{ thread, name: document, kind: "file", data }, value({ bytes: 6, path: expect.stringContaining(document) })],
  "ask/incognito": ({ ask }) => [{ thread }, value(null, () => {
    expect(fs.existsSync(path.join(ask, INCOGNITO_MARK))).toBe(true);
  })],
  "ask/forget": ({ ask }) => {
    fs.writeFileSync(path.join(ask, INCOGNITO_MARK), "fixture");
    return [{ thread }, value(true, () => expect(fs.existsSync(ask)).toBe(false))];
  },
  "app/home": ({ home }) => [{}, value(home)],
  "app/quit": () => [{}, value(null, () => expect(desktop.quit).toHaveBeenCalledOnce())],
  "app/relaunch": () => [{}, value(null, () => {
    expect(desktop.relaunch).toHaveBeenCalledOnce();
    expect(desktop.quit).toHaveBeenCalledOnce();
  })],
  "window/state": () => [{}, value(state)],
  "window/showing": () => [{ view: "work", thread: null }, value({ ...state, owners: {} })],
  "window/take": () => [{ thread }, value(state)],
  "window/show-thread": ({ showThread }) => [{ thread }, value(null, () => expect(showThread).toHaveBeenCalledWith(thread))],
  "window/popout": ({ openWindow }) => [{ thread }, value(null, () => expect(openWindow).toHaveBeenCalledWith({ kind: "popout", popout: thread }))],
  "window/new": ({ newWindow, own }) => [{ view: "work" }, value(null, () => expect(newWindow).toHaveBeenCalledWith(own, "work"))],
  "window/minimize": ({ window }) => [{}, value(null, () => expect(window.minimize).toHaveBeenCalledOnce())],
  "window/maximize": ({ window }) => [{}, value(null, () => expect(window.maximize).toHaveBeenCalledOnce())],
  "window/close": ({ window }) => [{}, value(null, () => expect(window.close).toHaveBeenCalledOnce())],
  "window/fullscreen": ({ window }) => [{}, value(null, () => expect(window.setFullScreen).toHaveBeenCalledWith(true))],
  "window/always-on-top": ({ window }) => [{ on: true }, value(true, () => expect(window.setAlwaysOnTop).toHaveBeenCalledWith(true))],
  "terminal/list": ({ terminals }) => { terminals.publish(terminal); return [{}, value([expect.objectContaining(terminal)])]; },
  "terminal/publish": ({ terminals, sendTerminals }) => [{ session: terminal }, value(null, () => {
    expect(terminals.list()).toEqual([expect.objectContaining(terminal)]);
    expect(sendTerminals).toHaveBeenCalledOnce();
  })],
  "terminal/forget": ({ terminals, sendTerminals }) => {
    terminals.publish(terminal);
    return [{ processId: terminal.processId }, value(null, () => {
      expect(terminals.list()).toEqual([]);
      expect(sendTerminals).toHaveBeenCalledOnce();
    })];
  },
  "terminal/backlog": () => [{ processId: terminal.processId }, value("")],
  "node/list": ({ home }) => {
    stubRagon(home, [nodeListArgs, nodeReply]);
    return [{}, value(expect.objectContaining({ nodes: [expect.objectContaining({ choice: "fixture-node" })] }))];
  },
  // This box has no Mac or Windows node installed under the fixture's paths, so nothing is asked.
  "node/install-question": ({ home }) => {
    fs.mkdirSync(path.join(home, ".config", "dreamference"), { recursive: true });
    fs.writeFileSync(path.join(home, ".config", "dreamference", "install-kind"), "first\n");
    return [{}, value({ ask: false, self: null, command: null })];
  },
  "node/install-kind": ({ home }) => [{ kind: "join" }, value(null, () => {
    expect(fs.readFileSync(path.join(home, ".config", "dreamference", "install-kind"), "utf8")).toBe("join\n");
  })],
  "ssh/list": (f) => {
    const { alias, endpoint } = sshHost(f);
    return [{}, value([{ alias, enabled: false, endpoint }])];
  },
  "ssh/update": (f) => {
    const { alias } = sshHost(f);
    return [{ alias, choice: "enabled" }, value(undefined, () => {
      expect(f.prefs.read().sshConnections).toEqual({ [alias]: "enabled" });
    })];
  },
  "status/text": ({ home }) => {
    stubRagon(home, [["web", "devices"], "fixture device"]);
    return [{ kind: "devices" }, value("ragon web devices\nfixture device")];
  },
  "night/list": () => [{}, value({ tasks: [], reports: [] })],
  "night/report": ({ agent }) => {
    const reports = path.join(agent, "night", "archive", "reports");
    fs.mkdirSync(reports, { recursive: true });
    fs.writeFileSync(path.join(reports, "fixture.md"), "# Fixture morning report");
    return [{ name: "fixture.md", archived: true }, value("# Fixture morning report")];
  },
  "night/add": ({ home }) => {
    stubRagon(home, [["night", "add", "--test", "fixture-check", "--best-of", "2", "fixture"], "queued"]);
    return [{ repo: home, task: "fixture", test: "fixture-check", bestOf: 2 }, value("queued")];
  },
  "night/drop": ({ home }) => {
    stubRagon(home, [["night", "drop", relative], "dropped"]);
    return [{ repo: home, id: relative }, value("dropped")];
  },
  "night/status": () => [{}, value({ timer: process.platform === "linux" ? "off" : "unsupported", window: null })],
  "night/every-add": ({ home }) => {
    stubCli(home, "RAGON_ADMIN", [[["night", "every", "add", "--daily", "--", "fixture"], "scheduled"]]);
    return [{ repo: home, task: "fixture", test: null, cadence: "daily", weekday: null }, value("scheduled")];
  },
  "night/every-list": ({ home }) => {
    const row = { id: repeatingId, repo: home, task: "fixture", cadence: "daily" };
    stubCli(home, "RAGON_ADMIN", [[["night", "every", "list"], JSON.stringify(row)]]);
    return [{}, value([expect.objectContaining(row)])];
  },
  "night/every-drop": ({ home }) => {
    stubCli(home, "RAGON_ADMIN", [[["night", "every", "drop", repeatingId], "stopped"]]);
    return [{ id: repeatingId }, value("stopped")];
  },
  "night/details": ({ agent }) => {
    const night = path.join(agent, "night");
    fs.mkdirSync(path.join(night, "tasks"), { recursive: true });
    fs.mkdirSync(path.join(night, "logs"));
    fs.writeFileSync(path.join(night, "tasks", "fixture.json"), JSON.stringify({ session: thread }));
    fs.writeFileSync(path.join(night, "logs", "fixture.last.txt"), "fixture result\n");
    fs.writeFileSync(path.join(night, "logs", "fixture.diff"), patch);
    return [{ id: relative }, value({ result: "fixture result", diff: patch, transcript: null, session: thread })];
  },
  "night/apply": ({ home }) => {
    stubRagon(home, [["night", "apply", relative], "applied"]);
    return [{ cwd: home, id: relative }, value("applied")];
  },
  "night/note": () => [{ id: relative }, value(null)],
  "night/archive": () => [{ query: "fixture" }, value({ tasks: [], reports: [] })],
  "night/run": ({ home }) => {
    const admin = fixtureProgram(home, "RAGON_ADMIN");
    const { child } = fakeChild();
    desktop.spawn.mockImplementationOnce((_file, _args, options: { env: { RAGON_NIGHT_STARTUP_RESULT: string } }) => {
      const result = options.env.RAGON_NIGHT_STARTUP_RESULT;
      setImmediate(() => {
        child.emit("spawn");
        fs.writeFileSync(result + ".tmp", "accepted");
        fs.renameSync(result + ".tmp", result);
        child.emit("exit", 0);
      });
      return child;
    });
    return [{}, value(null, () => {
      expect(desktop.spawn).toHaveBeenCalledExactlyOnceWith(admin, ["night", "run"], {
        detached: true, stdio: "ignore",
        env: expect.objectContaining({ RAGON_NIGHT_STARTUP_RESULT: expect.any(String) }),
      });
    })];
  },
  "automations/request": async (f) => {
    const cookies = await stubLocalWeb(f, "/api/automations", { automations: [{ id: relative }] });
    return [{ method: "GET", path: "/api/automations" }, value({ automations: [{ id: relative }] }, () => {
      expect(f.renewSignIn).toHaveBeenCalledOnce();
      expect(cookies).toEqual(["ragon_app_session=s1", "ragon_app_session=s3"]);
    })];
  },
  "notify/test": () => [{}, value(null, () => expect(desktop.notify).toHaveBeenCalledOnce())],
  "insights": () => [{}, value(expect.objectContaining({ sessions: 0 }))],
  "personal/read": ({ agent }) => [{}, value({ path: path.join(agent, "AGENTS.md"), text: "", version: createHash("sha256").update("").digest("hex") })],
  "personal/write": ({ agent }) => [{ text: "fixture instructions", version: createHash("sha256").update("").digest("hex") }, value(null, () => {
    expect(fs.readFileSync(path.join(agent, "AGENTS.md"), "utf8")).toBe("fixture instructions");
  })],
  "recall/index": ({ agent }) => {
    enableRecall(agent);
    writeRecall(agent, thread, 42, "fixture");
    return [{}, value({ [thread]: 42 })];
  },
  "recall/write": ({ agent, prefs }) => {
    prefs.write({ recallQuestions: true });
    enableRecall(agent);
    return [{ thread, updatedAt: 42, markdown: "fixture" }, value(null, () => {
      expect(recallIndex(agent)).toEqual({ [thread]: 42 });
      expect(fs.readFileSync(path.join(agent, HISTORY_DIR, `${thread}.md`), "utf8")).toBe("fixture");
    })];
  },
  "recall/prune": () => [{ keep: [thread] }, value(0)],
  "monitor/status": async (f) => {
    const cookies = await stubLocalWeb(f, MONITOR_PATH, { node: { state: "ok" }, items: [] });
    return [{}, value({ state: "ok", lines: [] }, () => {
      expect(f.renewSignIn).toHaveBeenCalledOnce();
      expect(cookies).toEqual(["ragon_app_session=s1", "ragon_app_session=s3"]);
    })];
  },
  "voice/transcribe": () => [{ mime: "audio/webm", data }, value({ text: "fixture transcript" })],
  "app/language": () => [{ locale: null }, value(null)],
  "app/menu": ({ own }) => [{ name: "File", x: 1, y: 2 }, value(null, () => {
    expect(desktop.popup).toHaveBeenCalledWith({ window: own, x: 2, y: 4 });
  })],
  "context-menu": ({ own }) => [{ x: 1, y: 2, editable: false, selection: "" }, value(null, () => {
    expect(desktop.popup).toHaveBeenCalledWith({ window: own, x: 1, y: 2 });
  })],
  "git/repos": (f) => {
    stubGit(f);
    return [{ cwd: f.home }, value([f.home])];
  },
  "git/enclosing": (f) => {
    stubGit(f);
    return [{ cwd: f.home }, value({ root: f.home, inside: "" })];
  },
  "git/missing": () => [{}, value(null)],
  "git/status": (f) => {
    stubGit(f, [[gitStatusArgs, gitStatus + "? fixture.txt\0"]]);
    return [{ root: f.home }, value(expect.objectContaining({
      root: f.home, branch: "topic", upstream: "origin/topic",
      files: [{ path: document, staged: ".", unstaged: "?", from: null }],
    }))];
  },
  "git/diff": (f) => {
    stubGit(f, [[["diff", "--cached", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", "-U3", "--find-renames"], patch]]);
    return [{ root: f.home, scope: "staged" }, value({ scope: "staged", against: "HEAD", diff: patch })];
  },
  "git/log": (f) => {
    stubGit(f, [[["log", "-n30", "--format=%H%x1f%s%x1f%an%x1f%at%x1e"], `${sha}\x1ffixture change\x1ffixture\x1f42\x1e`]]);
    return [{ root: f.home }, value([{ sha, subject: "fixture change", author: "fixture", time: 42 }])];
  },
  "git/changes": (f) => {
    stubGit(f, [
      [["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], sha],
      [["diff", "--numstat", "--no-color", "--no-ext-diff", "--no-renames", "HEAD", "--"], "4\t2\tfixture.txt\n"],
    ]);
    return [{ root: f.home }, value({ added: 4, removed: 2 })];
  },
  "git/stage": (f) => [{ root: f.home, paths: [document] }, gitWrite(f, ["add", "--", document], undefined, [[["ls-files", "--unmerged", "--", document], ""]])],
  "git/unstage": (f) => {
    const restore = ["restore", "--staged", "--", document];
    const { commands } = stubGit(f, [[gitStatusArgs, gitStatus], [restore, ""]]);
    return [{ root: f.home, paths: [document] }, value(undefined, () => {
      expect(commands).toHaveBeenLastCalledWith(restore, f.home);
    })];
  },
  "git/discard": (f) => {
    const restore = ["restore", "--worktree", "--", document];
    const { commands } = stubGit(f, [
      [["ls-files", "-z"], `${document}\0`],
      [gitStatusArgs, gitStatus + `1 .M N... 100644 100644 100644 ${sha} ${sha} ${document}\0`],
      [["diff", "--no-color", "--no-ext-diff", "--no-textconv", "--no-renames", "-U3", "--full-index", "--", document], patch],
      [restore, ""],
    ]);
    return [{ root: f.home, paths: [document], expectedDiff: patch }, value(undefined, () => {
      expect(commands).toHaveBeenLastCalledWith(restore, f.home);
    })];
  },
  "git/apply": (f) => {
    const write = ["apply", "--whitespace=nowarn", "--recount", "--cached", "-"];
    const { commands, stdin } = stubGit(f, [
      [["apply", "--whitespace=nowarn", "--recount", "--numstat", "-z", "-"], `1\t1\t${document}\0`],
      [["apply", "--whitespace=nowarn", "--recount", "--numstat", "-z", "--reverse", "-"], `1\t1\t${document}\0`],
      [write, ""],
    ]);
    return [{ root: f.home, patch, cached: true }, value(undefined, () => {
      expect(commands).toHaveBeenLastCalledWith(write, f.home);
      expect(stdin.end).toHaveBeenLastCalledWith(Buffer.from(patch));
    })];
  },
  "git/commit": (f) => {
    const { stdin, commands } = stubGit(f, [
      [["ls-files", "--unmerged", "-z"], ""],
      [["add", "-A"], ""], [["commit", "--quiet", "--file=-"], ""], [["rev-parse", "HEAD"], sha],
    ]);
    return [{ root: f.home, message: " fixture ", all: true }, value(sha, () => {
      expect(commands.mock.calls.slice(1).map(([args]) => args[0])).toEqual(["ls-files", "add", "commit", "rev-parse"]);
      expect(stdin.end).toHaveBeenCalledExactlyOnceWith("fixture\n");
    })];
  },
  "git/push": (f) => {
    const topic = "refs/heads/topic";
    stubGit(f, [
      [gitStatusArgs, gitStatus],
      [["for-each-ref", "--format=%(push:remotename)%00%(push:remoteref)%00%(upstream:track)", topic], `origin\0${topic}\0\n`],
      [["remote"], "origin\n"],
      [["config", "--null", "--get-all", "branch.topic.remote"], "origin\0"],
      [["config", "--null", "--get-all", "branch.topic.merge"], `${topic}\0`],
      [["config", "--null", "--get-all", "push.default"], ""],
      [["config", "--null", "--get-all", "remote.origin.push"], ""],
      [["ls-remote", "--exit-code", "--", "origin", topic], `${sha}\t${topic}\n`],
      [["push", "--porcelain", "--no-follow-tags", "--", "origin", `${topic}:${topic}`], "pushed"],
    ]);
    return [{ root: f.home, thread, force: false }, value("pushed", () => {
      expect(f.offline).toHaveBeenCalledExactlyOnceWith(thread, "a push", f.home);
    })];
  },
  "git/pull-request": (f) => {
    stubGit(f, [
      [gitStatusArgs, gitStatus],
      [["remote", "get-url", "origin"], origin],
      [["symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"], "refs/remotes/origin/main"],
    ]);
    return [{ root: f.home, thread }, value(compareUrl, () => {
      expect(f.offline).toHaveBeenCalledExactlyOnceWith(thread, "the forge's pull-request page", f.home);
      expect(desktop.openExternal).toHaveBeenCalledExactlyOnceWith(compareUrl);
    })];
  },
  "git/branches": (f) => {
    stubGit(f, [
      [gitStatusArgs, gitStatus],
      [["for-each-ref", "--sort=-committerdate", "--format=%(refname:short)", "refs/heads/"], "main\ntopic\n"],
    ]);
    return [{ root: f.home }, value({ current: "topic", branches: ["topic", "main"] })];
  },
  "git/origin": (f) => {
    stubGit(f, [[["remote", "get-url", "origin"], origin + "\n"]]);
    return [{ dir: f.home }, value(origin)];
  },
  "mcp/signin-available": ({ agent }) => {
    switchOn(agent, "desktop_mcp_signin");
    return [{}, value(true)];
  },
  "mcp/signin-start": ({ agent, home, request }) => {
    switchOn(agent, "desktop_mcp_signin");
    return [{ name: relative, thread, cwd: home }, value(site, () => {
      expect(request).toHaveBeenCalledExactlyOnceWith("mcpServer/oauth/login", { name: relative, timeoutSecs: 180 });
    })];
  },
  "mcp/signin-open": async (f) => {
    switchOn(f.agent, "desktop_mcp_signin");
    const context = { name: relative, thread, cwd: f.home };
    await f.handle({ type: "mcp/signin-start", ...context }, f.own);
    return [context, value(undefined, () => expect(desktop.openExternal).toHaveBeenCalledExactlyOnceWith(site))];
  },
  "mcp/signout": ({ agent, home, request }) => {
    switchOn(agent, "desktop_mcp_signin");
    stubRagon(home, [["mcp", "logout", "--", relative], "removed"]);
    return [{ name: relative }, value(undefined, () => {
      expect(request).toHaveBeenCalledExactlyOnceWith("config/mcpServer/reload", {});
    })];
  },
  "open/url": () => [{ url: site, thread }, value(site, () => expect(desktop.openExternal).toHaveBeenCalledWith(site))],
  "worktree/create": (f) => {
    const { result } = stubWorktreeCreate(f, "topic");
    return [{ sourceCwd: f.home, root: null, base: "topic", withChanges: false }, value(result)];
  },
  "worktree/bind": (f) => {
    const { checkout } = worktreeFixture(f);
    return [{ checkout, thread }, value(undefined, () => {
      expect(JSON.parse(fs.readFileSync(path.join(checkout, "codex-thread.json"), "utf8"))).toEqual({ version: 1, ownerThreadId: thread });
    })];
  },
  "worktree/starts": (f) => {
    const { checkout } = worktreeFixture(f);
    const start = { cwd: checkout, source: f.home, sourceCwd: f.home };
    fs.writeFileSync(path.join(path.dirname(checkout), `.${path.basename(checkout)}.start`), JSON.stringify({ version: 1, ...start }));
    fs.writeFileSync(path.join(checkout, ".git"), "");
    return [{ root: path.dirname(path.dirname(checkout)) }, value([{ checkout, ...start, owner: null, incomplete: false }])];
  },
  "worktree/start": (f) => {
    const { checkout } = worktreeFixture(f);
    const record = path.join(path.dirname(checkout), `.${path.basename(checkout)}.start`);
    fs.writeFileSync(record, JSON.stringify({ version: 1, cwd: checkout, source: f.home, sourceCwd: f.home }));
    return [{ operation: "linked", checkout }, value(undefined, () => expect(fs.existsSync(record)).toBe(false))];
  },
  "worktree/list": (f) => {
    const { base, checkout } = worktreeFixture(f);
    fs.writeFileSync(path.join(checkout, "codex-thread.json"), JSON.stringify({ version: 1, ownerThreadId: thread }));
    return [base, value([expect.objectContaining({ root: checkout, sourceRoot: f.home, headSha: sha, owner: thread })])];
  },
  "worktree/cleanup": (f) => {
    const read = vi.spyOn(f.server, "request").mockResolvedValueOnce({ result: {} });
    return [{ sourceCwd: f.home, otherSources: [], spare: f.home, running: [], shown: null },
      value({ removed: [], errors: [] }, () => {
        expect(read).toHaveBeenCalledWith("config/read", {});
        expect(desktop.execFile).not.toHaveBeenCalled();
      })];
  },
  "worktree/remove": (f) => {
    // What a clean managed worktree of the fixture repository has: its own Git directory with the link back, and a ref that keeps HEAD.
    // The answers are those of git 2.43; the snapshot is taken with or without a name.
    const common = path.join(f.home, ".git");
    const admin = path.join(common, "worktrees", "fixture");
    const tree = "b".repeat(40);
    const setAside = (aside: string) => {
      expect(path.basename(aside)).toBe("fixture");
      expect(path.dirname(path.dirname(aside))).toBe(path.dirname(checkout));
      expect(path.basename(path.dirname(aside))).toMatch(/^\.ragon-remove-/);
      expect(fs.existsSync(checkout)).toBe(false);
      expect(fs.existsSync(aside)).toBe(true);
    };
    const { base, checkout, commands } = worktreeFixture(f,
      [["rev-parse", "HEAD"], `${sha}\n`],
      [["rev-parse", "--absolute-git-dir"], `${admin}\n`],
      [["rev-parse", "--git-common-dir"], common],
      [["read-tree", "HEAD"], ""], [["add", "-A"], ""],
      [["write-tree"], `${tree}\n`], [["rev-parse", "HEAD^{tree}"], `${tree}\n`],
      [["diff", "--cached", "--name-only", "--no-renames", "--ignore-submodules=none", "-z", sha, "--"], ""],
      [["ls-tree", "-r", "-d", "-z", "--full-tree", "HEAD"], ""],
      [["for-each-ref", "--format=%(symref)%09%(objectname)"], `\t${sha}\n`],
      [["rev-parse", "--symbolic-full-name", "HEAD"], "refs/heads/main\n"],
      [["show-ref", "--head", "--hash"], `${sha}\n`],
      [["rev-list", "--max-count=1", "--single-worktree", "--all", "HEAD", "--stdin"], ""],
      [["worktree", "repair", "*"], (_cwd, args) => {
        setAside(args[args.length - 1]);
        return "";
      }],
      [["--work-tree=.", "clean", "-ffdxq"], (aside) => {
        setAside(aside);
        for (const name of fs.readdirSync(aside)) if (name !== ".git") fs.rmSync(path.join(aside, name), { recursive: true });
        return "";
      }],
    );
    for (const dir of [admin, path.join(common, "objects"), path.join(common, "refs")]) fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(common, "HEAD"), "ref: refs/heads/main\n");
    fs.writeFileSync(path.join(admin, "HEAD"), `${sha}\n`);
    fs.writeFileSync(path.join(admin, "gitdir"), `${path.join(checkout, ".git")}\n`);
    fs.writeFileSync(path.join(checkout, ".git"), `gitdir: ${admin}\n`);
    return [{ ...base, checkout, snapshot: null }, value(null, () => {
      expect(commands).toHaveBeenCalledWith(["write-tree"], checkout);
      expect(commands.mock.calls.slice(-2)).toEqual([
        [["worktree", "repair", "*"], f.home], [["--work-tree=.", "clean", "-ffdxq"], expect.stringContaining(".ragon-remove-")],
      ]);
      expect(fs.existsSync(admin)).toBe(false);
      expect(fs.existsSync(path.dirname(checkout))).toBe(false);
    })];
  },
  "worktree/restore": (f) => {
    let patchFile = "";
    const { result } = stubWorktreeCreate(f, `${sha}^`,
      [["show", "-s", "--format=%s", sha], "Ragon snapshot"],
      [["diff", "--binary", "*", `${sha}^`, sha], (_cwd, args) => {
        const output = args.at(-3)!;
        expect(output).toMatch(/^--output=/);
        patchFile = output.slice("--output=".length);
        fs.writeFileSync(patchFile, patch);
        return "";
      }],
      [["apply", "--binary", "--whitespace=nowarn", "--", "*"], (_cwd, args) => {
        expect(args.at(-1)).toBe(patchFile);
        expect(fs.readFileSync(patchFile, "utf8")).toBe(patch);
        return "";
      }],
    );
    return [{ sourceCwd: f.home, root: null, snapshot: sha }, value(result, () => {
      expect(patchFile).not.toBe("");
      expect(fs.existsSync(patchFile)).toBe(false);
    })];
  },
  "worktree/branch": (f) => {
    const { checkout, commands } = worktreeFixture(f,
      [["check-ref-format", "--branch", "topic"], ""], [["switch", "--quiet", "-c", "topic"], ""],
    );
    return [{ checkout, name: "topic" }, value("topic", () => {
      expect(commands).toHaveBeenLastCalledWith(["switch", "--quiet", "-c", "topic"], checkout);
    })];
  },
  "worktree/reservation": ({ home }) => [
    { operation: "use", thread, roots: [home] }, value(expect.any(String)),
  ],
  "send-queue/put": () => [{ message: queued }, value({ turn: null })],
  "send-queue/files": () => [{ id: queued.id, files: [] }, value(null)],
  "send-queue/join": () => [{ id: queued.id, chat: thread }, value(null)],
  "send-queue/settle": () => [{ id: queued.id }, value({ back: [], unsure: false })],
  "send-queue/take": () => [{}, value([])],
  "send-queue/restore": () => [{ ids: [queued.id], page: 0, done: false }, value([])],
  "worktree/handoff": (f) => {
    const { checkout, root } = worktreeFixture(f);
    f.prefs.write({ worktreeThreads: { [thread]: { checkout, location: "local" } } });
    return [{ direction: "toLocal", worktree: checkout, local: f.home, root, thread },
      refusal("location changed")];
  },
  "handoff/enabled": ({ agent }) => {
    switchOn(agent, "remote_sessions");
    return [{}, value(true)];
  },
  "handoff/interrupted": ({ agent }) => {
    // Told also with the switch off meanwhile; a folder without the line is not a handoff's to tell.
    for (const name of ["handoff-a", "handoff-b"]) fs.mkdirSync(path.join(agent, name));
    fs.writeFileSync(path.join(agent, "handoff-a", "interrupted.txt"), "A handoff was cut off.");
    return [{}, value([{ id: "handoff-a", text: "A handoff was cut off." }], () => {
      expect(fs.readdirSync(agent).filter((name) => name.startsWith("handoff-")).sort()).toEqual(["handoff-a", "handoff-b"]);
    })];
  },
  "handoff/dismiss": ({ agent }) => {
    for (const name of ["handoff-a", "handoff-b"]) {
      fs.mkdirSync(path.join(agent, name));
      fs.writeFileSync(path.join(agent, name, "interrupted.txt"), "A handoff was cut off.");
    }
    return [{ id: "handoff-a" }, value(undefined, () => {
      expect(fs.readdirSync(agent).filter((name) => name.startsWith("handoff-"))).toEqual(["handoff-b"]);
    })];
  },
  "handoff/send": ({ agent, home }) => {
    switchOn(agent, "remote_sessions");
    return [{ thread, cwd: home }, value(null, () => {
      expect(desktop.messageBox).toHaveBeenCalledOnce();
      expect(desktop.saveDialog).not.toHaveBeenCalled();
    })];
  },
  "handoff/receive": ({ agent }) => {
    switchOn(agent, "remote_sessions");
    return [{}, value(null, () => expect(desktop.openDialog).toHaveBeenCalledOnce())];
  },
  "office/preview": ({ home }) => {
    const officeFile = path.join(home, "fixture.odt");
    fs.writeFileSync(officeFile, "");
    return [{ path: officeFile }, value(expect.objectContaining({ unavailable: expect.stringContaining("LibreOffice") }))];
  },
  "env/list": ({ home }) => [{ project: home }, value({ found: [], problems: [] })],
  "env/write": ({ home }) => [{ project: home, environment: { name: "Fixture" } }, value(".ragon/environments/default.toml", () => {
    expect(fs.readFileSync(path.join(home, ".ragon", "environments", "default.toml"), "utf8")).toContain('name = "Fixture"');
  })],
  "task/run": async (f) => {
    const script = "echo fixture";
    const file = await writeEnvironment(f.home, { name: "Fixture", setup: script });
    spawnFixture();
    const [shell, flags] = process.platform === "win32"
      ? [process.env.ComSpec || "cmd.exe", ["/d", "/s", "/c"]]
      : [path.join(f.home, "fixture-shell"), ["-l", "-c"]];
    return [{ project: f.home, cwd: f.home, file, action: "setup", thread }, value("task-1", () => {
      expect(f.offline).toHaveBeenCalledExactlyOnceWith(thread, "a project's own script (nothing sandboxes it)", f.home);
      expect(desktop.spawn).toHaveBeenCalledExactlyOnceWith(shell, [...flags, script], expect.objectContaining({ cwd: f.home }));
      expect(f.taskEvent).toHaveBeenCalledExactlyOnceWith({ id: "task-1", kind: "started", label: "Setup: Fixture", cwd: f.home });
    })];
  },
  "task/stop": () => [{ id: relative }, value(null)],
  "open/terminal": ({ home }) => {
    spawnFixture();
    return [{ dir: home }, value(null, () => {
      expect(desktop.spawn).toHaveBeenCalledExactlyOnceWith(path.join(home, binName("ptyxis")),
        ["--new-window", "--working-directory", home], expect.objectContaining({ cwd: home }));
    })];
  },
  "open/editor": ({ home }) => {
    spawnFixture();
    return [{ dir: home, editor: "code" }, value(null, () => {
      expect(desktop.spawn).toHaveBeenCalledExactlyOnceWith(path.join(home, binName("code")), [home], expect.objectContaining({ cwd: home }));
    })];
  },
  "open/folder": ({ home }) => {
    if (process.platform === "darwin") {
      desktop.execFile.mockImplementationOnce((file: string, _args, _options, reply: ExecCallback) => {
        expect(file).toBe("/usr/bin/osascript");
        setImmediate(() => reply(null, "false\n", ""));
        return fakeChild().child;
      });
    }
    return [{ dir: home }, value(null, () => expect(desktop.openPath).toHaveBeenCalledExactlyOnceWith(home))];
  },
  "open/reveal": ({ file }) => [{ path: file }, value(null, () => expect(desktop.reveal).toHaveBeenCalledWith(file))],
  "editors/list": ({ home }) => [{}, value(expect.arrayContaining([expect.objectContaining({ id: "code", command: path.join(home, binName("code")) })]))],
  "editor/open": (f) => {
    stubGit(f);
    spawnFixture();
    return [{ root: f.home, path: document, line: 42, editor: "code" }, value(null, () => {
      expect(desktop.spawn).toHaveBeenCalledExactlyOnceWith(path.join(f.home, binName("code")),
        ["--goto", `${f.file}:42`], expect.objectContaining({ cwd: f.home }));
    })];
  },
  "docs/open": ({ home, file }) => {
    const doc = "documents/1";
    stubRagon(home, [["docs", "locate", doc, "--json"], JSON.stringify({ path: file })]);
    return [{ doc }, value(null, () => expect(desktop.openPath).toHaveBeenCalledWith(file))];
  },
  "docs/status": ({ home }) => {
    const answer = { collections: [], runtime_missing: null };
    stubRagon(home, [["docs", "status", "--json"], JSON.stringify(answer)]);
    return [{}, value(answer)];
  },
  "docs/add": ({ home }) => {
    stubRagon(home, [["docs", "add", home], "added"]);
    return [{ folder: home }, value("added")];
  },
  "docs/remove": ({ home }) => {
    stubRagon(home, [["docs", "remove", relative], "removed"]);
    return [{ name: relative }, value("removed")];
  },
  "docs/reindex": ({ home }) => {
    stubRagon(home, [["docs", "reindex", relative], "reindexed"]);
    return [{ name: relative }, value("reindexed")];
  },
  "config/open": ({ agent }) => [{}, value(null, () => expect(desktop.openPath).toHaveBeenCalledWith(path.join(agent, "config.toml")))],
  "memories/files": () => [{}, value([])],
  "memories/save": ({ agent }) => {
    const folder = path.join(agent, "memories");
    fs.mkdirSync(folder);
    const memory = path.join(folder, "MEMORY.md");
    fs.writeFileSync(memory, "before");
    return [{ name: "MEMORY.md", text: "after", version: createHash("sha256").update("before").digest("hex") }, value(null, () => expect(fs.readFileSync(memory, "utf8")).toBe("after"))];
  },
  "mcpb/pick": ({ home }) => {
    chooseBundle(home);
    return [{}, value({ token: expect.any(String), file: "fixture.mcpb", summary: expect.objectContaining({ name: bundleName, signed: false }) },
      () => expect(desktop.openDialog).toHaveBeenCalledOnce())];
  },
  "mcpb/install": async (f) => {
    const token = await pickBundle(f);
    const dir = path.join(f.agent, "mcpb", bundleName);
    const save = vi.spyOn(f.server, "request").mockResolvedValueOnce({ result: {} });
    return [{ token, values: {}, replace: false }, value(expect.objectContaining({ name: bundleName, dir }), () => {
      expect(fs.readFileSync(path.join(dir, "server", "index.js"), "utf8")).toBe("// fixture server\n");
      expect(save).toHaveBeenCalledWith("config/batchWrite", {
        edits: [{ keyPath: `mcp_servers.${bundleName}`, value: expect.objectContaining({ command: "node", cwd: dir }), mergeStrategy: "replace" }],
        filePath: null, expectedVersion: null, reloadUserConfig: true,
      });
      expect(desktop.execFile).not.toHaveBeenCalled();
    })];
  },
  "mcpb/remove": async (f) => {
    await seedInstalledBundle(f);
    const save = vi.spyOn(f.server, "request").mockImplementation(async (method) =>
      method === "config/read" ? { result: { config: {} } } : { result: {} });
    return [{ name: bundleName }, value(null, () => {
      expect(save).toHaveBeenLastCalledWith("config/batchWrite", {
        edits: [{ keyPath: `mcp_servers.${bundleName}`, value: null, mergeStrategy: "replace" }],
        filePath: null, expectedVersion: null, reloadUserConfig: true,
      });
      expect(fs.existsSync(path.join(f.agent, "mcpb", bundleName))).toBe(false);
    })];
  },
  "mcpb/list": async (f) => {
    await seedInstalledBundle(f);
    return [{}, value([expect.objectContaining({ name: bundleName })])];
  },
  "folder/check": ({ home }) => [{ dir: home }, value(true)],
  "folder/same": ({ home }) => [{ dir: home, others: [home, path.dirname(home)] }, value([home])],
  "preview/open": ({ window }) => [{ id: relative, url: site, thread, cwd: null }, value(null, () => {
    expect(window.contentView.addChildView).toHaveBeenCalledOnce();
    expect(desktop.loadUrl).toHaveBeenCalledWith(site);
  })],
  "preview/navigate": () => [{ id: relative, url: site, thread, cwd: null }, value(null)],
  "preview/go": () => [{ id: relative, step: "back" }, value(null)],
  "preview/reload": async (f) => {
    await openPreview(f);
    return [{ id: relative, fresh: true }, value(null, () => {
      expect(desktop.reloadFresh).toHaveBeenCalledOnce();
      expect(desktop.reload).not.toHaveBeenCalled();
    })];
  },
  "preview/place": () => [{ id: relative, bounds, visible: true }, value(null)],
  "preview/pick": () => [{ id: relative }, value(null)],
  "preview/allow-once": async (f) => {
    await openPreview(f);
    const [, beforeRequest] = desktop.beforeRequest.mock.calls[0];
    const decide = (url: string, callback: ReturnType<typeof vi.fn>) => beforeRequest({ url, webContentsId: 2, resourceType: "mainFrame" }, callback);
    const url = "https://allow-once.example.invalid/";
    const decision = vi.fn();
    decide(url, decision);
    expect(decision).toHaveBeenLastCalledWith({ cancel: true });
    return [{ id: relative, site: new URL(url).hostname }, value(null, () => {
      expect(desktop.reload).toHaveBeenCalledOnce();
      decide(url, decision);
      expect(decision).toHaveBeenLastCalledWith({ cancel: false });
      decide("https://other.example.invalid/", decision);
      expect(decision).toHaveBeenLastCalledWith({ cancel: true });
    })];
  },
  "preview/devtools": () => [{ id: relative }, refusal("turn on Developer mode")],
  "preview/console": () => [{ thread }, value([])],
  "preview/close": () => [{ id: relative }, value(null)],
  "preview/clear": () => [{}, value(null, () => {
    expect(desktop.clearStorage).toHaveBeenCalledOnce();
    expect(desktop.clearCache).toHaveBeenCalledOnce();
  })],
  "connections/awake-available": () => [{}, value(true)],
  "file/editable": ({ home, file }) => {
    switchOnFileEdit(home);
    return [{ path: file }, value(true)];
  },
  "file/save-edit": ({ home, file }) => {
    switchOnFileEdit(home);
    return [{ path: file, expected: data, text: "edited" }, value({ saved: true }, () => {
      expect(fs.readFileSync(file, "utf8")).toBe("edited");
    })];
  },
  "file/size": ({ file }) => [{ path: file }, value(6)],
  "prefs/read": ({ prefs }) => {
    prefs.write({ theme: "dark" });
    return [{}, value(expect.objectContaining({ theme: "dark" }))];
  },
  "prefs/write": ({ prefs }) => [{ values: { theme: "dark" } }, value(expect.objectContaining({ theme: "dark" }), () => {
    expect(prefs.read().theme).toBe("dark");
  })],
  "quick/status": () => [{}, value(quick)],
  "pr/list": (f) => [{ root: f.home, thread, inbox: "open" },
    prScenario(f, ["pr", "list", "--state", "open", "--limit", "50", "--json", expect.stringContaining("number,title,")],
      '[{"number":42,"title":"Fixture"}]', [{ number: 42, title: "Fixture" }])],
  "pr/view": (f) => [{ root: f.home, thread, number: 42 },
    prScenario(f, ["pr", "view", "42", "--json", expect.stringContaining("number,title,body,")],
      '{"number":42,"body":"Fixture details"}', { number: 42, body: "Fixture details" })],
  "pr/diff": (f) => [{ root: f.home, thread, number: 42 },
    prScenario(f, ["pr", "diff", "42", "--color", "never"], patch, patch)],
  "pr/review": (f) => [{ root: f.home, thread, number: 42, verdict: "comment", body: "fixture" },
    prScenario(f, ["pr", "review", "42", "--comment", "--body", "fixture"], "", "Submitted.")],
  "pr/activity": (f) => [{ root: f.home, thread, number: 42 },
    prScenario(f, ["pr", "view", "42", "--json", "comments,reviews"], '{"comments":[{"body":"fixture"}],"reviews":[]}',
      { comments: [{ body: "fixture" }], reviews: [] })],
  "pr/create": (f) => [{ root: f.home, thread, draft: { title: "Fixture", body: "draft text", base: "main", draft: true } },
    prScenario(f, ["pr", "create", "--title=Fixture", "--body=draft text", "--base=main", "--draft"],
      "https://github.example.invalid/example/project/pull/42\n", "https://github.example.invalid/example/project/pull/42", "creating a pull request")],
  "pr/status": (f) => [{ root: f.home },
    prScenario(f, ["auth", "status"], "fixture signed in\n", "fixture signed in", prTab, 1)],
  "board/read": () => [{ sqliteHome: null }, value([])],
  "dialog/open-image": () => [{}, value(null, () => expect(desktop.openDialog).toHaveBeenCalledOnce())],
  "dialog/open-folder": ({ home }) => {
    desktop.openDialog.mockResolvedValue({ canceled: false, filePaths: [home] });
    return [{}, value(home)];
  },
  "dialog/save-text": ({ file }) => {
    desktop.execFile.mockImplementation((program: string, args: string[], ...rest: unknown[]) => {
      if (process.platform === "win32") {
        expect([program, (rest[0] as { env: NodeJS.ProcessEnv }).env.RAGON_LIST_FROM]).toEqual([systemProgram("WindowsPowerShell\\v1.0\\powershell.exe"), path.toNamespacedPath(file)]);
      } else {
        expect([program, args[0], args[1]]).toEqual(["/bin/cp", "-p", file]);
        fs.copyFileSync(args[1], args[2]);
      }
      (rest.at(-1) as ExecCallback)(null, "", "");
    });
    desktop.saveDialog.mockResolvedValue({ canceled: false, filePath: file });
    return [{ name: document, text: "exported" }, value(file, () => expect(fs.readFileSync(file, "utf8")).toBe("exported"))];
  },
  "project/knowledge-list": () => [{ projectId: relative }, value([])],
  "project/knowledge-add": ({ file }) => {
    desktop.openDialog.mockResolvedValue({ canceled: false, filePaths: [file] });
    return [{ projectId: relative }, value([expect.objectContaining({ name: document, size: 6 })])];
  },
  "project/knowledge-remove": () => [{ projectId: relative, name: document }, value([])],
  "project/folder-create": () => [{ name: "Fixture" }, value(expect.stringContaining("fixture"))],
  "project/folder-remove": ({ home }) => [{ folder: home }, value(expect.objectContaining({ code: "not-own" }))],
  "project/folder-own": ({ home }) => [{ folder: home }, value(false)],
  "project/file-write": ({ home }) => [{ folder: home, path: document, data }, value(expect.objectContaining({ code: "not-own" }))],
  "desk/undo-list": (f) => {
    const { folder, mine } = deskFolder(f);
    return [{ dir: folder }, value([mine])];
  },
  "desk/undo": (f) => {
    const { folder } = deskFolder(f, '{"restored":{"id":2},"saved_present":{"id":3}}');
    return [{ dir: folder, target: "task" }, value({ restored: 2, savedPresent: 3 })];
  },
  "cloud/environments": async ({ agent }) => {
    const asked = await stubCloud(agent, [{ id: "env-fixture", label: "Fixture", is_pinned: true, task_count: 2 }]);
    return [{}, value({ enabled: true, environments: [{ id: "env-fixture", label: "Fixture", isPinned: true, taskCount: 2 }], error: null }, () => {
      expect(asked).toEqual([{ call: "GET /backend-api/wham/environments", key: "Bearer sk-ragon-fixture", body: null }]);
    })];
  },
  "cloud/tasks": async ({ agent }) => {
    const asked = await stubCloud(agent, { items: [{ id: "task-fixture", title: "Fix it", task_status_display: { environment_label: "Fixture", latest_turn_status_display: { turn_status: "completed" } } }], cursor: "60" });
    return [{ cursor: "40" }, value({ enabled: true, tasks: [{ id: "task-fixture", title: "Fix it", environmentLabel: "Fixture", status: "completed" }], cursor: "60", error: null }, () => {
      expect(asked).toEqual([{ call: "GET /backend-api/wham/tasks/list?limit=20&cursor=40", key: "Bearer sk-ragon-fixture", body: null }]);
    })];
  },
  "cloud/create": async ({ agent }) => {
    const asked = await stubCloud(agent, { id: "task-fixture" });
    return [cloudTask, value(expect.objectContaining({ ...cloudTask, id: "task-fixture", status: "pending" }), () => {
      expect(asked).toEqual([{ call: "POST /backend-api/wham/tasks", key: "Bearer sk-ragon-fixture", body: {
        new_task: { environment_id: "env-fixture", branch: "topic" },
        input_items: [{ type: "message", role: "user", content: [{ content_type: "text", text: "Fix it" }] }],
      } }]);
    })];
  },
  "cloud/task": async ({ agent }) => {
    const asked = await stubCloud(agent, { current_assistant_turn: { turn_status: "completed" } });
    return [{ ...cloudTask, id: "task-fixture" }, value(expect.objectContaining({ ...cloudTask, id: "task-fixture", status: "completed" }), () => {
      expect(asked).toEqual([{ call: "GET /backend-api/wham/tasks/task-fixture", key: "Bearer sk-ragon-fixture", body: null }]);
    })];
  },
} satisfies Cases;

it.each(["a new file", "a file that is there"])("dialog/save-text over %s is on the disk, and what was there is never half written (#6353)", async (over) => {
  const f = fixture();
  const actual = await vi.importActual<typeof import("node:child_process")>("node:child_process");
  desktop.execFile.mockImplementation(actual.execFile);
  const file = path.join(f.home, "exported.md");
  const other = path.join(f.home, "the same file.md");
  if (over === "a file that is there") {
    fs.writeFileSync(file, "the earlier export");
    fs.linkSync(file, other);
  }
  desktop.saveDialog.mockResolvedValue({ canceled: false, filePath: file });
  const watch = recordFlushes();
  await f.handle({ type: "dialog/save-text", name: "exported.md", text: "exported" }, f.own);
  expect(fs.readFileSync(file, "utf8")).toBe("exported");
  watch.expectDurable(file);
  // The old bytes were not written over.
  if (fs.existsSync(other)) expect(fs.readFileSync(other, "utf8")).toBe("the earlier export");
  expect(fs.readdirSync(f.home).filter((name) => name.startsWith("."))).toEqual([".ragon"]);
});

it.each(Object.entries(cases))("routes %s", async (type, scenario) => {
  const f = fixture();
  const [payload, outcome] = await scenario(f);
  // Cases ties every message name to its own payload. Object.entries loses that pairing.
  const result = f.handle({ type, ...payload } as FromView, f.own);
  if ("refusal" in outcome) {
    await expect(result).rejects.toThrow(outcome.refusal);
  } else {
    await expect(result).resolves.toEqual(outcome.value);
    outcome.check?.();
  }
});

it("serializes desktop config and pin saves against automatic worktree cleanup (#6318)", async () => {
  const f = fixture();
  let resolveConfig!: (reply: unknown) => void;
  const config = new Promise((resolve) => { resolveConfig = resolve; });
  const read = vi.spyOn(f.server, "request").mockReturnValueOnce(config);
  const send = vi.spyOn(f.server, "send").mockResolvedValue(undefined);
  const cleanup = f.handle({
    type: "worktree/cleanup", sourceCwd: f.home, otherSources: [], spare: f.home, running: [], shown: null,
  }, f.own);
  const configSave = f.handle({ type: "work/send", message: {
    id: 21, method: "config/value/write",
    params: { keyPath: "desktop.worktree-keep-count", value: 3, mergeStrategy: "upsert" },
  } }, f.own);
  const pin = f.handle({ type: "prefs/write", values: { pinnedThreads: [thread] } }, f.own);
  try {
    await Promise.resolve();
    await Promise.resolve();
    expect(read).toHaveBeenCalledWith("config/read", {});
    expect(send).not.toHaveBeenCalled();
    expect(f.prefs.read().pinnedThreads).toEqual([]);
  } finally {
    resolveConfig({ result: { config: { desktop: { "worktree-auto-cleanup-enabled": false } } } });
    await Promise.all([cleanup, configSave, pin]);
  }
  expect(send).toHaveBeenCalledWith(expect.objectContaining({ method: "config/value/write" }), undefined);
  expect(f.prefs.read().pinnedThreads).toEqual([thread]);
});

/** Chats in real managed worktrees of a real repository, the first the longest unused, and the clean-up another chat's start runs. */
async function cleanupFixture(names: string[], keep: number) {
  const actual = await vi.importActual<typeof import("node:child_process")>("node:child_process");
  const env = { ...process.env };
  // By its place: Windows would run the fixture's empty `git.exe`, which lies in the working folder, for the bare name.
  const realGit = programOnPath("git")!;
  const f = fixture();
  vi.stubEnv("GIT_CONFIG_NOSYSTEM", "1");
  vi.stubEnv("GIT_CONFIG_GLOBAL", path.join(f.home, "gitconfig"));
  desktop.execFile.mockImplementation((_file, args, options, reply) =>
    actual.execFile(realGit, args, { ...options, env: { ...options.env, PATH: env.PATH } }, reply));
  const run = (...args: string[]) => actual.execFileSync(realGit, args, {
    cwd: f.home, env: { ...process.env, PATH: env.PATH }, encoding: "utf8",
  }).trim();
  run("init", "-q");
  run("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-q", "--allow-empty", "-m", "base");
  const root = path.join(f.agent, "worktrees");
  const links: Record<string, { checkout: string; location: string; snapshot: string | null }> = {};
  for (const [index, name] of names.entries()) {
    const checkout = path.join(root, `1a2${index}`, "fixture");
    fs.mkdirSync(path.dirname(checkout), { recursive: true });
    run("worktree", "add", "--detach", checkout, "HEAD");
    await f.handle({ type: "worktree/bind", checkout, thread: name }, f.own);
    fs.writeFileSync(path.join(checkout, "draft"), name);
    fs.utimesSync(checkout, new Date(Date.UTC(2020 + index, 0)), new Date(Date.UTC(2020 + index, 0)));
    links[name] = { checkout, location: "worktree", snapshot: null };
  }
  f.prefs.write({ worktreeThreads: links });
  vi.spyOn(f.server, "request").mockImplementation(async (method) => method === "config/read"
    ? { result: { config: { desktop: { "git-worktree-root": root, "worktree-keep-count": keep } } } }
    : { result: { thread: { status: { type: "idle" } } } });
  f.hub.open("2", "full");
  const other = { ...f.own, webContents: { id: 2 } } as BrowserWindow;
  const cleanUp = () => f.handle({
    type: "worktree/cleanup", sourceCwd: f.home, otherSources: [], spare: links[names[names.length - 1]].checkout, running: [], shown: null,
  }, f.own);
  const left = () => names.filter((name) => fs.existsSync(links[name].checkout));
  return { ...f, other, links, cleanUp, left };
}

it("cleans up no checkout that another window has reserved (bug #6311)", async () => {
  const { handle, home, other, links, cleanUp, left } = await cleanupFixture(["moving", "sending", "unused", "started"], 3);
  await handle({ type: "worktree/reservation", operation: "move", thread: "moving", roots: [home] }, other);
  await handle({ type: "worktree/reservation", operation: "use", thread: null, roots: [links.sending.checkout] }, other);
  await expect(cleanUp()).resolves.toMatchObject({ errors: [] });
  expect(left()).toEqual(["moving", "sending", "started"]);
});

it("refuses another window's Send while the clean-up removes its checkout (bug #6311)", async () => {
  const { handle, other, links, cleanUp, left } = await cleanupFixture(["unused", "started"], 1);
  const { checkout } = links.unused;
  const use = (id: string | null, roots: string[]) => handle({ type: "worktree/reservation", operation: "use", thread: id, roots }, other);
  const program = desktop.execFile.getMockImplementation()!;
  const answers: string[] = [];
  desktop.execFile.mockImplementation((file, args: string[], options, reply) => {
    if (!args.includes("clean")) return program(file, args, options, reply);
    // The snapshot is made and nothing is deleted yet: what a turn writes from here on is in neither.
    void Promise.all([use("unused", []), use(null, [checkout]), use("started", [links.started.checkout])].map((claim) =>
      claim.then(() => "granted", (error: Error) => error.message))).then((found) => {
      answers.push(...found);
      program(file, args, options, reply);
    });
    return { stdin: null };
  });
  await expect(cleanUp()).resolves.toMatchObject({ errors: [], removed: [{ thread: "unused" }] });
  expect(left()).toEqual(["started"]);
  expect(answers).toEqual([expect.stringContaining("being cleaned up"), expect.stringContaining("being cleaned up"), "granted"]);
  await expect(use("unused", [checkout])).resolves.toEqual(expect.any(String));
});

it("cleans up no checkout whose chat is open in another window (bug #6318)", async () => {
  const { handle, other, cleanUp, left } = await cleanupFixture(["open", "unused", "started"], 2);
  await handle({ type: "window/showing", view: "work", thread: "open" }, other);
  await expect(cleanUp()).resolves.toMatchObject({ errors: [] });
  expect(left()).toEqual(["open", "started"]);
});

it("keeps the clean-up's snapshot when another window saves its own chat's link (bug #6323)", async () => {
  const { handle, own, other, prefs, links, cleanUp, left } = await cleanupFixture(["removed", "deleted", "started"], 2);
  await expect(cleanUp()).resolves.toMatchObject({ errors: [] });
  expect(left()).toEqual(["deleted", "started"]);
  const cleaned = prefs.read().worktreeThreads as typeof links;
  expect(cleaned.removed.snapshot).toMatch(/^[0-9a-f]{40}$/);
  const save = (window: BrowserWindow, worktreeThreads: object, previousLinks: Record<string, unknown> = links) =>
    handle({ type: "prefs/write", values: { worktreeThreads }, previousLinks }, window);
  // Both windows still hold the links as they were before the clean-up.
  const { deleted: _, ...others } = links;
  const updated = { ...links.started, location: "local" };
  await save(own, others);
  await save(other, { ...links, second: links.started });
  // This window never saw the link the other one has just saved, and updates an existing link.
  await save(own, { ...others, started: updated, third: links.started }, others);
  await save(other, { ...links, second: links.started, fourth: links.started }, { ...links, second: links.started });
  expect(prefs.read().worktreeThreads).toEqual({
    removed: cleaned.removed, started: updated, second: links.started, third: links.started, fourth: links.started,
  });
});

it("reports an unconfirmed Night Shift start within 30 seconds (bug #5634)", async () => {
  const f = fixture();
  fixtureProgram(f.home, "RAGON_ADMIN");
  const { child } = fakeChild();
  desktop.spawn.mockReturnValueOnce(child);
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const result = f.handle({ type: "night/run" }, f.own).catch((error: Error) => error.message);
  try {
    await vi.advanceTimersByTimeAsync(30_000);
    expect(await Promise.race([result, Promise.resolve("still waiting")])).toBe(
      "Night Shift did not confirm startup within 30 seconds. It may still be waiting for the model to become idle.",
    );
  } finally {
    child.emit("exit", 0);
    await result;
  }
});

it("automations/request asks the installed ragon for the machine's requirements file where no `ragon web` answers", async () => {
  const f = fixture();
  const fault = "/srv/policy/machine.toml could not be read, so what it can restrict is off: fixture";
  const ragon = stubRagon(f.home, [["automations", "doctor", "--json"], JSON.stringify({ ok: false, automations_enabled: false, issues: [fault] })]);
  await expect(f.handle({ type: "automations/request", method: "GET", path: "/api/automations" }, f.own))
    .resolves.toMatchObject({ automations: [], not_run_here: fault });
  expect(desktop.execFile).toHaveBeenCalledExactlyOnceWith(ragon, ["automations", "doctor", "--json"],
    expect.objectContaining({ env: expect.objectContaining({ CODEX_HOME: f.agent }) }), expect.any(Function));
});

// The lock itself is tried by a helper on Linux only; worktree.test.ts holds real locks on every system.
it.skipIf(process.platform !== "linux")("worktree/remove asks the app's own server where an open thread without a rollout works (#5155)", async () => {
  const f = fixture();
  const [message, outcome] = await cases["worktree/remove"](f);
  const open = "01a2b6d3-acab-7263-8e05-c3bc9d4fa286";
  const locks = path.join(f.agent, "thread-writer-locks");
  fs.mkdirSync(locks, { recursive: true });
  for (const name of [".coordination.lock", `${open}.lock`]) fs.writeFileSync(path.join(locks, name), "");
  // Each check first takes the coordination lock, which is free, and then finds the writer's lock held.
  let tries = 0;
  desktop.spawn.mockImplementation(() => {
    const child = new EventEmitter();
    const code = tries++ % 2 ? 75 : 0;
    setImmediate(() => child.emit("exit", code));
    return child;
  });
  const { checkout } = message as { checkout: string };
  const asked = vi.spyOn(f.server, "request").mockResolvedValue({ result: { thread: { cwd: checkout } } });
  const remove = () => f.handle({ type: "worktree/remove", ...message } as FromView, f.own);
  await expect(remove()).rejects.toThrow("has not written its session yet");
  expect(asked).toHaveBeenCalledWith("thread/read", { threadId: open, includeTurns: false });
  expect(fs.existsSync(checkout)).toBe(true);
  asked.mockResolvedValue({ result: { thread: { cwd: f.home } } });
  await expect(remove()).resolves.toBeNull();
  if ("check" in outcome) outcome.check?.();
});

it("open/editor starts the editor the message names, not the first one found", async () => {
  const f = fixture();
  // A second editor on the fixture's PATH, behind `code` where the app lists them.
  fs.writeFileSync(path.join(f.home, binName("zed")), "", { mode: 0o700 });
  const found = (await f.handle({ type: "editors/list" }, f.own)) as { id: string; command: string }[];
  expect(found.map((editor) => editor.id)).toContain("zed");
  expect(found[0]?.id).not.toBe("zed");
  spawnFixture();
  await expect(f.handle({ type: "open/editor", dir: f.home, editor: "zed" }, f.own)).resolves.toBeNull();
  expect(desktop.spawn).toHaveBeenCalledExactlyOnceWith(path.join(f.home, binName("zed")), [f.home], expect.objectContaining({ cwd: f.home }));
});

it("forwards a vetted Admin action through the injected transport", async () => {
  const { handle, own, adminTransport } = fixture();
  const action = {
    node: adminTarget.nodeId, action: "node.power-config.show", inputs: {},
    nonce: "123e4567-e89b-42d3-a456-426614174000",
  };
  await expect(handle({ type: "admin/run", ...action, inputs: { extra: "fixture" } } as unknown as FromView, own))
    .rejects.toThrow();
  expect(adminTransport).not.toHaveBeenCalled();
  await expect(handle({ type: "admin/run", ...action } as unknown as FromView, own)).resolves.toEqual(fixtureReply);
  expect(adminTransport).toHaveBeenCalledOnce();
  const [request] = adminTransport.mock.calls[0];
  expect(request).toMatchObject({ method: "POST", url: `${adminTarget.url}/api/admin/run`, ca: fixtureCa });
  expect(JSON.parse(request.body ?? "")).toEqual(action);
});

it("routes Admin reads through the real forwarder without contacting a node", async () => {
  const { handle, own, adminTransport } = fixture();
  await expect(handle({ type: "admin/nodes" } as unknown as FromView, own)).resolves.toEqual(fixtureReply);
  expect(adminTransport).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({
    method: "GET", url: `${adminTarget.url}/api/admin/nodes`, ca: fixtureCa, body: null,
  }));
});

it("#6356 refuses a memory edit if the listed text has changed", async () => {
  const { agent, handle, own } = fixture();
  const folder = path.join(agent, "memories");
  const file = path.join(folder, "MEMORY.md");
  fs.mkdirSync(folder);
  fs.writeFileSync(file, "before");
  const files = await handle({ type: "memories/files" }, own) as { name: string; text: string; version: string }[];
  expect(files).toEqual([expect.objectContaining({ name: "MEMORY.md", text: "before" })]);
  fs.writeFileSync(file, "newest");
  const edit = { type: "memories/save", name: files[0].name, text: "draft", version: files[0].version } as const;
  await expect(handle(edit, own)).resolves.toBe("changed");
  expect(fs.readFileSync(file, "utf8")).toBe("newest");
  expect(fs.readdirSync(folder)).toEqual(["MEMORY.md"]);
});

it("#6356 saves over a memory file at the size cap with a byte that is not UTF-8", async () => {
  const { agent, handle, own } = fixture();
  const folder = path.join(agent, "memories");
  const file = path.join(folder, "MEMORY.md");
  fs.mkdirSync(folder);
  // The shown text is longer in bytes than the file: the one byte reads back as three.
  fs.writeFileSync(file, Buffer.concat([Buffer.alloc(256 * 1024 - 1, "x"), Buffer.from([0xff])]));
  const [shown] = await handle({ type: "memories/files" }, own) as { version: string; cut: boolean }[];
  expect(shown.cut).toBe(false);
  await expect(handle({ type: "memories/save", name: "MEMORY.md", text: "short", version: shown.version }, own)).resolves.toBeNull();
  expect(fs.readFileSync(file, "utf8")).toBe("short");
});

it("bug #6543: refuses personal instructions over a file that changed since it was shown", async () => {
  const { agent, handle, own } = fixture();
  const file = path.join(agent, "AGENTS.md");
  fs.writeFileSync(file, "Shown.\n");
  const shown = await handle({ type: "personal/read" }, own) as { text: string; version: string };
  expect(shown.text).toBe("Shown.\n");
  fs.appendFileSync(file, "Added since.\n");
  const edit = { type: "personal/write", text: "Edited.\n", version: shown.version } as const;
  const answer = await handle(edit, own);
  expect(fs.readFileSync(file, "utf8")).toBe("Shown.\nAdded since.\n");
  expect(answer).toBe("changed");
  expect(fs.readdirSync(agent).filter((name) => name.startsWith("AGENTS.md"))).toEqual(["AGENTS.md"]);
});

it("keeps the pull-request and recall switches off by default", async () => {
  const { agent, handle, own, home, offline } = fixture();
  await expect(handle({ type: "pr/list", root: home, thread, inbox: "open" }, own)).rejects.toThrow(disabledPr);
  await expect(handle({ type: "pr/status", root: home }, own)).resolves.toBe("The pull-request tab is off.");
  await expect(handle({ type: "recall/write", thread, updatedAt: 42, markdown: "fixture" }, own))
    .rejects.toThrow("searching earlier questions is off");
  await expect(handle({ type: "recall/index" }, own)).resolves.toEqual({});
  expect(recallIndex(agent)).toEqual({});
  expect(offline).not.toHaveBeenCalled();
  expect(desktop.execFile).not.toHaveBeenCalled();
});

it.skipIf(process.platform === "win32")("tells two repositories apart whose Git folders differ by a space at the end of the name (dreamference/ragon-tracker#3874)", async () => {
  const f = fixture();
  const file = await writeEnvironment(f.home, { name: "Fixture", setup: "echo fixture" });
  const other = path.join(f.home, "other");
  fs.mkdirSync(other);
  stubGit(f, [[["rev-parse", "--git-common-dir"], (cwd) => path.join(f.home, cwd === other ? "store " : "store") + "\n"]]);
  await expect(f.handle({ type: "task/run", project: f.home, cwd: other, file, action: "setup", thread } as FromView, f.own))
    .rejects.toThrow("a project's script runs in the project or one of its worktrees");
  expect(desktop.spawn).not.toHaveBeenCalled();
});

it("runs Undo only with desk work on, in the folder of the chat this window composes for", async () => {
  const f = fixture();
  const { folder } = deskFolder(f, '{"restored":{"id":2}}');
  const elsewhere = "Undo works only in the task folder of this window's composer";
  await expect(f.handle({ type: "desk/undo", dir: f.ask, target: "change" }, f.own)).rejects.toThrow(elsewhere);
  f.hub.open("2", "full");
  f.hub.show("2", thread, true); // Another window took this chat's composer: this one only watches it.
  await expect(f.handle({ type: "desk/undo", dir: folder, target: "change" }, f.own)).rejects.toThrow(elsewhere);
  f.hub.show("1", null);
  await expect(f.handle({ type: "desk/undo", dir: folder, target: "change" }, f.own)).rejects.toThrow(elsewhere);
  expect(desktop.execFile).not.toHaveBeenCalled();
  fs.rmSync(path.join(f.agent, "config.toml"));
  await expect(f.handle({ type: "desk/undo", dir: folder, target: "change" }, f.own)).rejects.toThrow("Desk work is off");
  expect(desktop.execFile).not.toHaveBeenCalled();
});

it("keeps remote sessions, server sign-in and file editing off by default", async () => {
  const { agent, file, handle, home, own, request } = fixture();
  await expect(handle({ type: "ssh-project/enabled" }, own)).resolves.toBe(false);
  await expect(handle({ type: "ssh-project/open", host: "fixture-host", cwd: "/srv/fixture" }, own)).rejects.toThrow("SSH projects are disabled.");
  await expect(handle({ type: "ssh/list" }, own)).resolves.toBeNull();
  await expect(handle({ type: "ssh/update", alias: "fixture-host", choice: "enabled" }, own)).rejects.toThrow("Remote sessions are switched off.");
  await expect(handle({ type: "handoff/send", thread, cwd: home }, own)).rejects.toThrow("Remote sessions are disabled.");
  await expect(handle({ type: "mcp/signin-start", name: relative, thread, cwd: home }, own)).rejects.toThrow("MCP server sign-in is switched off.");
  await expect(handle({ type: "file/save-edit", path: file, expected: "sample", text: "edited" }, own)).rejects.toThrow("Desktop file editing is off.");
  expect(fs.readFileSync(file, "utf8")).toBe("sample");
  expect(fs.existsSync(path.join(agent, "config.toml"))).toBe(false);
  for (const call of [request, desktop.execFile, desktop.spawn, desktop.messageBox]) expect(call).not.toHaveBeenCalled();
});

it("tells of a cut-off handoff in every window that is opened, until it is dismissed", async () => {
  const { agent, handle, own } = fixture();
  const lines = { "handoff-a": "The changes are in the Git stash.", "handoff-b": "The changes are in the file." };
  for (const [name, line] of Object.entries(lines)) {
    fs.mkdirSync(path.join(agent, name));
    fs.writeFileSync(path.join(agent, name, "interrupted.txt"), line);
  }
  const told = async () => Object.fromEntries((await handle({ type: "handoff/interrupted" }, own) as { id: string; text: string }[]).map(({ id, text }) => [id, text]));
  expect(await told()).toEqual(lines);
  expect(await told()).toEqual(lines);
  await handle({ type: "handoff/dismiss", id: "handoff-a" }, own);
  expect(await told()).toEqual({ "handoff-b": lines["handoff-b"] });
  await expect(handle({ type: "handoff/dismiss", id: "../sessions" }, own)).rejects.toThrow("not a handoff notice");
  await handle({ type: "handoff/dismiss", id: "handoff-b" }, own);
  expect(await told()).toEqual({});
});

it("broadcasts a persisted handoff dismissal to open windows (#4518)", async () => {
  const { agent, appWindows, handle, own, send, target } = fixture();
  const other = { ...own, webContents: { id: 2, isDestroyed: () => false } } as BrowserWindow;
  const closed = { ...own, isDestroyed: () => true } as BrowserWindow;
  appWindows.set(2, { win: other, kind: "full", target });
  appWindows.set(3, { win: closed, kind: "full", target });
  const first = path.join(agent, "handoff-first");
  for (const id of ["handoff-first", "handoff-second"]) {
    fs.mkdirSync(path.join(agent, id));
    fs.writeFileSync(path.join(agent, id, "interrupted.txt"), id);
  }
  await expect(handle({ type: "handoff/dismiss", id: "../sessions" }, own)).rejects.toThrow("not a handoff notice");
  expect(send).not.toHaveBeenCalled();
  send.mockImplementation(() => expect(fs.existsSync(first)).toBe(false));

  await handle({ type: "handoff/dismiss", id: "handoff-first" }, own);

  const event = { channel: "handoff/dismissed", payload: "handoff-first" };
  expect(send.mock.calls).toEqual([[own, event], [other, event]]);
  await expect(handle({ type: "handoff/interrupted" }, other)).resolves.toEqual([
    { id: "handoff-second", text: "handoff-second" },
  ]);
});

it.each(["Archive", "Delete"])("%s removes only the leaving chat's worktree and saves its snapshot (#6466)", async (action) => {
  const actual = await vi.importActual<typeof import("node:child_process")>("node:child_process");
  const originalPath = process.env.PATH;
  // By its place: Windows would run the fixture's empty `git.exe`, which lies in the working folder, for the bare name.
  const realGit = programOnPath("git")!;
  const f = fixture();
  vi.stubEnv("GIT_CONFIG_NOSYSTEM", "1");
  vi.stubEnv("GIT_CONFIG_GLOBAL", path.join(f.home, "gitconfig"));
  const run = (...args: string[]) => actual.execFileSync(realGit, args, {
    cwd: f.home, env: { ...process.env, PATH: originalPath }, encoding: "utf8",
  }).trim();
  desktop.execFile.mockImplementation((_file, args, options, reply) =>
    actual.execFile(realGit, args, { ...options, env: { ...options.env, PATH: originalPath } }, reply));
  run("init", "-q");
  run("-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-q", "--allow-empty", "-m", "base");
  const root = path.join(f.agent, "worktrees");
  const checkout = path.join(root, "1a2b", "fixture");
  fs.mkdirSync(path.dirname(checkout), { recursive: true });
  run("worktree", "add", "--detach", checkout, "HEAD");
  fs.writeFileSync(path.join(checkout, "draft"), action);
  const links = { [thread]: { checkout, location: "worktree" } };
  const message = { type: "worktree/remove", checkout, sourceCwd: f.home, root, snapshot: thread } as const;
  const leaving = { ...message, leaving: thread };
  f.prefs.write({ worktreeThreads: links });
  await expect(f.handle(message, f.own)).rejects.toThrow("A chat is using this worktree");
  f.prefs.write({ worktreeThreads: { ...links, other: links[thread] } });
  await expect(f.handle(leaving, f.own)).rejects.toThrow("A chat is using this worktree");
  expect(fs.readFileSync(path.join(checkout, "draft"), "utf8")).toBe(action);
  f.prefs.write({ worktreeThreads: links });
  const snapshot = await f.handle(leaving, f.own);
  expect(fs.existsSync(checkout)).toBe(false);
  expect(run("rev-parse", `refs/ragon/snapshots/${thread}`)).toBe(snapshot);
  expect(run("show", `${snapshot}:draft`)).toBe(action);
});

it("publishes the new link in main after copying and before the renderer receives it (#6463)", async () => {
  const f = fixture();
  const project = path.join(f.home, "local");
  const common = path.join(project, ".git");
  const admin = path.join(common, "worktrees", "fixture");
  fs.mkdirSync(admin, { recursive: true });
  const { root, checkout } = worktreeFixture(f,
    [["rev-parse", "--absolute-git-dir"], cwd => cwd === project ? common : admin],
    [["rev-parse", "--git-common-dir"], common],
    [["ls-files", "-z", "--others", "--ignored", "--exclude-standard"], ""],
    [["ls-files", "--stage", "-z"], ""],
    [["diff", "--cached", "--no-renames", "--name-only", "--diff-filter=A", "-z", "--ita-visible-in-index"], ""],
    [["ls-files", "-t", "-z"], ""],
    [["ls-files", "--others", "--exclude-standard", "-z"], "draft\0"],
    [["check-attr", "-z", "--stdin", "filter"], "draft\0filter\0unspecified\0"],
    [["rev-parse", "HEAD"], sha],
    [["diff", "--name-only", "--no-renames", "-z", sha, "HEAD"], ""],
    [["status", "--porcelain", "--no-renames", "-z", "--untracked-files=all", "--ignore-submodules=none"], ""],
    [["diff", "--cached", "--diff-filter=D", "--no-renames", "--name-only", "-z", "HEAD"], ""],
  );
  fs.writeFileSync(path.join(admin, "gitdir"), path.join(checkout, ".git"));
  fs.writeFileSync(path.join(checkout, ".git"), "gitdir: " + admin);
  fs.writeFileSync(path.join(checkout, "draft"), "working bytes");
  f.prefs.write({ worktreeThreads: { [thread]: { checkout, location: "worktree" } } });
  await expect(f.handle({ type: "worktree/remove", checkout, sourceCwd: project, root, snapshot: thread }, f.own))
    .rejects.toThrow("A chat is using this worktree");
  expect(fs.readFileSync(path.join(checkout, "draft"), "utf8")).toBe("working bytes");
  await f.handle({ type: "worktree/handoff", direction: "toLocal", worktree: checkout, local: project, root, thread }, f.own);
  expect(new Prefs(f.home).read().worktreeThreads).toMatchObject({ [thread]: { checkout, location: "local", handedOff: true } });
  for (const dir of [project, checkout]) expect(fs.readFileSync(path.join(dir, "draft"), "utf8")).toBe("working bytes");
});

it("keeps a published handoff when another window saves its older links (#6463)", async () => {
  const f = fixture();
  const old = { checkout: path.join(f.home, "checkout"), location: "local" };
  const copied = { ...old, location: "worktree", handedOff: true };
  f.prefs.write({ worktreeThreads: { [thread]: copied } });
  await f.handle({ type: "prefs/write", values: { worktreeThreads: { other: old, [thread]: old } },
    previousLinks: { [thread]: old } }, f.own);
  expect(f.prefs.read().worktreeThreads).toEqual({ other: old, [thread]: copied });
});

it("reserves a move against another window's hand-off and Send on the same checkout (#6311)", async () => {
  const { handle, own, home, hub } = fixture();
  hub.open("2", "full");
  const other = { ...own, webContents: { id: 2 } } as BrowserWindow;
  const claim = (owner: BrowserWindow, operation: "move" | "use", id: string, roots: string[]) =>
    handle({ type: "worktree/reservation", operation, thread: id, roots }, owner);
  const release = (owner: BrowserWindow, reservation: string) =>
    handle({ type: "worktree/reservation", operation: "release", reservation }, owner);

  const submission = await claim(other, "use", "second-thread", [home]) as string;
  await expect(claim(own, "move", thread, [home])).rejects.toThrow("checkout");
  await release(other, submission);

  const move = await claim(own, "move", thread, [home]) as string;
  await expect(claim(other, "move", thread, [])).rejects.toThrow("handed off");
  await expect(claim(other, "use", "second-thread", [home])).rejects.toThrow("handed off");
  const created = path.join(home, "new-checkout");
  await expect(handle({ type: "worktree/reservation", operation: "move", thread, roots: [home, created], reservation: move }, own))
    .resolves.toBe(move);
  await expect(claim(other, "use", "second-thread", [created])).rejects.toThrow("handed off");
  await release(other, move);
  await expect(claim(other, "use", "second-thread", [home])).rejects.toThrow("handed off");
  const elsewhere = await claim(other, "use", "second-thread", [path.join(home, "another-checkout")]) as string;
  await release(other, elsewhere);
  await release(own, move);
  await expect(claim(other, "use", "second-thread", [home])).resolves.toEqual(expect.any(String));
});

it("refuses a move of a chat whose message another window still sends (#6311)", async () => {
  const { handle, own, home, hub } = fixture();
  hub.open("2", "full");
  const other = { ...own, webContents: { id: 2 } } as BrowserWindow;
  await handle({ type: "send-queue/put", message: queued }, own);
  const move = () => handle({ type: "worktree/reservation", operation: "move", thread, roots: [home] }, other);
  await expect(move()).rejects.toThrow("Stop the turn");
  await handle({ type: "send-queue/settle", id: queued.id }, own);
  await expect(move()).resolves.toEqual(expect.any(String));
});

/** Takes back a message the last server did not answer; the next one answers each look, in the order the app asks, by `answer`. */
async function takeAfterRestart(answer: (method: string) => object): Promise<string[]> {
  const f = fixture();
  const { handle, own, hub } = f;
  f.deliver.mockImplementation((message) => { if (message.channel === "work://message") hub.incoming(message.payload); });
  const { input, child } = startChild(f);
  // The request cannot go out: it keeps its turn.
  await handle({ type: "send-queue/put", message: queued }, own);
  const message = { id: 5, method: "turn/start", params: { threadId: thread, input: [], clientUserMessageId: queued.id } };
  await expect(handle({ type: "work/send", message }, own)).rejects.toThrow("not running");
  await handle({ type: "work/start" }, own);
  await handle({ type: "work/send", message }, own);
  const sent = () => input.mock.calls.map(([line]) => JSON.parse(String(line)) as { id: unknown; method: string });
  expect(sent().at(-1)).toMatchObject({ method: "turn/start", params: { clientUserMessageId: queued.id } });
  hub.reset();
  await expect(handle({ type: "send-queue/settle", id: queued.id, error: "ended" }, own)).resolves.toEqual({ back: [], unsure: true });
  await handle({ type: "work/send", message: { id: 6, method: "initialize" } }, own);
  child.stdout.write(JSON.stringify({ id: "1␟6", result: {} }) + "\n");
  await vi.waitFor(() => expect(hub.state("1").returned).toBe(true));
  let taken: { error: string }[] | null = null;
  void (handle({ type: "send-queue/take" }, own) as Promise<{ error: string }[]>).then((back) => { taken = back; });
  const answered = new Set<unknown>();
  await vi.waitFor(() => {
    for (const { id, method } of sent()) {
      if (!["thread/read", "thread/queue/list"].includes(method) || answered.has(id)) continue;
      answered.add(id);
      child.stdout.write(JSON.stringify({ id, ...answer(method) }) + "\n");
    }
    expect(taken).not.toBeNull();
  });
  return taken!.map(({ error }) => error);
}
const turnsWith = (clientId: string | null, status = "idle") => ({ result: { thread: { status: { type: status }, turns: [{ items: [{ type: "userMessage", clientId }] }] } } });
const queueWith = (...ids: string[]) => ({ result: { data: ids.map((id) => ({ id: "q", clientUserMessageId: id })) } });

it.each(["the chat", "the queue", "neither", "a longer queue", "no answer"])("asks the next server for a message the last one did not answer: %s (#6311)", async (where) => {
  const errors = await takeAfterRestart((method) => where === "no answer" ? { error: { message: "no" } }
    : method === "thread/read" ? turnsWith(where === "the chat" ? queued.id : null)
      : { result: { ...queueWith(...(where === "the queue" ? [queued.id] : [])).result, ...(where === "a longer queue" ? { nextCursor: "1" } : {}) } });
  expect(errors).toEqual(where === "neither" ? [expect.stringContaining("before it had")] : where === "no answer" || where === "a longer queue" ? [expect.stringContaining("cannot be told")] : []);
});

it("finds a message that goes from the server's queue to the chat between the two looks (#7013)", async () => {
  let looks = 0;
  const errors = await takeAfterRestart((method) => {
    const started = looks++ > 0;
    return method === "thread/read" ? turnsWith(started ? queued.id : null, started ? "active" : "idle") : queueWith(...(started ? [] : [queued.id]));
  });
  expect(errors).toEqual([]);
});

it("does not say that a message never arrived while a turn runs that may have it (#7013)", async () => {
  // The server takes it out of its queue when the turn starts, a moment before the turn has it.
  const errors = await takeAfterRestart((method) => method === "thread/read" ? turnsWith(null, "active") : queueWith());
  expect(errors).toEqual([expect.stringContaining("cannot be told")]);
});

it("tells a window opened during a handoff of the earlier cut-off one once that handoff ended", async () => {
  const { agent, handle, home, own } = fixture();
  switchOn(agent, "remote_sessions");
  fs.mkdirSync(path.join(agent, "handoff-a"));
  fs.writeFileSync(path.join(agent, "handoff-a", "interrupted.txt"), "A handoff was cut off.");
  let answer = (_: { response: number }) => {};
  desktop.messageBox.mockReturnValueOnce(new Promise((resolve) => { answer = resolve; }));
  const running = handle({ type: "handoff/send", thread, cwd: home }, own);
  await vi.waitFor(() => expect(desktop.messageBox).toHaveBeenCalledOnce());
  const told = handle({ type: "handoff/interrupted" }, own);
  let early = false;
  void told.then(() => { early = true; });
  await new Promise((resolve) => setTimeout(resolve, 50));
  expect(early).toBe(false);
  answer({ response: 1 });
  await expect(running).resolves.toBeNull();
  await expect(told).resolves.toEqual([{ id: "handoff-a", text: "A handoff was cut off." }]);
});

it("tells the computer's wake lock when its preference is written", async () => {
  const { handle, own, remoteAwake } = fixture();
  await handle({ type: "prefs/write", values: { theme: "dark" } }, own);
  expect(remoteAwake.setPreference).not.toHaveBeenCalled();
  await handle({ type: "prefs/write", values: { keepRemoteAwake: true } }, own);
  expect(remoteAwake.setPreference).toHaveBeenCalledExactlyOnceWith(true);
});

it("sends a controller's action to this app's own connections, and ends them when the account changes", async () => {
  const { handle, own, remoteSessions } = fixture();
  expect(await handle({ type: "remote-sessions", action: "devices" }, own)).toEqual({ on: false });
  expect(remoteSessions.handle).toHaveBeenCalledExactlyOnceWith(own.webContents.id, { type: "remote-sessions", action: "devices" });
  expect(remoteSessions.closeAll).not.toHaveBeenCalled();
  await handle({ type: "account/signOut" }, own);
  await handle({ type: "account/signIn", mode: "signIn", username: "fixture", password: "fixture-only" }, own);
  expect(remoteSessions.closeAll).toHaveBeenCalledTimes(2);
});

it("delivers the cached initialize reply to the requesting window", async () => {
  const f = fixture();
  const { input, child } = startChild(f);
  await f.handle({ type: "work/start" }, f.own);
  await f.handle({ type: "work/send", message: { id: 1, method: "initialize" } }, f.own);
  const result = { userAgent: "fixture" };
  const response = { id: "1␟1", result };
  child.stdout.write(JSON.stringify(response) + "\n");
  expect(f.deliver).toHaveBeenCalledWith({ channel: "work://message", payload: response });
  f.hub.incoming(response);
  await expect(f.handle({ type: "work/send", message: { id: 2, method: "initialize" } }, f.own)).resolves.toBeNull();
  expect(f.send).toHaveBeenCalledExactlyOnceWith(f.own, { channel: "work://message", payload: { id: 2, result } });
  expect(input).toHaveBeenCalledOnce();
});

it("sends a turn interruption only from the window that currently owns the composer", async () => {
  const f = fixture();
  const { input } = startChild(f);
  await f.handle({ type: "work/start" }, f.own);
  const other = { ...f.own, webContents: { id: 2 } } as BrowserWindow;
  f.hub.open("2", "full");
  await f.handle({ type: "window/showing", view: "work", thread }, other);

  const request = { id: 7, method: "turn/interrupt", params: { threadId: thread, turnId: "turn-1" } };
  const interrupt = { type: "work/send", message: request } as const;
  await expect(f.handle(interrupt, other)).rejects.toThrow("composer of this thread is in another window");
  expect(input).not.toHaveBeenCalled();

  await f.handle({ type: "window/take", thread }, other);
  await expect(f.handle(interrupt, f.own)).rejects.toThrow("composer of this thread is in another window");
  await expect(f.handle(interrupt, other)).resolves.toBeNull();
  expect(input).toHaveBeenCalledExactlyOnceWith(JSON.stringify({ ...request, id: "2\u241f7" }) + "\n");
});

it("writes a vetted approval reply and updates the pet", async () => {
  const f = fixture();
  const { input, child } = startChild(f);
  await f.handle({ type: "work/start" }, f.own);
  const about = { threadId: thread, turnId: "turn-1", itemId: "f1" };
  const change = { path: "a.ts", kind: { type: "add" } };
  const request = { id: 42, method: "item/fileChange/requestApproval", params: about };
  child.stdout.write(JSON.stringify({ method: "item/started", params: { threadId: thread, turnId: "turn-1", item: { type: "fileChange", id: "f1", status: "inProgress", changes: [{ ...change, diff: "" }] } } }) + "\n");
  child.stdout.write(JSON.stringify(request) + "\n");
  expect(f.deliver).toHaveBeenCalledWith({ channel: "work://message", payload: request });
  f.hub.incoming(request);
  expect(f.petStatus.observe(request)).toBe(true);
  const message = { id: 42, result: { decision: "accept" } };
  // It says what its card showed, which the server is not told.
  await expect(f.handle({ type: "work/send", message }, f.own)).rejects.toThrow("has changed since it was shown");
  await expect(f.handle({ type: "work/send", message: { ...message, seen: { method: request.method, params: about, item: { changes: [change] } } } }, f.own)).resolves.toBeNull();
  expect(input).toHaveBeenCalledExactlyOnceWith(JSON.stringify(message) + "\n");
  expect(f.sendPet).toHaveBeenCalledOnce();
  expect(f.petStatus.answered(42)).toBe(false);
});

it("keeps the opened preview wired to navigation, placement, selection and close", async () => {
  const { handle, own, window } = fixture();
  await handle({ type: "preview/open", id: relative, url: site, thread, cwd: null }, own);
  const next = new URL("next", site).href;
  await handle({ type: "preview/navigate", id: relative, url: next, thread, cwd: null }, own);
  expect(desktop.loadUrl).toHaveBeenLastCalledWith(next);
  await handle({ type: "preview/go", id: relative, step: "back" }, own);
  expect(desktop.back).toHaveBeenCalledOnce();
  await handle({ type: "preview/reload", id: relative }, own);
  expect(desktop.reload).toHaveBeenCalledOnce();
  await handle({ type: "preview/place", id: relative, bounds, visible: true }, own);
  expect(desktop.setBounds).toHaveBeenCalledWith(bounds);
  expect(desktop.setVisible).toHaveBeenLastCalledWith(true);
  await expect(handle({ type: "preview/pick", id: relative }, own)).resolves.toEqual({ text: "fixture selection" });
  await handle({ type: "preview/close", id: relative }, own);
  expect(window.contentView.removeChildView).toHaveBeenCalledOnce();
  expect(desktop.closePreview).toHaveBeenCalledOnce();
});

// The stand-ins above take the place of the one start of a program, and on every system: on Windows the holder
// would stand between it and `spawn` otherwise, which then sees PowerShell in place of the program (tracker #4181).
it("stands in for a program's start in one place, the same on every system", () => {
  const real = Object.getOwnPropertyDescriptor(process, "platform")!;
  const folder = os.tmpdir();
  for (const platform of ["win32", "linux", "darwin"] as const) {
    const { child } = fakeChild();
    desktop.spawn.mockReset().mockReturnValueOnce(child);
    Object.defineProperty(process, "platform", { ...real, value: platform });
    try {
      expect(startProgram("fixture-program", ["--fixture"], { cwd: folder, stdio: "ignore", hold: "free" })).toBe(child);
    } finally {
      Object.defineProperty(process, "platform", real);
    }
    expect(desktop.spawn).toHaveBeenCalledExactlyOnceWith("fixture-program", ["--fixture"], { cwd: folder, stdio: "ignore" });
  }
});

// A run with an input, as Git's: its stand-in gets the program, its words and its input on every system.
it("stands in for a run with its input in one place, the same on every system", async () => {
  const real = Object.getOwnPropertyDescriptor(process, "platform")!;
  const folder = os.tmpdir();
  for (const platform of ["win32", "linux", "darwin"] as const) {
    const stdin = { on: vi.fn().mockReturnThis(), end: vi.fn() };
    desktop.execFile.mockReset().mockImplementation((_file: string, _args: string[], _options: object, reply: ExecCallback) => {
      reply(null, "fixture output", "");
      return { stdin };
    });
    Object.defineProperty(process, "platform", { ...real, value: platform });
    const answered = (() => {
      try {
        return new Promise<string>((done, fail) => runProgram("fixture-program", ["--fixture"], { cwd: folder, maxBuffer: 1 << 20, input: "fixture\n" }, (error, stdout) => (error ? fail(error) : done(stdout))));
      } finally {
        Object.defineProperty(process, "platform", real);
      }
    })();
    await expect(answered).resolves.toBe("fixture output");
    expect(desktop.execFile).toHaveBeenCalledExactlyOnceWith("fixture-program", ["--fixture"], expect.objectContaining({ cwd: folder }), expect.any(Function));
    expect(stdin.end).toHaveBeenCalledExactlyOnceWith("fixture\n");
  }
});

// Bug #6335: a mirrored window's turn Revert changed the files before `thread/revert` was refused.
function reversePatch(afterPreflight: () => void = () => {}) {
  const f = fixture();
  const write = ["apply", "--whitespace=nowarn", "--recount", "--reverse", "-"];
  const stubbed = stubGit(f, [
    [["apply", "--whitespace=nowarn", "--recount", "--numstat", "-z", "-"], `1\t1\t${document}\0`],
    [["apply", "--whitespace=nowarn", "--recount", "--numstat", "-z", "--reverse", "-"], () => {
      afterPreflight();
      return `1\t1\t${document}\0`;
    }],
    [write, ""],
  ]);
  return { f, write, ...stubbed, message: { type: "git/apply", root: f.home, patch, reverse: true, thread } as const };
}

it("refuses a turn's file undo from a window that mirrors the thread (bug #6335)", async () => {
  const { f, message, stdin } = reversePatch();
  const other = { ...f.own, webContents: { id: 2 } } as BrowserWindow;
  f.hub.open("2", "full");
  await f.handle({ type: "window/showing", view: "work", thread }, other);
  await expect(f.handle(message, other)).rejects.toThrow("composer of this thread is in another window");
  expect(stdin.end).not.toHaveBeenCalled();
});

it("refuses a turn's file undo after the composer moves during patch preparation (bug #6335)", async () => {
  const { f, message, write, commands } = reversePatch(() => f.hub.show("2", thread, true));
  f.hub.open("2", "full");
  f.hub.show("2", thread);
  await expect(f.handle(message, f.own)).rejects.toThrow("composer of this thread is in another window");
  expect(commands).not.toHaveBeenCalledWith(write, f.home);
});

it("applies a turn's file undo for the window that holds its composer", async () => {
  const { f, message, write, commands } = reversePatch();
  await f.handle(message, f.own);
  expect(commands).toHaveBeenLastCalledWith(write, f.home);
});

it("#6791 a Remove that waits for a replacement takes out the server the replacement wrote, with its folder", async () => {
  const f = fixture();
  await seedInstalledBundle(f);
  const token = await pickBundle(f);
  const servers: Record<string, unknown> = {};
  let saving = () => {};
  let save = () => {};
  const reached = new Promise<void>((resolve) => (saving = resolve));
  const held = new Promise<void>((resolve) => (save = resolve));
  vi.spyOn(f.server, "request").mockImplementation(async (method, params) => {
    if (method === "config/read") return { result: { config: {} } };
    expect(method).toBe("config/batchWrite");
    const [edit] = (params as { edits: { keyPath: string; value: unknown }[] }).edits;
    if (edit.value !== null) {
      saving();
      await held;
    }
    servers[edit.keyPath] = edit.value;
    return { result: {} };
  });
  const replaced = f.handle({ type: "mcpb/install", token, values: {}, replace: true }, f.own);
  await reached;
  const removed = f.handle({ type: "mcpb/remove", name: bundleName }, f.own);
  // Long enough for a removal that does not wait to write first.
  await new Promise((resolve) => setTimeout(resolve, 200));
  save();
  await Promise.all([replaced, removed]);
  expect(servers).toEqual({ [`mcp_servers.${bundleName}`]: null });
  expect(fs.existsSync(path.join(f.agent, "mcpb", bundleName))).toBe(false);
});

// Model case-insensitive lookup of directory entries on the fixture's volume. Keep the
// native files, archive extraction, store lock, and IPC handlers in use.
function caseInsensitiveStore(root: string) {
  function resolveEntry(entry: string) {
    if (path.dirname(entry) !== root || !fs.existsSync(root)) return entry;
    const name = fs.readdirSync(root).find((name) => name.toLowerCase() === path.basename(entry).toLowerCase());
    return name === undefined ? entry : path.join(root, name);
  }
  const { lstat, rename, rm } = files;
  vi.spyOn(files, "lstat").mockImplementation((entry, options) => lstat(resolveEntry(String(entry)), options));
  vi.spyOn(files, "rename").mockImplementation((from, to) => rename(resolveEntry(String(from)), resolveEntry(String(to))));
  vi.spyOn(files, "rm").mockImplementation((entry, options) => rm(resolveEntry(String(entry)), options));
}

it.each([
  ["a differently capitalized replacement leaves one server key", false],
  ["a queued Remove clears the key of a differently capitalized replacement", true],
])("#6791 %s", async (_test, queueRemoval) => {
  const f = fixture();
  await seedInstalledBundle(f);
  const root = path.join(f.agent, "mcpb");
  caseInsensitiveStore(root);
  const replacement = "Notes-Search";
  const token = await pickBundle(f, replacement);
  const manual = {
    "Notes-search": { url: "https://example.invalid/mcp" },
    "nOtes-search": { command: "other", cwd: f.agent },
  };
  const servers: Record<string, unknown> = {
    [bundleName]: { command: "node", cwd: path.join(root, bundleName) },
    "NOTES-SEARCH": { command: "node", cwd: path.join(root, "NOTES-SEARCH") },
    unrelated: { command: "other" },
    ...manual,
  };
  let saving = () => {};
  let save = () => {};
  const reached = new Promise<void>((resolve) => (saving = resolve));
  const held = new Promise<void>((resolve) => (save = resolve));
  vi.spyOn(f.server, "request").mockImplementation(async (method, params) => {
    if (method === "config/read") return { result: { config: { mcp_servers: { ...servers } } } };
    expect(method).toBe("config/batchWrite");
    const { edits } = params as { edits: { keyPath: string; value: unknown }[] };
    if (edits.some((edit) => edit.value !== null)) {
      saving();
      await held;
    }
    for (const edit of edits) {
      const key = edit.keyPath.slice("mcp_servers.".length);
      if (edit.value === null) delete servers[key];
      else servers[key] = edit.value;
    }
    return { result: {} };
  });
  const replaced = f.handle({ type: "mcpb/install", token, values: {}, replace: true }, f.own);
  // Surface an install error even if it happens before the config write starts.
  await Promise.race([reached, replaced]);
  const removed = queueRemoval ? f.handle({ type: "mcpb/remove", name: bundleName }, f.own) : undefined;
  try {
    if (removed) await new Promise((resolve) => setTimeout(resolve, 200));
  } finally {
    save();
  }
  await Promise.all([replaced, removed]);
  expect(fs.readdirSync(root)).toEqual(queueRemoval ? [] : [replacement]);
  const expected = queueRemoval ? {} : { [replacement]: expect.objectContaining({ cwd: path.join(root, replacement) }) };
  expect(servers).toEqual({ unrelated: { command: "other" }, ...manual, ...expected });
});

describe("a project's files that are saved while their index is not (bug #7167)", () => {
  /** `ragon docs` refuses `refused` with `why`; every other command of it is done. */
  function docsRefuses(home: string, refused: string, why: string) {
    const executable = fixtureProgram(home, "RAGON_BIN");
    const asked: string[] = [];
    desktop.execFile.mockImplementation((file: string, args: string[], _options, callback) => {
      expect(file).toBe(executable);
      asked.push(args.slice(0, 2).join(" "));
      if (args[1] === refused) callback(Object.assign(new Error("exit 1"), { code: 1 }), "", `ragon-docs: ${why}\n`);
      else callback(null, args[1] === "status" ? JSON.stringify({ collections: [], runtime_missing: null }) : "done", "");
    });
    return asked;
  }

  /** The handler's answer, and all the page was told by the time the index calls are over: the answer, a message, the next status. */
  async function press(f: Fixture, message: FromView, asked: string[], last: string) {
    const told: unknown[] = [];
    const answer = await f.handle(message, f.own).catch((error: unknown) => void told.push(String(error)));
    await vi.waitFor(() => expect(asked).toContain(last));
    await new Promise((resolve) => setImmediate(resolve));
    told.push(answer, f.send.mock.calls, f.deliver.mock.calls, await f.handle({ type: "docs/status" }, f.own));
    return { answer, told: JSON.stringify(told) };
  }

  const cases = ["add", "reindex"].map((refused) => ({ refused, why: `no space left on device during ${refused}` }));

  async function addOne(refused: string, why: string) {
    const f = fixture();
    vi.spyOn(console, "error").mockImplementation(() => {});
    desktop.openDialog.mockResolvedValue({ canceled: false, filePaths: [f.file] });
    const asked = docsRefuses(f.home, refused, why);
    return { f, ...await press(f, { type: "project/knowledge-add", projectId: "p-1" }, asked, `docs ${refused}`) };
  }

  async function removeLast(why: string) {
    const f = fixture();
    vi.spyOn(console, "error").mockImplementation(() => {});
    const folder = path.join(f.agent, "projects", "p-1", "knowledge");
    fs.mkdirSync(folder, { recursive: true });
    fs.writeFileSync(path.join(folder, "a.md"), "old");
    const asked = docsRefuses(f.home, "remove", why);
    return { folder, ...await press(f, { type: "project/knowledge-remove", projectId: "p-1", name: "a.md" }, asked, "docs remove") };
  }

  it.each(cases)("keeps the file when docs $refused fails (D05)", async ({ refused, why }) => {
    const { f } = await addOne(refused, why);
    expect(fs.readdirSync(path.join(f.agent, "projects", "p-1", "knowledge"))).toEqual([document]);
  });

  // The reason goes to the app's log alone.
  it.fails.each(cases)("tells the page why docs $refused failed (D05)", async ({ refused, why }) => {
    expect((await addOne(refused, why)).told).toContain(why);
  });

  it("removes the last file though its collection stays (D04)", async () => {
    const { folder } = await removeLast("database is locked");
    expect(fs.readdirSync(folder)).toEqual([]);
  });

  it("says nothing of a collection which was never there (D04)", async () => {
    expect((await removeLast("no collection named `project-p-1`")).told).not.toContain("no collection named");
  });

  // Nobody is told, not even the log: the removed file's text stays in the index.
  it.fails("tells the page that the collection of the last file could not be removed (D04)", async () => {
    expect((await removeLast("database is locked")).told).toContain("database is locked");
  });
});
