import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import type { BrowserWindow } from "electron";
import { afterEach, expect, it, vi } from "vitest";
import { AdminForwarder } from "./admin-forward";
import { AdminSession } from "./admin-connection";
import { SPEECH_URL } from "./voice";
import { INCOGNITO_MARK } from "./ask";
import { NO_COMMAND_LINE_TOOLS } from "./git";
import type { FromView } from "./api";
import { CompanyLogin } from "./company-login";
import { createMessageHandler } from "./main";
import { Nodes } from "./nodes";
import { PetStatus } from "./pet";
import { Prefs } from "./prefs";
import { Previews } from "./preview";
import { DEFAULT_SHORTCUT } from "./quick";
import { AppServer } from "./server";
import { Tasks } from "./tasks";
import { TerminalMirror } from "./terminal-mirror";
import { WindowSession } from "./window-state";
import { WindowHub } from "./windows";

const desktop = vi.hoisted(() => ({
  home: "",
  execFile: vi.fn(),
  openDialog: vi.fn(),
  saveDialog: vi.fn(),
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
  back: vi.fn(),
  setBounds: vi.fn(),
  setVisible: vi.fn(),
  closePreview: vi.fn(),
}));

vi.mock("electron", () => ({
  app: { isPackaged: false, getPath: () => desktop.home, quit: desktop.quit, relaunch: desktop.relaunch },
  dialog: { showOpenDialog: desktop.openDialog, showSaveDialog: desktop.saveDialog },
  shell: { openExternal: desktop.openExternal, openPath: desktop.openPath, showItemInFolder: desktop.reveal },
  Menu: { buildFromTemplate: () => ({ popup: desktop.popup }) },
  Notification: class {
    static isSupported() { return true; }
    on() {}
    show() { desktop.notify(); }
  },
  nativeTheme: {},
  WebContentsView: class {
    webContents = {
      on() {}, setWebRTCIPHandlingPolicy() {}, setWindowOpenHandler() {}, focus() {},
      isDestroyed: () => false,
      loadURL: desktop.loadUrl,
      reload: desktop.reload,
      close: desktop.closePreview,
      executeJavaScriptInIsolatedWorld: async () => ({ text: "fixture selection" }),
      navigationHistory: { canGoBack: () => true, goBack: desktop.back },
    };
    setBounds = desktop.setBounds;
    setVisible = desktop.setVisible;
  },
  session: { fromPartition: () => ({
    setPermissionRequestHandler() {}, setPermissionCheckHandler() {}, setSpellCheckerEnabled() {},
    webRequest: { onBeforeRequest() {}, onHeadersReceived() {} },
    on() {},
    clearStorageData: desktop.clearStorage,
    clearCache: desktop.clearCache,
  }) },
}));

// Even an accidentally broadened fixture must never start an installed program or connect.
vi.mock("node:child_process", () => {
  const block = () => { throw new Error("unexpected subprocess in IPC fixture"); };
  const methods = { execFile: desktop.execFile, execFileSync: block, exec: block, execSync: block, spawn: block, spawnSync: block };
  return { ...methods, default: methods };
});

const thread = "thread-fixture";
const document = "fixture.txt";
const data = Buffer.from("sample").toString("base64");
const relative = "fixture";
const bounds = { x: 1, y: 2, width: 3, height: 4 };
const site = "https://example.invalid/";
const quick = { on: false, shortcut: DEFAULT_SHORTCUT, registered: false, problem: null };
const terminal = { processId: "terminal-fixture", threadId: thread, cwd: relative, title: "Test", exitCode: null };
const noRagon = "ragon is not installed";
const noAdmin = "ragon-admin is not on PATH";
const absoluteRepo = "a repository is named by its absolute path";
const noFolder = "not a folder";
const disabledPr = "the pull-request tab is off";

function fixture() {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "desktop-router-"));
  const agent = path.join(home, ".ragon");
  const file = path.join(home, document);
  desktop.home = home;
  const ask = path.join(agent, "ask", thread);
  fs.mkdirSync(ask, { recursive: true });
  fs.writeFileSync(file, "sample");
  for (const [key, value] of Object.entries({
    HOME: home, USERPROFILE: home, CODEX_HOME: agent, PATH: home, RAGON_BIN: "", RAGON_ADMIN: "",
    RAGON_INSTALL_DIR: home, LOCALAPPDATA: home, XDG_DATA_HOME: home, XDG_DATA_DIRS: home,
    SQLITE_HOME: "", RAGON_TEST_GIT_REPOS_DELAY_MS: "",
  })) vi.stubEnv(key, value);
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  desktop.execFile.mockImplementation(() => { throw new Error("unexpected executable in IPC fixture"); });
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    expect(url).toBe(SPEECH_URL);
    return new Response(JSON.stringify({ text: " fixture transcript " }));
  }));
  desktop.openDialog.mockResolvedValue({ canceled: true, filePaths: [] });
  desktop.saveDialog.mockResolvedValue({ canceled: true });
  const window = {
    webContents: { id: 1 },
    contentView: { addChildView: vi.fn(), removeChildView: vi.fn() },
    on: vi.fn(),
    isDestroyed: () => false, isFocused: () => false, isMaximized: () => false,
    isFullScreen: () => false, isAlwaysOnTop: () => true,
    show: vi.fn(), minimize: vi.fn(), maximize: vi.fn(), close: vi.fn(),
    setFullScreen: vi.fn(), setAlwaysOnTop: vi.fn(),
  };
  const own = window as unknown as BrowserWindow;
  const server = new AppServer(null, { deliver: vi.fn(), busyChanged: vi.fn() });
  const session = new AdminSession(() => agent, home);
  const adminForwarder = new AdminForwarder(async () => null, async () => {
    throw new Error("unexpected admin transport in IPC fixture");
  });
  const accountIpc = {
    server, session, ragon: () => null, locale: () => "en",
    companyLogin: new CompanyLogin(desktop.openExternal),
  };
  const nodes = new Nodes();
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
  const handle = createMessageHandler({
    accountIpc, adminForwarder, adminSession: session, appWindows: new Map([[1, { win: own, kind: "full", target }]]),
    hub, server, prefs, terminals, previews, openWindow, newWindow, showThread, sendTerminals,
    nodes, tasks: new Tasks(vi.fn()), petStatus: new PetStatus(), syncHost: null,
    session: new WindowSession(path.join(home, "windows.json")),
    offline: async () => {}, paintTheme: vi.fn(), send: vi.fn(),
    sendPet: vi.fn(), sendWindows: vi.fn(), syncNight: vi.fn(), syncPet: vi.fn(), syncQuick: vi.fn(),
    syncRecall: vi.fn(), quickStatus: () => quick, saveWindowState: false,
  });
  return { home, agent, ask, file, nodes, target, window, own, handle, prefs, terminals, openWindow, newWindow, showThread, sendTerminals };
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
const prBase = { root: relative, thread: null };
const worktreeBase = { sourceCwd: relative, root: null };

function stubRagon(home: string, ...replies: Array<[args: string[], stdout: string]>): string {
  const executable = path.join(home, "ragon-fixture");
  fs.writeFileSync(executable, "");
  vi.stubEnv("RAGON_BIN", executable);
  desktop.execFile.mockImplementation((file: string, args: string[], _options, callback) => {
    expect(file).toBe(executable);
    const reply = replies.find(([command]) => JSON.stringify(command) === JSON.stringify(args));
    if (!reply) throw new Error(`no reply for fixture command ${args.join(" ")}`);
    callback(null, reply[1], "");
  });
  return executable;
}

const nodeReply = JSON.stringify({ nodes: [{ name: "fixture-node" }] });
const nodeListArgs = ["node", "list", "--json"];


const cases = {
  "account/state": () => [{}, refusal(noRagon)],
  "account/signIn": () => [{ mode: "signIn", username: "fixture", password: "fixture-only" }, value(expect.objectContaining({ ok: false }))],
  "account/signOut": () => [{}, value(expect.objectContaining({ ok: false }))],
  "account/companyStart": () => [{}, value(expect.objectContaining({ ok: false }))],
  "account/companyCancel": () => [{}, value({ ok: true })],
  "work/start": () => [{}, refusal(noRagon)],
  "work/send": () => [{ message: { id: 1, method: "initialize" } }, refusal("the agent's server is not running")],
  "work/stop": () => [{}, value(null)],
  "work/target": ({ target }) => [{}, value(target)],
  "work/airgapped": () => [{ thread }, value({ level: "off", source: noRagon })],
  "work/advisor-status": () => [{}, value({ state: "unknown", node: null, level: null })],
  "work/advise": () => [{ question: "fixture", cwd: null }, value({ ok: false, reason: noRagon })],
  "work/airgapped-default": () => [{ level: "off" }, refusal(noRagon)],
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
  "node/use": async ({ home, nodes }) => {
    const executable = stubRagon(home, [nodeListArgs, nodeReply], [["node", "use", "fixture-node"], "selected"]);
    await nodes.list(executable);
    return [{ choice: "fixture-node" }, value("selected")];
  },
  "status/text": () => [{ kind: "devices" }, refusal(noRagon)],
  "night/list": () => [{}, value({ tasks: [], reports: [] })],
  "night/report": () => [{ name: "fixture" }, refusal("not a report")],
  "night/add": () => [{ repo: relative, task: "fixture", test: null }, refusal(noRagon)],
  "night/drop": () => [{ repo: relative, id: relative }, refusal(noRagon)],
  "night/status": () => [{}, value({ timer: process.platform === "linux" ? "off" : "unsupported", window: null })],
  "night/every-add": () => [{ repo: relative, task: "fixture", test: null, cadence: "daily", weekday: null }, refusal(noAdmin)],
  "night/every-list": () => [{}, refusal(noAdmin)],
  "night/every-drop": () => [{ id: relative }, refusal(noAdmin)],
  "night/details": () => [{ id: "" }, refusal("not a task")],
  "night/apply": () => [{ cwd: relative, id: relative }, refusal(noRagon)],
  "night/note": () => [{ id: relative }, value(null)],
  "night/archive": () => [{ query: "fixture" }, value({ tasks: [], reports: [] })],
  "night/run": () => [{}, refusal(noAdmin)],
  "automations/request": () => [{ method: "GET", path: "/api/automations" }, value(expect.objectContaining({ automations: [] }))],
  "notify/test": () => [{}, value(null, () => expect(desktop.notify).toHaveBeenCalledOnce())],
  "insights": () => [{}, value(expect.objectContaining({ sessions: 0 }))],
  "personal/read": ({ agent }) => [{}, value({ path: path.join(agent, "AGENTS.md"), text: "" })],
  "personal/write": ({ agent }) => [{ text: "fixture instructions" }, value(null, () => {
    expect(fs.readFileSync(path.join(agent, "AGENTS.md"), "utf8")).toBe("fixture instructions");
  })],
  "recall/index": () => [{}, value({})],
  "recall/write": () => [{ thread, updatedAt: 1, markdown: "fixture" }, refusal("searching earlier questions is off")],
  "recall/prune": () => [{ keep: [thread] }, value(0)],
  "monitor/status": () => [{}, value({ state: "unknown", lines: [] })],
  "voice/transcribe": () => [{ mime: "audio/webm", data }, value({ text: "fixture transcript" })],
  "context-menu": ({ own }) => [{ x: 1, y: 2, editable: false, selection: "" }, value(null, () => {
    expect(desktop.popup).toHaveBeenCalledWith({ window: own, x: 1, y: 2 });
  })],
  "git/repos": () => [{ cwd: relative }, value([])],
  "git/missing": () => [{}, value(process.platform === "darwin" ? NO_COMMAND_LINE_TOOLS : null)],
  "git/status": () => [{ root: relative }, refusal(absoluteRepo)],
  "git/diff": () => [{ root: relative, scope: "unstaged" }, refusal(absoluteRepo)],
  "git/log": () => [{ root: relative }, refusal(absoluteRepo)],
  "git/changes": () => [{ root: relative }, refusal(absoluteRepo)],
  "git/stage": () => [{ root: relative, paths: [document] }, refusal(absoluteRepo)],
  "git/unstage": () => [{ root: relative, paths: [document] }, refusal(absoluteRepo)],
  "git/discard": () => [{ root: relative, paths: [document] }, refusal(absoluteRepo)],
  "git/apply": () => [{ root: relative, patch: "fixture" }, refusal(absoluteRepo)],
  "git/commit": () => [{ root: relative, message: "fixture", all: false }, refusal(absoluteRepo)],
  "git/push": () => [{ ...prBase, force: false }, refusal(absoluteRepo)],
  "git/pull-request": () => [prBase, refusal(absoluteRepo)],
  "git/branches": () => [{ root: relative }, refusal(absoluteRepo)],
  "git/origin": () => [{ dir: relative }, value(null)],
  "open/url": () => [{ url: site, thread }, value(site, () => expect(desktop.openExternal).toHaveBeenCalledWith(site))],
  "worktree/create": () => [{ ...worktreeBase, base: null, withChanges: false }, refusal(noFolder)],
  "worktree/bind": () => [{ checkout: relative, thread }, refusal(absoluteRepo)],
  "worktree/list": () => [worktreeBase, refusal(noFolder)],
  "worktree/remove": () => [{ ...worktreeBase, checkout: relative, snapshot: null }, refusal(noFolder)],
  "worktree/restore": () => [{ ...worktreeBase, snapshot: relative }, refusal(noFolder)],
  "worktree/branch": () => [{ checkout: relative, name: relative }, refusal(absoluteRepo)],
  "worktree/handoff": () => [{ direction: "toLocal", worktree: relative, local: relative, root: null, thread }, refusal("the local checkout is named by its absolute path")],
  "office/preview": ({ home }) => {
    const officeFile = path.join(home, "fixture.odt");
    fs.writeFileSync(officeFile, "");
    return [{ path: officeFile }, value(expect.objectContaining({ unavailable: expect.stringContaining("LibreOffice") }))];
  },
  "env/list": ({ home }) => [{ project: home }, value({ found: [], problems: [] })],
  "env/write": ({ home }) => [{ project: home, environment: { name: "Fixture" } }, value(".ragon/environments/default.toml", () => {
    expect(fs.readFileSync(path.join(home, ".ragon", "environments", "default.toml"), "utf8")).toContain('name = "Fixture"');
  })],
  "task/run": ({ home }) => [{ project: home, cwd: home, file: "missing.toml", action: "setup", thread }, refusal("has no environment missing.toml")],
  "task/stop": () => [{ id: relative }, value(null)],
  "open/terminal": () => [{ dir: relative }, refusal(noFolder)],
  "open/editor": () => [{ dir: relative, editor: null }, refusal(noFolder)],
  "open/folder": ({ home }) => [{ dir: home }, value(null)],
  "open/reveal": ({ file }) => [{ path: file }, value(null, () => expect(desktop.reveal).toHaveBeenCalledWith(file))],
  "editors/list": () => [{}, value(expect.any(Array))],
  "editor/open": () => [{ root: relative, path: document, line: null, editor: null }, refusal("open a file inside a project")],
  "docs/open": ({ home, file }) => {
    const doc = "documents/1";
    stubRagon(home, [["docs", "locate", doc, "--json"], JSON.stringify({ path: file })]);
    return [{ doc }, value(null, () => expect(desktop.openPath).toHaveBeenCalledWith(file))];
  },
  "docs/status": ({ home }) => {
    stubRagon(home, [["docs", "status", "--json"], '{"collections":[]}']);
    return [{}, value({ collections: [] })];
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
    return [{ name: "MEMORY.md", text: "after" }, value(null, () => expect(fs.readFileSync(memory, "utf8")).toBe("after"))];
  },
  "mcpb/pick": () => [{}, value(null, () => expect(desktop.openDialog).toHaveBeenCalledOnce())],
  "mcpb/install": () => [{ token: relative, values: {}, replace: false }, refusal("choose the bundle's file again")],
  "mcpb/remove": () => [{ name: relative }, value(null)],
  "mcpb/list": () => [{}, value([])],
  "folder/check": ({ home }) => [{ dir: home }, value(true)],
  "preview/open": ({ window }) => [{ id: relative, url: site, thread }, value(null, () => {
    expect(window.contentView.addChildView).toHaveBeenCalledOnce();
    expect(desktop.loadUrl).toHaveBeenCalledWith(site);
  })],
  "preview/navigate": () => [{ id: relative, url: site, thread }, value(null)],
  "preview/go": () => [{ id: relative, step: "back" }, value(null)],
  "preview/reload": () => [{ id: relative }, value(null)],
  "preview/place": () => [{ id: relative, bounds, visible: true }, value(null)],
  "preview/pick": () => [{ id: relative }, value(null)],
  "preview/allow-once": () => [{ id: relative, site: "example.invalid" }, value(null)],
  "preview/devtools": () => [{ id: relative }, refusal("turn on Developer mode")],
  "preview/console": () => [{ thread }, value([])],
  "preview/close": () => [{ id: relative }, value(null)],
  "preview/clear": () => [{}, value(null, () => {
    expect(desktop.clearStorage).toHaveBeenCalledOnce();
    expect(desktop.clearCache).toHaveBeenCalledOnce();
  })],
  "file/size": ({ file }) => [{ path: file }, value(6)],
  "prefs/read": ({ prefs }) => {
    prefs.write({ theme: "dark" });
    return [{}, value(expect.objectContaining({ theme: "dark" }))];
  },
  "prefs/write": ({ prefs }) => [{ values: { theme: "dark" } }, value(expect.objectContaining({ theme: "dark" }), () => {
    expect(prefs.read().theme).toBe("dark");
  })],
  "quick/status": () => [{}, value(quick)],
  "pr/list": () => [{ ...prBase, inbox: "open" }, refusal(disabledPr)],
  "pr/view": () => [{ ...prBase, number: 1 }, refusal(disabledPr)],
  "pr/diff": () => [{ ...prBase, number: 1 }, refusal(disabledPr)],
  "pr/review": () => [{ ...prBase, number: 1, verdict: "comment", body: "fixture" }, refusal(disabledPr)],
  "pr/activity": () => [{ ...prBase, number: 1 }, refusal(disabledPr)],
  "pr/create": () => [{ ...prBase, draft: { title: "Fixture", body: "", base: null, draft: true } }, refusal(disabledPr)],
  "pr/status": () => [{ root: relative }, value("The pull-request tab is off.")],
  "board/read": () => [{ sqliteHome: null }, value([])],
  "dialog/open-image": () => [{}, value(null, () => expect(desktop.openDialog).toHaveBeenCalledOnce())],
  "dialog/open-folder": ({ home }) => {
    desktop.openDialog.mockResolvedValue({ canceled: false, filePaths: [home] });
    return [{}, value(home)];
  },
  "dialog/save-text": ({ file }) => {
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
} satisfies Cases;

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

it("routes Admin messages through the real forwarder without contacting a node", async () => {
  const { handle, own } = fixture();
  await expect(handle({ type: "admin/nodes" } as unknown as FromView, own)).rejects.toThrow("Admin mode is not connected");
});

it("keeps the opened preview wired to navigation, placement, selection and close", async () => {
  const { handle, own, window } = fixture();
  await handle({ type: "preview/open", id: relative, url: site, thread }, own);
  const next = new URL("next", site).href;
  await handle({ type: "preview/navigate", id: relative, url: next, thread }, own);
  expect(desktop.loadUrl).toHaveBeenLastCalledWith(next);
  await handle({ type: "preview/go", id: relative, step: "back" }, own);
  expect(desktop.back).toHaveBeenCalledOnce();
  await handle({ type: "preview/reload", id: relative }, own);
  await handle({ type: "preview/allow-once", id: relative, site: "example.invalid" }, own);
  expect(desktop.reload).toHaveBeenCalledTimes(2);
  await handle({ type: "preview/place", id: relative, bounds, visible: true }, own);
  expect(desktop.setBounds).toHaveBeenCalledWith(bounds);
  expect(desktop.setVisible).toHaveBeenLastCalledWith(true);
  await expect(handle({ type: "preview/pick", id: relative }, own)).resolves.toEqual({ text: "fixture selection" });
  await handle({ type: "preview/close", id: relative }, own);
  expect(window.contentView.removeChildView).toHaveBeenCalledOnce();
  expect(desktop.closePreview).toHaveBeenCalledOnce();
});
