import fs, { readFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { runInNewContext } from "node:vm";
import { afterEach, beforeEach, describe, expect, onTestFinished, test, vi } from "vitest";
import {
  BAD_DRIVES, BAD_NAMES, FOLDERS, GOOD_NAMES, leaningPaths, PARTS, startingPaths, threadFolders, UNCLEAR_FOLDERS, WINDOWS_PATHS, type Folder,
} from "../test/support/path-forms";
import { RpcClient } from "../../../desktop/ui/src/rpc";
import { shownChanges } from "../../../desktop/shared/shown-changes";
import { linksAllowed } from "../../../desktop/electron/src/symlink-support";
import { writeWorkAttachment } from "../../../desktop/electron/src/attachments";
import { NAME_TAKEN, UNREACHABLE, WRONG_CREDENTIALS } from "../../../desktop/shared/login";
import { env as vscodeEnv, FakeWebview, FakeWebviewView, registered, reset, TextEditor, Uri, window, window as editorWindow, workspace } from "../test/mocks/vscode";
import { ACCEPT_DIFF_COMMAND, DECLINE_DIFF_COMMAND } from "./approvals";
import { BEFORE_SCHEME, diffPathKey, OPEN_DIFF_COMMAND, PROPOSED_SCHEME, UNDO_TURN_COMMAND, type DiffSystem } from "./diff";
import type { Watch } from "./account";
import {
  ACCOUNT_UPDATED_FRAME,
  activate,
  deactivate,
  OPEN_TAB_COMMAND,
  TAB_VIEW_TYPE,
  VIEW_ID,
  type ExtensionOptions,
} from "./extension";
import { INSTALL_COMMAND } from "./container";
import { HOST_ID_PREFIX } from "./node";
import { ContextSocket } from "./ipc";
import { canLinkFiles } from "../test/support/can-link-files";
import { fillText, STRINGS, stringsFor } from "./strings";
import { contentSecurityPolicy } from "./webview";

const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const preloadSource = readFileSync(new URL("../media/preload.js", import.meta.url), "utf8");
const subscriptions: { dispose(): void }[] = [];
const context = { extensionUri: new Uri("/ext"), subscriptions } as never;
/** The shared cases (ragon-rs/web/vectors); the copy stands in on a line that does not have them yet. */
const SHARED_CASES = new URL("../../../ragon-rs/web/vectors/approval-scope.json", import.meta.url);
const APPROVAL_CASES = JSON.parse(readFileSync(
  fs.existsSync(SHARED_CASES) ? SHARED_CASES : new URL("../test/vectors/approval-scope.json", import.meta.url), "utf8")).cases as unknown[];
const SENTINEL = "s3ntinel-ide-PW-91a4";

const SIGNED_OUT = {
  lang: "en",
  text: { SignInTitle: "Sign in to {0}" },
  reachable: true,
  accounts: true,
  setup: false,
  local: true,
  passwordLogin: true,
  node: "box",
  primary: "box",
  company: false,
  signedIn: false,
  user: null,
  role: null,
  apiKey: false,
  error: null,
  replaced: null,
  firstTrust: null,
};

const SIGNED_IN_ADA = {
  ...SIGNED_OUT,
  signedIn: true,
  user: "ada",
  role: "admin",
};

beforeEach(() => {
  reset();
  subscriptions.length = 0;
});

afterEach(() => {
  deactivate();
  vi.useRealTimers();
});

test("the manifest names the extension and its floor", () => {
  expect(manifest.name).toBe("ragon");
  expect(manifest.publisher).toBe("dreamference");
  expect(manifest.displayName).toBe("Ragon");
  expect(manifest.engines.vscode).toBe("^1.96.0");
  expect(manifest.extensionKind).toEqual(["workspace"]);
  expect(Object.keys(manifest.dependencies ?? {})).toEqual([]);
});

test("the manifest declares the view and the command that activation registers", () => {
  const views = Object.values(manifest.contributes.views).flat() as { id: string; type: string }[];
  expect(views).toEqual([expect.objectContaining({ id: VIEW_ID, type: "webview" })]);
  expect(manifest.contributes.commands.map((c: { command: string }) => c.command)).toEqual([
    OPEN_TAB_COMMAND, "ragon.addFileToThread", "ragon.addSelection",
    OPEN_DIFF_COMMAND, UNDO_TURN_COMMAND, ACCEPT_DIFF_COMMAND, DECLINE_DIFF_COMMAND,
  ]);
  expect(manifest.contributes.menus.commandPalette).toEqual([
    { command: OPEN_DIFF_COMMAND, when: "ragon.nativeDiffs" },
    { command: UNDO_TURN_COMMAND, when: "ragon.nativeDiffs" },
    { command: ACCEPT_DIFF_COMMAND, when: "ragon.nativeDiffs && ragon.activeDiffAcceptable" },
    { command: DECLINE_DIFF_COMMAND, when: "ragon.nativeDiffs && ragon.approvalPending" },
  ]);
  expect(manifest.contributes.menus["editor/title"].map((c: { command: string }) => c.command)).toEqual([
    ACCEPT_DIFF_COMMAND, DECLINE_DIFF_COMMAND,
  ]);
  expect(manifest.contributes.menus["editor/title"].map((c: { when: string }) => c.when)).toEqual([
    "resource in ragon.acceptableDiffs || ragon.multiDiffAcceptable && resourceScheme == multi-diff-editor",
    "ragon.approvalPending && resourceScheme =~ /^(ragon-proposed|multi-diff-editor)$/",
  ]);
});

test("activation registers the panel view and the editor-tab command", () => {
  activate(context, { env: {} });
  expect(registered.views.map((v) => v.id)).toEqual([VIEW_ID]);
  expect([...registered.commands.keys()]).toEqual(["ragon.addFileToThread", "ragon.addSelection", OPEN_TAB_COMMAND]);
  expect(subscriptions).toHaveLength(4);
  expect(() => deactivate()).not.toThrow();
});

test("new editor threads start in the active file's workspace folder (#6076)", async () => {
  const { options } = createHarness();
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-workspace-"));
  const first = Uri.file(path.join(root, "first"));
  const second = Uri.file(path.join(root, "second"));
  fs.mkdirSync(first.fsPath);
  fs.mkdirSync(second.fsPath);
  registered.workspaceFolders = [{ uri: first }, { uri: second }];
  const editor = new TextEditor(Uri.joinPath(second, "edit.txt"), "fixture");
  const active = vi.spyOn(window, "activeTextEditor", "get").mockReturnValue(editor);
  const owning = vi.spyOn(workspace, "getWorkspaceFolder").mockReturnValue({ uri: second });
  const socket = vi.spyOn(ContextSocket.prototype, "start").mockResolvedValue();
  try {
    activate(context, { ...options, workspaceFolder: undefined });
    registered.commands.get(OPEN_TAB_COMMAND)!();
    const { bridge } = connectPreload(registered.panels[0].webview);
    expect(await bridge.sendMessageFromView({ type: "work/target" })).toEqual({ cwd: second.fsPath, thread: null });
    expect(owning).toHaveBeenCalledWith(editor.document.uri);
  } finally {
    for (const sub of subscriptions) sub.dispose();
    active.mockRestore();
    owning.mockRestore();
    socket.mockRestore();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("the side-bar view and the editor tab get the same page, with scripts only from media/", () => {
  activate(context, { env: {}, dirExists: () => false });
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  registered.commands.get(OPEN_TAB_COMMAND)!();
  expect(registered.panels).toHaveLength(1);
  expect(registered.panels[0].viewType).toBe(TAB_VIEW_TYPE);
  expect(registered.panels[0].webview.html).toBe(view.webview.html);
  expect(view.webview.html).toContain('<script src="vscode-resource:/ext/media/main.js">');
  expect(view.webview.options).toEqual({
    enableScripts: true,
    localResourceRoots: [expect.objectContaining({ path: "/ext/media" })],
  });
});

test("the CSP is default-src 'none' with no connect-src and only the resource scheme for assets", () => {
  const csp = contentSecurityPolicy("vscode-resource:");
  expect(csp).toContain("default-src 'none'");
  expect(csp).not.toContain("connect-src");
  for (const directive of ["script-src", "style-src", "font-src", "img-src"]) {
    expect(csp).toContain(`${directive} vscode-resource:`);
  }
  expect(csp).not.toMatch(/unsafe|https?:|\*/);
});

test("the page loads the bridge, then the panel, and has no inline script or handler", () => {
  activate(context, { env: {}, dirExists: () => false });
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  expect(view.webview.html).not.toMatch(/<script>|\son\w+=/);
  expect([...view.webview.html.matchAll(/<script\b[^>]*>/g)].map(([tag]) => tag)).toEqual([
    '<script src="vscode-resource:/ext/media/preload.js">',
    '<script src="vscode-resource:/ext/media/main.js">',
  ]);
});

test("the panel's preferences are kept in the editor's global state, for every panel", async () => {
  const kept = new Map<string, unknown>();
  const globalState = { get: (key: string) => kept.get(key), update: async (key: string, value: unknown) => void kept.set(key, value) };
  activate({ ...(context as object), globalState } as never, { env: {}, dirExists: () => false });
  const open = () => {
    const view = { webview: new FakeWebview() };
    (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
    return view.webview;
  };
  const first = open();
  first.receive({ ragonRequest: 1, message: { type: "prefs/read" } });
  first.receive({ ragonRequest: 2, message: { type: "prefs/write", values: { fontScale: 1.1 } } });
  await vi.waitFor(() => expect(first.posted).toContainEqual({ ragonReply: 2, result: { fontScale: 1.1 } }));
  expect(first.posted).toContainEqual({ ragonReply: 1, result: {} });
  first.receive({ ragonRequest: 3, message: { type: "prefs/write", values: { sidebarHidden: true } } });
  await vi.waitFor(() => expect(first.posted).toContainEqual({ ragonReply: 3, result: { fontScale: 1.1, sidebarHidden: true } }));
  first.receive({ ragonRequest: 4, message: { type: "prefs/write", values: [] } });
  await vi.waitFor(() => expect(first.posted).toContainEqual({ ragonReply: 4, error: expect.stringMatching(/changed values/) }));
  const second = open();
  second.receive({ ragonRequest: 1, message: { type: "prefs/read" } });
  await vi.waitFor(() => expect(second.posted).toContainEqual({ ragonReply: 1, result: { fontScale: 1.1, sidebarHidden: true } }));
});

const nls = JSON.parse(readFileSync(new URL("../package.nls.json", import.meta.url), "utf8"));
const lookup = (text: string) => nls[text.replace(/^%|%$/g, "")];

test("the manifest's titles are the strings module's, through package.nls.json", () => {
  expect(lookup(manifest.contributes.viewsContainers.activitybar[0].title)).toBe(STRINGS.viewContainerTitle);
  expect(lookup((Object.values(manifest.contributes.views).flat()[0] as { name: string }).name)).toBe(STRINGS.panelTitle);
  expect(lookup(manifest.contributes.commands[0].title)).toBe(STRINGS.openInTabTitle);
  expect(manifest.displayName).toBe(STRINGS.panelTitle);
});

test("the editor tab, the page and the panel's refusals follow the editor's language", async () => {
  registered.language = "de";
  activate(context);
  (registered.commands.get(OPEN_TAB_COMMAND) as () => void)();
  expect(registered.panels[0].title).toBe(STRINGS.tabTitle);
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  expect(view.webview.html).toContain('<html lang="de">');
  expect(view.webview.html).toContain("Ragon wird geladen.");
  registered.language = "ar";
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  expect(view.webview.html).toContain('<html lang="ar" dir="rtl">');
  view.webview.receive({ ragonRequest: 1, message: { type: "made/up" } });
  await vi.waitFor(() => expect(view.webview.posted).toContainEqual({ ragonReply: 1, error: stringsFor("ar").unsupportedMessage.replace("{type}", "made/up") }));
});

test("bug #5766: the English panel has English direction in an Arabic editor", () => {
  registered.language = "ar";
  activate(context);
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  expect(view.webview.html).toContain('<html lang="ar" dir="rtl">');
  expect(view.webview.html).toContain('<div id="root" lang="en" dir="ltr">');
  expect(view.webview.html).toContain(`<div lang="ar" dir="rtl">${stringsFor("ar").emptyBundle}</div>`);
});

test("the host's missing-executable refusals follow the editor's language on every route", async () => {
  registered.language = "de";
  activate(context, { env: {}, platform: "linux", executableSetting: () => "/gone/ragon" });
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  const text = `${stringsFor("de").executableNotRunnable}: /gone/ragon`;
  view.webview.receive({ ragonRequest: 1, message: { type: "work/start" } });
  view.webview.receive({ ragonRequest: 2, message: { type: "work/airgapped" } });
  view.webview.receive({ ragonRequest: 3, message: { type: "work/airgapped-default", level: "on" } });
  await vi.waitFor(() => expect(view.webview.posted).toHaveLength(3));
  expect(view.webview.posted).toEqual(
    expect.arrayContaining([
      { ragonReply: 1, error: text },
      { ragonReply: 2, result: { level: "off", source: text } },
      { ragonReply: 3, error: text },
    ]),
  );
});

test.skipIf(process.platform === "win32")("the panel lists the clusters on the network with the launcher's own words, another one marked", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-list-"));
  try {
    const ragon = path.join(dir, "ragon");
    const calls = path.join(dir, "calls");
    const list = { thisMachine: "client", nodes: [{ name: "beta", id: "b", choice: "beta", inUse: false, otherCluster: true, state: "ready", version: "0.9.12", coding: true }] };
    fs.writeFileSync(ragon, `#!/bin/sh\nprintf '%s\\n' "$*" >> '${calls}'\ncat <<'JSON'\n${JSON.stringify(list)}\nJSON\n`, { mode: 0o755 });
    activate(context, { env: {}, platform: process.platform, executableSetting: () => ragon });
    const view = openSidebarView();
    view.webview.receive({ ragonRequest: 1, message: { type: "node/list" } });
    await vi.waitFor(() => expect(view.webview.posted).toHaveLength(1), { timeout: 5000 });
    expect(view.webview.posted[0]).toMatchObject({ ragonReply: 1, result: { nodes: [{ name: "beta", choice: "beta", otherCluster: true, inUse: false }] } });
    expect(fs.readFileSync(calls, "utf8").trim().split("\n")).toEqual(["node list --json"]);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

/** Connects the real `media/preload.js` bridge inside a VM context to a `FakeWebview`. */
function connectPreload(webview: FakeWebview) {
  const events: unknown[] = [];
  type PageEvent = { data?: unknown; target?: { id: string } };
  const listeners = new Map<string, (event: PageEvent) => void>();
  const windowObj: Record<string, unknown> = {
    addEventListener: (name: string, listener: (event: PageEvent) => void) => {
      listeners.set(name, listener);
    },
  };
  let seen = webview.posted.length;
  const origPost = webview.postMessage.bind(webview);
  webview.postMessage = (data: unknown) => {
    const p = origPost(data);
    while (seen < webview.posted.length) {
      const next = webview.posted[seen++];
      if (next && typeof next === "object" && "channel" in (next as Record<string, unknown>)) {
        events.push(next);
      }
      listeners.get("message")?.({ data: next });
    }
    return p;
  };
  runInNewContext(preloadSource, {
    window: windowObj,
    acquireVsCodeApi: () => ({ postMessage: (msg: unknown) => webview.receive(msg) }),
  });
  const bridge = windowObj.electronBridge as { sendMessageFromView(msg: unknown): Promise<unknown> };
  const click = (id: string) => listeners.get("click")?.({ target: { id } });
  return { bridge, events, click };
}

interface StandInChild {
  written: Record<string, unknown>[];
  stopped: () => number;
  running: () => boolean;
  emit: (payload: unknown) => void;
  exit: (code: number | null) => void;
}

/** Counts the watches and passes on a change only when the test names it. */
function countedWatch() {
  const open = new Set<(name: string | null) => void>();
  let created = 0;
  const watch: Watch = (_folder, listener) => {
    created += 1;
    open.add(listener);
    return { close: () => void open.delete(listener) };
  };
  return {
    watch,
    open: () => open.size,
    created: () => created,
    fire: (name: string) => [...open].forEach((listener) => listener(name)),
  };
}

function createHarness(overrides: {
  codexHome?: string;
  homeExists?: () => boolean;
  status?: () => unknown;
  onChildWrite?: (child: StandInChild, frame: Record<string, unknown>) => void;
  ragonPath?: string | null;
} = {}) {
  const children: StandInChild[] = [];
  const runs: { ragon: string; args: string[]; env: NodeJS.ProcessEnv }[] = [];
  const watches: { folder: string; fire: (name: string | null) => void; closed: () => number }[] = [];
  const home = overrides.codexHome ?? "/tmp/ragon-ide-test-home";
  let exists = overrides.homeExists ? overrides.homeExists() : true;

  const watch: Watch = (folder, listener) => {
    let closedCount = 0;
    const entry = {
      folder,
      fire: (name: string | null) => {
        if (closedCount === 0) listener(name);
      },
      closed: () => closedCount,
    };
    watches.push(entry);
    return {
      close() {
        closedCount += 1;
      },
    };
  };

  const options: ExtensionOptions = {
    env: home ? { CODEX_HOME: home, PATH: "/usr/bin" } : { PATH: "/usr/bin" },
    locale: () => "fr",
    workspaceFolder: () => "/work/project",
    findRagon: () =>
      overrides.ragonPath === null
        ? null
        : { path: overrides.ragonPath ?? "/opt/ragon/bin/ragon", via: "path" },
    dirExists: () => (overrides.homeExists ? overrides.homeExists() : exists),
    watch,
    authSettleMs: 25,
    airgappedOn: async () => false,
    run: async (ragon, args, env) => {
      runs.push({ ragon, args, env });
      return `${JSON.stringify(overrides.status ? overrides.status() : SIGNED_OUT)}\n`;
    },
    spawnServer: (_found, events) => {
      let isRunning = false;
      let stops = 0;
      const written: Record<string, unknown>[] = [];
      const handle: StandInChild = {
        written,
        stopped: () => stops,
        running: () => isRunning,
        emit: (payload) => events.line(typeof payload === "string" ? payload : JSON.stringify(payload)),
        exit: (code) => {
          isRunning = false;
          events.exit(code);
        },
      };
      children.push(handle);
      return {
        get running() {
          return isRunning;
        },
        start() {
          isRunning = true;
        },
        write(message: unknown) {
          if (!isRunning) return false;
          const record = message as Record<string, unknown>;
          written.push(record);
          overrides.onChildWrite?.(handle, record);
          return true;
        },
        stop() {
          if (!isRunning) return;
          isRunning = false;
          stops += 1;
          events.exit(null);
        },
      };
    },
  };

  return {
    options,
    children,
    runs,
    watches,
    setHomeExists: (next: boolean) => {
      exists = next;
    },
  };
}

function openSidebarView(): FakeWebviewView {
  const view = new FakeWebviewView();
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  return view;
}

test("a missing workspace directory is omitted when starting the panel (#6073)", async () => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-start-panel-"));
  onTestFinished(() => fs.rmSync(temp, { recursive: true, force: true }));
  registered.workspaceFolders = [{ uri: Uri.file(path.join(temp, "missing")) }];
  const harness = createHarness({ codexHome: temp });
  const spawnServer = vi.fn(harness.options.spawnServer!);
  activate(context, { ...harness.options, workspaceFolder: undefined, spawnServer });

  const { bridge } = connectPreload(openSidebarView().webview);
  await expect(bridge.sendMessageFromView({ type: "work/start" })).resolves.toMatchObject({ started: true });
  expect(spawnServer).toHaveBeenCalledOnce();
  expect(spawnServer.mock.calls[0][2]?.cwd).toBeUndefined();
});

test("the panel shows and attaches only selected editor context", async () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-editor-context-"));
  const file = Uri.file(path.join(root, "example.txt"));
  const selection = { start: { line: 0, character: 0 }, end: { line: 0, character: 7 } };
  const relative = vi.spyOn(workspace, "asRelativePath").mockReturnValue("example.txt");
  onTestFinished(() => { relative.mockRestore(); fs.rmSync(root, { recursive: true, force: true }); });
  const setup = createHarness();
  activate(context, { ...setup.options, workspaceFolder: () => root });
  registered.workspaceFolders = [{ uri: Uri.file(root) }];
  registered.contextEditor = {
    document: {
      uri: file,
      getText: (range) => range ? "include" : "include and leave this out",
      offsetAt: (position) => position.character,
    },
    selection,
    selections: [selection],
  };

  const { bridge } = connectPreload(openSidebarView().webview);
  const request = (extra = {}) => bridge.sendMessageFromView({ type: "work/editor-context", cwd: root, ...extra });
  expect(await request()).toMatchObject({ activeFile: "example.txt", selectionLines: 1, openTabs: 0 });
  for (const command of ["ragon.addFileToThread", "ragon.addSelection"]) {
    expect(manifest.contributes.commands).toContainEqual(expect.objectContaining({ command }));
    expect(registered.commands.has(command)).toBe(true);
    await registered.commands.get(command)!();
  }
  const attached = await request({ cwd: root, text: "Read this", enabled: true });
  expect(attached).toMatchObject({
    text: expect.stringContaining("## Active selection of the file:\ninclude"),
    file: { name: "example.txt", path: file.fsPath },
  });
  expect(attached).not.toEqual(expect.objectContaining({ text: expect.stringContaining("leave this out") }));
  expect(await request({ cwd: root, text: "Read this", enabled: false })).toMatchObject({ text: "Read this", file: null });
});

test("the editor context follows a turn into the second workspace folder and stays with its folder (#6076)", async () => {
  const temp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-context-folders-")));
  const [first, second] = ["first", "second"].map((name) => path.join(temp, name));
  const nested = path.join(second, "nested");
  for (const folder of [first, nested]) fs.mkdirSync(folder, { recursive: true });
  // The editor assigns a file to the innermost open folder.
  const owning = vi.spyOn(workspace, "getWorkspaceFolder").mockImplementation((file) => registered.workspaceFolders
    ?.filter(({ uri }) => file.fsPath.startsWith(uri.fsPath + path.sep)).sort((a, b) => b.uri.fsPath.length - a.uri.fsPath.length)[0]);
  onTestFinished(() => { owning.mockRestore(); fs.rmSync(temp, { recursive: true, force: true }); });
  registered.workspaceFolders = [first, second, nested].map((folder) => ({ uri: Uri.file(folder) }));
  const show = (file: string, text: string) => {
    const selection = { start: { line: 0, character: 0 }, end: { line: 0, character: text.length } };
    registered.contextEditor = {
      document: { uri: Uri.file(file), getText: () => text, offsetAt: (position) => position.character },
      selection,
      selections: [selection],
    };
  };
  show(path.join(first, "one.txt"), "text of the first");
  activate(context, { ...createHarness().options, workspaceFolder: undefined });
  const { bridge } = connectPreload(openSidebarView().webview);
  type Input = { text: string; file: { path: string } | null; revision: number | null };
  const chip = (cwd: string) => bridge.sendMessageFromView({ type: "work/editor-context", cwd });
  const input = (cwd: string) => bridge.sendMessageFromView({ type: "work/editor-context", cwd, text: "Read this", enabled: true }) as Promise<Input>;
  expect((await input(first)).text).toContain("text of the first");

  // The window stays attached to the first folder; the thread shown now works in the second.
  const two = path.join(second, "two.txt");
  show(two, "text of the second");
  expect(await chip(second)).toMatchObject({ activeFile: two, selectionLines: 1 });
  expect((await input(second)).text).toContain("text of the second");

  // A resumed terminal thread names its working directory inside the second folder.
  const resumedCwd = path.join(second, "project");
  fs.mkdirSync(resumedCwd);
  expect(await chip(resumedCwd)).toMatchObject({ activeFile: two, selectionLines: 1 });
  expect((await input(resumedCwd)).text).toContain("text of the second");
  for (const other of [first, nested, temp, path.join(temp, "elsewhere"), ""]) {
    expect(await chip(other)).toBeNull();
    expect(await input(other)).toEqual({ text: "Read this", file: null, revision: null });
  }

  // What the user adds belongs to the folder of the thread on screen, and to no thread of another one.
  await chip(nested);
  const inner = path.join(nested, "inner.txt");
  show(inner, "text of the nested");
  for (const command of ["ragon.addFileToThread", "ragon.addSelection"]) await registered.commands.get(command)!();
  registered.contextEditor = undefined;
  for (const other of [second, first]) expect(await input(other)).toEqual({ text: "Read this", file: null, revision: null });
  const added = await input(nested);
  expect(added).toMatchObject({ text: expect.stringContaining("text of the nested"), file: { path: inner }, revision: expect.any(Number) });
  await bridge.sendMessageFromView({ type: "work/editor-context", used: added.revision });
  expect(await input(nested)).toEqual({ text: "Read this", file: null, revision: null });
});

describe("I8-W: panel account router in extension.ts", () => {
  test("routes account/state, account/signIn (incl. -32001/-32002/-32003) and account/signOut through AccountGate and the window's AppServer Requester", async () => {
    let nextCode: number | null = null;
    const harness = createHarness({
      onChildWrite: (child, frame) => {
        if (frame.method === "account/ragon/signIn") {
          const params = frame.params as { mode: string; username: string; password: string };
          if (nextCode !== null) {
            child.emit({ id: frame.id, error: { code: nextCode, message: `err:${nextCode}` } });
          } else {
            child.emit({
              id: frame.id,
              result: { type: "ragon", username: params.username.trim(), role: "admin", mustChangePassword: false },
            });
          }
        } else if (frame.method === "account/logout") {
          child.emit({ id: frame.id, result: {} });
        }
      },
    });

    activate(context, harness.options);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);

    // 1. account/state runs `ragon login status --json` with the editor locale and returns AccountState.
    const state = await bridge.sendMessageFromView({ type: "account/state" });
    expect(state).toEqual(SIGNED_OUT);
    expect(harness.runs.map((r) => r.args)).toEqual([["login", "status", "--json"]]);

    // 2. Start the window's AppServer child and run signIn through it as Requester.
    const started = (await bridge.sendMessageFromView({ type: "work/start" })) as { started: boolean };
    expect(started.started).toBe(true);
    expect(harness.children).toHaveLength(1);

    for (const code of [WRONG_CREDENTIALS, NAME_TAKEN, UNREACHABLE]) {
      nextCode = code;
      const failed = await bridge.sendMessageFromView({
        type: "account/signIn",
        mode: code === NAME_TAKEN ? "create" : "signIn",
        username: "ada",
        password: SENTINEL,
      });
      expect(failed).toEqual({ ok: false, code, message: `err:${code}` });
    }

    nextCode = null;
    const signedIn = await bridge.sendMessageFromView({
      type: "account/signIn",
      mode: "signIn",
      username: " ada ",
      password: SENTINEL,
    });
    expect(signedIn).toEqual({ ok: true, username: "ada", role: "admin", mustChangePassword: false });

    // Host-owned request responses never leak as work://message events to the webview.
    expect(events).toEqual([]);
    const signInCall = harness.children[0].written.at(-1)!;
    expect(String(signInCall.id).startsWith(HOST_ID_PREFIX)).toBe(true);
    expect(signInCall.method).toBe("account/ragon/signIn");
    expect(signInCall.params).toEqual({ mode: "signIn", username: " ada ", password: SENTINEL });

    // 3. Malformed desktopAccount payloads are refused before touching the child, without echoing secrets.
    const childCountBefore = harness.children[0].written.length;
    await expect(
      bridge.sendMessageFromView({
        type: "account/signIn",
        mode: "oauth",
        username: "ada",
        password: SENTINEL,
      }),
    ).rejects.toThrow();
    expect(harness.children[0].written).toHaveLength(childCountBefore);
    for (const frame of view.webview.posted) {
      expect(JSON.stringify(frame).includes(SENTINEL)).toBe(false);
    }

    // 4. account/signOut uses the running child's account/logout, then falls back to `ragon logout` once stopped.
    expect(await bridge.sendMessageFromView({ type: "account/signOut" })).toEqual({ ok: true, message: null });
    expect(harness.children[0].written.at(-1)?.method).toBe("account/logout");
    await bridge.sendMessageFromView({ type: "work/stop" });
    expect(await bridge.sendMessageFromView({ type: "account/signOut" })).toEqual({ ok: true, message: null });
    expect(harness.runs.at(-1)?.args).toEqual(["logout"]);
  });

  test("routes non-account frames through PolicyFilter to the window's child and refuses vendor sign-in", async () => {
    const harness = createHarness({
      onChildWrite: (child, frame) => {
        if (frame.method === "thread/list") {
          child.emit({ id: frame.id, result: { data: [], nextCursor: null } });
        }
      },
    });

    activate(context, harness.options);
    const view = openSidebarView();
    registered.commands.get(OPEN_TAB_COMMAND)!();
    const tab = registered.panels[0];

    const viewConn = connectPreload(view.webview);
    const tabConn = connectPreload(tab.webview);

    await viewConn.bridge.sendMessageFromView({ type: "work/start" });
    await tabConn.bridge.sendMessageFromView({ type: "work/start" });
    expect(harness.children).toHaveLength(2);

    // Allowed protocol request through work/send reaches only that window's child, stripped of jsonrpc/dropped fields.
    await viewConn.bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 7, method: "thread/list", params: { limit: 10 } },
    });
    expect(harness.children[0].written).toEqual([{ id: 7, method: "thread/list", params: { limit: 10 } }]);
    expect(harness.children[1].written).toEqual([]);
    expect(viewConn.events).toEqual([
      { channel: "work://message", payload: { id: 7, result: { data: [], nextCursor: null } } },
    ]);

    // Vendor login (`account/login/start`), direct `account/ragon/signIn`, and `fs/writeFile` stay refused on every path.
    for (const forbidden of [
      { type: "account/login/start" },
      { type: "work/send", message: { id: 1, method: "account/login/start", params: { type: "chatgpt" } } },
      { id: 2, method: "account/login/start", params: { type: "chatgpt" } },
      {
        type: "work/send",
        message: { id: 3, method: "account/ragon/signIn", params: { mode: "signIn", username: "a", password: SENTINEL } },
      },
      { type: "work/send", message: { id: 4, method: "fs/writeFile", params: { path: "/etc/passwd", content: "" } } },
      { type: "work/send", message: { id: `${HOST_ID_PREFIX}forged`, method: "thread/list", params: {} } },
    ]) {
      await expect(viewConn.bridge.sendMessageFromView(forbidden)).rejects.toThrow();
    }
    expect(harness.children[0].written).toHaveLength(1);
    for (const frame of view.webview.posted) {
      expect(JSON.stringify(frame).includes(SENTINEL)).toBe(false);
    }

    // Pending server approval requests are tracked per window: tab cannot answer sidebar's server request.
    harness.children[0].emit({ id: 99, method: "item/commandExecution/requestApproval", params: { command: "ls" } });
    const { payload: asked } = view.webview.posted.at(-1) as { payload: object };
    await expect(
      tabConn.bridge.sendMessageFromView({ type: "work/send", message: { id: 99, result: { decision: "accept" } } }),
    ).rejects.toThrow();
    await expect(
      viewConn.bridge.sendMessageFromView({ type: "work/send", message: { id: 99, result: { decision: "accept" }, seen: asked } }),
    ).resolves.toBeNull();
  });
});

describe("I8-W: per-window watchAuth lifecycle and dispose cleanup", () => {
  test("waits until CODEX_HOME exists, starts once without duplicates, posts account/updated on external sign-out, and closes on dispose", async () => {
    vi.useFakeTimers();
    let homeCreated = false;
    let status: unknown = SIGNED_IN_ADA;
    const harness = createHarness({
      codexHome: "/tmp/deferred-codex-home",
      homeExists: () => homeCreated,
      status: () => status,
      onChildWrite: (child, frame) => {
        if (frame.method === "account/ragon/signIn") {
          homeCreated = true;
          child.emit({
            id: frame.id,
            result: { type: "ragon", username: "ada", role: "admin", mustChangePassword: false },
          });
        } else if (frame.method === "account/logout") {
          child.emit({ id: frame.id, result: {} });
        }
      },
    });

    activate(context, harness.options);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);

    // CODEX_HOME does not exist yet at panel open: zero watchers started.
    expect(harness.watches).toHaveLength(0);

    await bridge.sendMessageFromView({ type: "work/start" });
    expect(harness.watches).toHaveLength(0);

    // Sign-in creates CODEX_HOME -> watchAuth starts once, and further calls never create duplicates.
    await bridge.sendMessageFromView({
      type: "account/signIn",
      mode: "signIn",
      username: "ada",
      password: "pw",
    });
    expect(harness.watches).toHaveLength(1);
    expect(harness.watches[0].folder).toBe("/tmp/deferred-codex-home");

    await bridge.sendMessageFromView({ type: "account/state" });
    await bridge.sendMessageFromView({ type: "work/start" });
    expect(harness.watches).toHaveLength(1);

    // External sign-out rewrites auth.json -> child receives account/logout and webview receives account/updated.
    status = SIGNED_OUT;
    harness.watches[0].fire("auth.json");
    await vi.advanceTimersByTimeAsync(50);

    expect(harness.children[0].written.map((m) => m.method)).toEqual(["account/ragon/signIn", "account/logout"]);
    expect(events).toEqual([ACCOUNT_UPDATED_FRAME]);

    // Disposing the view closes its watcher and stops its child; late auth.json events do nothing.
    view.dispose();
    expect(harness.watches[0].closed()).toBe(1);
    expect(harness.children[0].running()).toBe(false);

    harness.watches[0].fire("auth.json");
    await vi.advanceTimersByTimeAsync(50);
    expect(events).toHaveLength(1);
  });

  test("a sign-in watch that could not start, or that broke, is started again and what it missed is read", async () => {
    vi.useFakeTimers();
    let status: unknown = SIGNED_IN_ADA;
    const harness = createHarness({
      status: () => status,
      onChildWrite: (child, frame) => {
        if (frame.method === "account/logout") child.emit({ id: frame.id, result: {} });
      },
    });
    const working = harness.options.watch!;
    let tries = 0;
    let refused = true;
    let broke: (() => void) | undefined;
    // What fs.watch does while other programs hold every watch of the user.
    harness.options.watch = (folder, listener, lost?: () => void) => {
      tries += 1;
      if (refused) throw Object.assign(new Error("EMFILE: too many open files, watch"), { code: "EMFILE" });
      broke = lost;
      return working(folder, listener);
    };
    harness.options.authWatchRetryMs = 1000;

    activate(context, harness.options);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({ type: "account/state" });
    expect(harness.watches).toHaveLength(0);

    // Somebody signs out in a terminal, and then a watch is to be had again. Nobody touches the panel.
    status = SIGNED_OUT;
    const before = tries;
    await vi.advanceTimersByTimeAsync(1000);
    expect(tries).toBe(before + 1);
    refused = false;
    await vi.advanceTimersByTimeAsync(1000);
    expect(harness.watches).toHaveLength(1);
    expect(harness.children[0].written.map((m) => m.method)).toEqual(["account/logout"]);
    expect(events).toEqual([ACCOUNT_UPDATED_FRAME]);

    // The same for one that worked and then broke.
    broke!();
    expect(harness.watches[0].closed()).toBe(1);
    status = SIGNED_IN_ADA;
    await vi.advanceTimersByTimeAsync(1000);
    expect(harness.watches).toHaveLength(2);
    // Someone signed in where nobody was: only a new child reads the files again.
    expect(events).toEqual([ACCOUNT_UPDATED_FRAME, { channel: "work://exit", payload: null }, { channel: "work://restart", payload: null }]);

    // One that works is not started twice, and a closed window tries no more.
    await vi.advanceTimersByTimeAsync(10_000);
    expect(harness.watches).toHaveLength(2);
    broke!();
    const last = tries;
    view.dispose();
    for (const sub of subscriptions) sub.dispose();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(tries).toBe(last);
  });

  test("stops its child and tells the page to start another when another person signs in elsewhere", async () => {
    vi.useFakeTimers();
    // A folder that is there: the start makes a missing one, and the window then watches the new folder.
    const codexHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-shared-"));
    onTestFinished(() => fs.rmSync(codexHome, { recursive: true, force: true }));
    let status: unknown = SIGNED_IN_ADA;
    const harness = createHarness({ codexHome, homeExists: () => true, status: () => status });
    activate(context, harness.options);
    const { bridge, events } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({ type: "account/state" });
    status = { ...SIGNED_IN_ADA, user: "bob" };
    harness.watches[0].fire("auth.json");
    await vi.advanceTimersByTimeAsync(50);
    expect(harness.children[0].running()).toBe(false);
    expect(events).toEqual([{ channel: "work://exit", payload: null }, { channel: "work://restart", payload: null }]);
    await bridge.sendMessageFromView({ type: "work/start" });
    expect(harness.children).toHaveLength(2);
    expect(harness.children[1].running()).toBe(true);
  });

  test("manages independent watchers per panel/editor-tab window over a real CODEX_HOME directory with zero leaked watchers", async () => {
    const tmpHome = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-i8w-"));
    try {
      let status: unknown = SIGNED_IN_ADA;
      const harness = createHarness({
        codexHome: tmpHome,
        status: () => status,
        onChildWrite: (child, frame) => {
          if (frame.method === "account/logout") child.emit({ id: frame.id, result: {} });
        },
      });
      // The machine may have no watch left to give (inotify is shared by every program of a user), so the real
      // one is tried in account.test.ts alone; here the watches are counted.
      const watching = countedWatch();
      harness.options.watch = watching.watch;

      activate(context, harness.options);
      const view = openSidebarView();
      registered.commands.get(OPEN_TAB_COMMAND)!();
      const tab = registered.panels[0];

      expect(watching.open()).toBe(2);

      const viewConn = connectPreload(view.webview);
      const tabConn = connectPreload(tab.webview);
      await viewConn.bridge.sendMessageFromView({ type: "work/start" });
      await tabConn.bridge.sendMessageFromView({ type: "work/start" });
      await viewConn.bridge.sendMessageFromView({ type: "account/state" });
      await tabConn.bridge.sendMessageFromView({ type: "account/state" });
      expect(watching.open()).toBe(2);

      // Disposing the editor tab closes only the tab's watcher and child; sidebar keeps watching.
      tab.dispose();
      expect(watching.open()).toBe(1);
      expect(harness.children[1].running()).toBe(false);
      expect(harness.children[0].running()).toBe(true);

      // A write of auth.json in CODEX_HOME notifies the remaining sidebar window.
      status = SIGNED_OUT;
      fs.writeFileSync(path.join(tmpHome, "auth.json"), "{}\n");
      watching.fire("auth.json");
      for (let i = 0; i < 100 && viewConn.events.length === 0; i++) {
        await new Promise((r) => setTimeout(r, 20));
      }
      expect(viewConn.events).toEqual([ACCOUNT_UPDATED_FRAME]);
      expect(harness.children[0].written.map((m) => m.method)).toEqual(["account/logout"]);
      expect(tabConn.events).toEqual([]);

      // Disposing extension subscriptions closes the remaining watcher with zero leaks.
      for (const sub of subscriptions) sub.dispose();
      expect(watching.open()).toBe(0);
      expect(harness.children[0].running()).toBe(false);
    } finally {
      fs.rmSync(tmpHome, { recursive: true, force: true });
    }
  });

  test("re-arms watchAuth when CODEX_HOME is removed and recreated so subsequent auth.json writes post account/updated (F3)", async () => {
    const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-f3-"));
    const home = path.join(tmpRoot, "codex-home");
    fs.mkdirSync(home, { recursive: true });
    try {
      let status: unknown = SIGNED_IN_ADA;
      const harness = createHarness({
        codexHome: home,
        status: () => status,
        onChildWrite: (child, frame) => {
          if (frame.method === "account/logout") child.emit({ id: frame.id, result: {} });
        },
      });
      // Exercise production fs.statSync directory tracking over home.
      harness.options.dirExists = undefined;
      const watching = countedWatch();
      harness.options.watch = watching.watch;

      activate(context, harness.options);
      const view = openSidebarView();
      const { bridge, events } = connectPreload(view.webview);

      expect(watching.open()).toBe(1);
      expect(watching.created()).toBe(1);

      await bridge.sendMessageFromView({ type: "work/start" });
      await bridge.sendMessageFromView({ type: "account/state" });
      expect(watching.open()).toBe(1);
      expect(watching.created()).toBe(1);

      // Remove CODEX_HOME: when missing, old watcher is closed and cleared.
      fs.rmSync(home, { recursive: true });
      await bridge.sendMessageFromView({ type: "work/target" });
      expect(watching.open()).toBe(0);

      // Recreate CODEX_HOME: next check re-arms watchAuth cleanly.
      fs.mkdirSync(home, { recursive: true });
      await bridge.sendMessageFromView({ type: "work/target" });
      expect(watching.open()).toBe(1);
      expect(watching.created()).toBe(2);

      // Also remove and immediately recreate CODEX_HOME back-to-back before the next check.
      // The folder is told apart by its inode and its time of birth, which Linux counts in ticks of up to 10 ms
      // and ext4 gives with the same inode again: the new folder must not be born in the old one's tick (#6634).
      await new Promise((resolve) => setTimeout(resolve, 50));
      fs.rmSync(home, { recursive: true });
      fs.mkdirSync(home, { recursive: true });
      await bridge.sendMessageFromView({ type: "account/state" });
      expect(watching.open()).toBe(1);
      expect(watching.created()).toBe(3);

      // Writing auth.json in the recreated CODEX_HOME triggers refresh -> account/updated frame posted to webview.
      status = SIGNED_OUT;
      fs.writeFileSync(path.join(home, "auth.json"), "{}\n");
      watching.fire("auth.json");
      for (let i = 0; i < 100 && events.length === 0; i++) {
        await new Promise((r) => setTimeout(r, 20));
      }
      expect(events).toEqual([ACCOUNT_UPDATED_FRAME]);
      expect(harness.children[0].written.map((m) => m.method)).toEqual(["account/logout"]);

      for (const sub of subscriptions) sub.dispose();
      expect(watching.open()).toBe(0);
    } finally {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    }
  });

  /** A panel over a real CODEX_HOME whose own watch says nothing unless the test names a change. */
  async function quietPanel(prefix: string) {
    const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), prefix));
    onTestFinished(() => fs.rmSync(tmpRoot, { recursive: true, force: true }));
    const home = path.join(tmpRoot, "codex-home");
    fs.mkdirSync(home);
    const harness = createHarness({ codexHome: home, status: () => SIGNED_IN_ADA });
    harness.options.dirExists = undefined;
    const watching = countedWatch();
    harness.options.watch = watching.watch;

    activate(context, harness.options);
    const view = openSidebarView();
    const { bridge } = connectPreload(view.webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({ type: "account/state" });
    expect(watching.created()).toBe(1);
    return { home, watching, bridge };
  }

  // Windows holds nothing open: its file ids are not given out again.
  test.skipIf(process.platform !== "linux")("a CODEX_HOME made again is watched again when stat tells no difference (#6634)", async () => {
    const { home, watching, bridge } = await quietPanel("ragon-ide-tick-");
    // As ext4 can have it for a folder made again within a tick: the same device, inode and time of birth.
    const before = fs.statSync(home, { bigint: true });
    const real = fs.statSync.bind(fs) as (...args: unknown[]) => unknown;
    const spy = vi.spyOn(fs, "statSync").mockImplementation(((file: unknown, ...rest: unknown[]) => (file === home ? before : real(file, ...rest))) as typeof fs.statSync);
    onTestFinished(() => spy.mockRestore());

    fs.rmSync(home, { recursive: true });
    fs.mkdirSync(home);
    await bridge.sendMessageFromView({ type: "account/state" });
    expect(watching.created()).toBe(2);
    expect(watching.open()).toBe(1);
    for (const sub of subscriptions) sub.dispose();
    expect(watching.open()).toBe(0);
  });

  test("a CODEX_HOME made again while nobody touches the panel is watched again (#6634)", async () => {
    const { home, watching } = await quietPanel("ragon-ide-idle-");
    fs.rmSync(home, { recursive: true });
    fs.mkdirSync(home);
    await vi.waitFor(() => expect(watching.created()).toBeGreaterThan(1), { timeout: 4000 });
    expect(watching.open()).toBe(1);
    for (const sub of subscriptions) sub.dispose();
    expect(watching.open()).toBe(0);
  });

  test("an entry named like CODEX_HOME inside it does not replace the watch (#6634)", async () => {
    const { watching } = await quietPanel("ragon-ide-child-");
    watching.fire("codex-home");
    expect(watching.created()).toBe(1);
    for (const sub of subscriptions) sub.dispose();
  });

  test("speaks JSONL over a real ChildProcess end-to-end and stops it on dispose", async () => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-proc-"));
    try {
      const pidFile = path.join(tmpDir, "child.pid");
      const isWin = process.platform === "win32";
      const standInScript = isWin ? path.join(tmpDir, "ragon-standin.cjs") : path.join(tmpDir, "ragon-standin");
      const standInBin = isWin ? path.join(tmpDir, "ragon-standin.cmd") : standInScript;
      const script = [
        ...(isWin ? [] : [`#!${process.execPath}`]),
        'const fs = require("node:fs");',
        'const readline = require("node:readline");',
        `fs.writeFileSync(${JSON.stringify(pidFile)}, String(process.pid));`,
        "readline.createInterface({ input: process.stdin }).on('line', (line) => {",
        "  const msg = JSON.parse(line);",
        "  if (msg.method === 'account/ragon/signIn') {",
        "    process.stdout.write(JSON.stringify({ id: msg.id, result: { type: 'ragon', username: msg.params.username, role: 'user', mustChangePassword: false } }) + '\\n');",
        "  } else if (msg.method === 'thread/list') {",
        "    process.stdout.write(JSON.stringify({ id: msg.id, result: { data: [{ id: 't1' }], nextCursor: null } }) + '\\n');",
        "  }",
        "});",
        ...(isWin ? ["process.stdin.on('end', () => process.exit(0));"] : []),
        "setInterval(() => {}, 1000);",
      ].join("\n");
      fs.writeFileSync(standInScript, script, { mode: 0o755 });
      if (isWin) {
        fs.writeFileSync(standInBin, `@"${process.execPath}" "${standInScript}" %*\r\n`);
      } else {
        fs.chmodSync(standInBin, 0o755);
      }

      const codexDir = path.join(tmpDir, "codex-home");
      fs.mkdirSync(codexDir, { recursive: true });

      const sysRoot = process.env.SystemRoot || "C:\\Windows";
      activate(context, {
        env: isWin
          ? { CODEX_HOME: codexDir, SystemRoot: sysRoot, ComSpec: process.env.ComSpec || path.join(sysRoot, "System32", "cmd.exe"), PATH: path.join(sysRoot, "System32") }
          : { CODEX_HOME: codexDir, PATH: "/usr/bin" },
        executableSetting: () => standInBin,
        restart: null,
        airgappedOn: async () => false,
      });

      const view = openSidebarView();
      const { bridge, events } = connectPreload(view.webview);

      const started = (await bridge.sendMessageFromView({ type: "work/start" })) as { started: boolean };
      expect(started.started).toBe(true);

      const signed = await bridge.sendMessageFromView({
        type: "account/signIn",
        mode: "signIn",
        username: "grace",
        password: "pw",
      });
      expect(signed).toEqual({ ok: true, username: "grace", role: "user", mustChangePassword: false });

      await bridge.sendMessageFromView({
        type: "work/send",
        message: { id: 11, method: "thread/list", params: { limit: 5 } },
      });
      for (let i = 0; i < 100 && events.length === 0; i++) {
        await new Promise((r) => setTimeout(r, 20));
      }
      expect(events).toEqual([
        { channel: "work://message", payload: { id: 11, result: { data: [{ id: "t1" }], nextCursor: null } } },
      ]);

      const pid = Number(fs.readFileSync(pidFile, "utf8").trim());
      expect(Number.isInteger(pid) && pid > 0).toBe(true);
      const postedBeforeDispose = view.webview.posted.length;
      view.dispose();
      // No postMessage calls are made to an already-disposed webview, and the OS child process is gone.
      expect(view.webview.posted).toHaveLength(postedBeforeDispose);
      for (let i = 0; i < 50; i++) {
        try {
          process.kill(pid, 0);
          await new Promise((r) => setTimeout(r, 20));
        } catch {
          break;
        }
      }
      expect(() => process.kill(pid, 0)).toThrow();
    } finally {
      fs.rmSync(tmpDir, { recursive: true, force: true });
    }
  });
});

test("with a workspace folder open the workspace and legacy sockets start and are disposed with the context (I6)", async () => {
  const start = vi.spyOn(ContextSocket.prototype, "start").mockResolvedValue();
  const dispose = vi.spyOn(ContextSocket.prototype, "dispose");
  try {
    workspace.workspaceFolders = [{ uri: { fsPath: "/w" } }];
    activate(context, { env: {} });
    expect(start).toHaveBeenCalledTimes(2);
    for (const sub of subscriptions) (sub as { dispose(): void }).dispose();
    expect(dispose.mock.instances).toEqual(start.mock.instances);
  } finally {
    vi.restoreAllMocks();
  }
});

describe("native IDE diffs and undo", () => {
  /** `windows`: a workspace that is no folder of this machine, and the system that has it. */
  function withSurface(setting: string | null, platform?: NodeJS.Platform, windows?: { root: string; system: DiffSystem }, requirements?: string, alias = false) {
    const temp = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-native-diff-")));
    const folder = path.join(temp, "workspace");
    const aliasParent = path.join(temp, "alias");
    const root = windows?.root ?? (alias ? path.join(aliasParent, "workspace") : folder);
    const home = path.join(temp, "config");
    fs.mkdirSync(folder);
    if (alias) fs.symlinkSync(temp, aliasParent, "junction");
    // Its own repository root: a turn's diff names files from the nearest `.git` above (diff.ts), and a
    // host may have a stray one in the temporary folder (#3716).
    fs.writeFileSync(path.join(folder, ".git"), "");
    fs.mkdirSync(home);
    if (setting !== null) fs.writeFileSync(path.join(home, "config.toml"), setting);
    if (requirements !== undefined) fs.writeFileSync(path.join(home, "requirements.toml"), requirements);
    const harness = createHarness({ codexHome: home });
    const socket = vi.spyOn(ContextSocket.prototype, "start").mockResolvedValue();
    registered.workspaceFolders = [{ uri: Uri.file(root) }];
    registered.configuration.set("files.autoSave", "off");
    let executable = "/test/first/ragon";
    activate(context, {
      ...harness.options,
      platform,
      diffSystem: windows?.system,
      locale: () => registered.language,
      workspaceFolder: () => root,
      findRagon: () => ({ path: executable, via: "path" }),
    });
    const view = new FakeWebviewView();
    (registered.views[0].provider as { resolveWebviewView(v: FakeWebviewView): void }).resolveWebviewView(view);
    const { bridge } = connectPreload(view.webview);
    void bridge.sendMessageFromView({ type: "work/start" });
    const child = harness.children[0];
    const emit = (method: string, params: object) => child.emit({ method, params });
    return {
      root, temp, child, view, emit, bridge,
      children: harness.children,
      restart(replace: boolean) {
        if (replace) executable = "/test/replacement/ragon";
        return bridge.sendMessageFromView({ type: "work/start" });
      },
      open(file: string, text: string): TextEditor {
        const editor = new TextEditor(Uri.file(path.join(root, file)), text);
        registered.editors.push(editor);
        return editor;
      },
      start(threadId = "thread", turnId = "turn", cwd = root) {
        emit("thread/started", { thread: { id: threadId, cwd } });
        emit("turn/started", { threadId, turn: { id: turnId } });
      },
      item(changes: object[], done: boolean, threadId = "thread", turnId = "turn") {
        emit(done ? "item/completed" : "item/started", {
          threadId, turnId, item: { id: "patch", type: "fileChange", status: done ? "completed" : "inProgress", changes },
        });
      },
      /** What the agent sends after each patch: one header per file, `[from, to, made]` with `made` for a new file. */
      turnDiff(...files: [from: string, to: string, made?: boolean][]) {
        emit("turn/diff/updated", {
          threadId: "thread", turnId: "turn",
          diff: files.map(([from, to, made]) =>
            `diff --git a/${from} b/${to}\n${made ? "new file mode 100644\n" : ""}index 1..2\n--- x\n+++ y\n@@ -1 +1 @@\n-a\n+b\n`).join(""),
        });
      },
      finish(status = "completed", threadId = "thread", turnId = "turn") {
        emit("turn/completed", { threadId, turn: { id: turnId, status } });
      },
      dispose() {
        for (const sub of subscriptions) sub.dispose();
        socket.mockRestore();
        fs.rmSync(temp, { recursive: true, force: true });
      },
    };
  }
  const enabled = "[features]\nide_native_diffs = true\n";
  const update = (file: string, oldText = "before", newText = "after") => ({
    path: file, kind: { type: "update", move_path: null }, diff: `@@ -1 +1 @@\n-${oldText}\n+${newText}\n`,
  });

  test("bug #5866: panel file undo confirms and skips later edits without rewinding", async () => {
    const fixture = withSurface(null);
    try {
      const current = path.join(fixture.root, "current.txt");
      const later = path.join(fixture.root, "later.txt");
      fs.writeFileSync(current, "after\n");
      fs.writeFileSync(later, "after\n");
      const editor = fixture.open("current.txt", "after\n");
      fixture.start();
      fixture.item([update("current.txt"), update("later.txt")], true);
      fixture.finish();
      fs.writeFileSync(later, "after\nmy later edit\n");

      const undo = () => fixture.bridge.sendMessageFromView({ type: "work/undo-files", threadId: "thread", turnId: "turn" });
      registered.confirm = false;
      await undo();
      expect(registered.warnings.at(-1)).toContain("Undo changes from turn turn?");
      expect(editor.document.getText()).toBe("after\n");

      registered.confirm = true;
      await undo();
      expect(editor.document.getText()).toBe("before\n");
      expect(fs.readFileSync(later, "utf8")).toBe("after\nmy later edit\n");
      expect(registered.warnings.at(-1)).toContain("later.txt");
      expect(fixture.child.written.some(({ method }) => method === "thread/revert")).toBe(false);
    } finally {
      fixture.dispose();
    }
  });

  test("a requirements file that cannot be read is said when the extension starts", () => {
    const fixture = withSurface(enabled, undefined, undefined, "[features\n");
    try {
      const file = path.join(fixture.temp, "config", "requirements.toml");
      expect(registered.warnings).toEqual([expect.stringContaining(`Ragon could not read ${file}`)]);
    } finally {
      fixture.dispose();
    }
  });

  test("a byte order mark before config.toml leaves native diffs on", () => {
    const fixture = withSurface("\uFEFF" + enabled);
    try {
      fixture.start();
      expect(registered.commands.has(OPEN_DIFF_COMMAND)).toBe(true);
    } finally {
      fixture.dispose();
    }
  });

  test.each([null, "[features]\nide_native_diffs = false", "[features]\nide_native_diffs = \"true\""])(
    "default-off or invalid config leaves the current host path alone (%s)", (setting) => {
      const fixture = withSurface(setting);
      try {
        fixture.start();
        fixture.item([update("file.txt")], true);
        fixture.finish();
        expect(registered.providers.size).toBe(0);
        expect(registered.commands.has(OPEN_DIFF_COMMAND)).toBe(false);
        expect(registered.commands.has(UNDO_TURN_COMMAND)).toBe(false);
        expect(fixture.view.webview.posted).toContainEqual(expect.objectContaining({
          payload: expect.objectContaining({ method: "item/completed" }),
        }));
        expect(registered.edits).toEqual([]);
      } finally {
        fixture.dispose();
      }
    },
  );

  describe("approvals and unsaved edits", () => {
    const ask = (fixture: ReturnType<typeof withSurface>, id: number | string = 7, extra: object = {}, itemId = "patch") =>
      fixture.child.emit({
        id, method: "item/fileChange/requestApproval",
        params: { threadId: "thread", turnId: "turn", itemId, startedAtMs: 1, ...extra },
      });
    type Card = { method: string; params: unknown; arrival?: unknown; item?: unknown };
    /** What a card drawn now shows: the newest request the page got under the id, and what its item had said by then. */
    const card = (fixture: ReturnType<typeof withSurface>, id: number | string = 7): Card => {
      const payloads = fixture.view.webview.posted.map((frame) => (frame as { payload?: Card & { id?: unknown } }).payload);
      const at = payloads.findLastIndex((payload) => payload?.method !== undefined && payload.id === id);
      const { method, params, arrival } = payloads[at]!;
      const asked = params as { threadId?: string; turnId?: string; itemId?: string };
      const lists = payloads.slice(0, at).flatMap((payload) => {
        const news = payload?.params as { threadId?: string; turnId?: string; itemId?: string; changes?: unknown; item?: { id?: string; changes?: unknown } } | undefined;
        const about = news?.threadId === asked.threadId && news?.turnId === asked.turnId && (news?.itemId ?? news?.item?.id) === asked.itemId;
        return about && payload && !("id" in payload) ? [news?.changes ?? news?.item?.changes] : [];
      });
      const changes = shownChanges(lists.at(-1), "with texts");
      return { method, params, arrival, item: method === "item/fileChange/requestApproval" && changes ? { changes } : null };
    };
    const send = (fixture: ReturnType<typeof withSurface>, message: object) =>
      fixture.bridge.sendMessageFromView({ type: "work/send", message });
    const reply = (fixture: ReturnType<typeof withSurface>, decision: string, id: number | string = 7, seen: object = card(fixture, id)) =>
      send(fixture, { id, result: { decision }, seen });
    const answers = (child: { written: Record<string, unknown>[] }) => child.written.filter((frame) => !("method" in frame));
    const run = (id: string, ...args: unknown[]) => registered.commands.get(id)!(...args);
    const pendingKey = () => registered.executions.filter(({ id, args }) => id === "setContext" && args[0] === "ragon.approvalPending").at(-1)?.args[1];
    const contextKey = (key: string) => registered.executions.filter(({ id, args }) => id === "setContext" && args[0] === key).at(-1)?.args[1];
    /** What the title bar's and the palette's `when` clauses read: the diffs with an Accept, and whether the active one has it. */
    const offered = () => [contextKey("ragon.acceptableDiffs") ?? [], contextKey("ragon.activeDiffAcceptable") ?? false];
    const local = (fixture: { root: string }, name: string, text = "before\n") => {
      const file = path.join(fixture.root, name);
      fs.writeFileSync(file, text);
      return file;
    };

    async function surface(check: (fixture: ReturnType<typeof withSurface>) => Promise<void>, setting: string | null = enabled, platform?: NodeJS.Platform) {
      const fixture = withSurface(setting, platform);
      try {
        await check(fixture);
      } finally {
        vi.restoreAllMocks();
        fixture.dispose();
      }
    }

    test("bug #5890: dirty_buffer_is_guarded_without_native_diffs", () => surface(async (fixture) => {
      const file = local(fixture, "file.txt");
      fixture.open("file.txt", "before\n").type("unsaved");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      await expect(reply(fixture, "accept")).rejects.toThrow(fillText(STRINGS.approvalDirty, { file }));
      expect(answers(fixture.child)).toEqual([]);
      await reply(fixture, "decline");
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
    }, null));

    test("bug #5890: an automatic edit to a dirty buffer warns without native diffs", () => surface(async (fixture) => {
      const file = local(fixture, "file.txt");
      const editor = fixture.open("file.txt", "before\n");
      editor.type("unsaved");
      fixture.start();
      fixture.item([update("file.txt")], false);
      fs.writeFileSync(file, "after\n");
      fixture.item([update("file.txt")], true);
      expect(registered.warnings).toEqual([fillText(STRINGS.dirtyLanded, { files: file })]);
      expect(editor.document.getText()).toBe("unsaved");
      expect(registered.executions.some(({ id }) => id === "vscode.diff")).toBe(false);
    }, null));

    test("off: the panel accepts a clean file and no title-bar command exists", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      expect(registered.commands.has(ACCEPT_DIFF_COMMAND)).toBe(false);
      expect(registered.commands.has(DECLINE_DIFF_COMMAND)).toBe(false);
      await reply(fixture, "accept");
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
      ask(fixture, 8);
      fixture.item([update("file.txt")], true);
      await expect(reply(fixture, "accept", 8)).rejects.toThrow(STRINGS.approvalOver);
      expect(answers(fixture.child)).toHaveLength(1);
      await reply(fixture, "decline", 8);
      expect(answers(fixture.child)).toEqual([
        { id: 7, result: { decision: "accept" } },
        { id: 8, result: { decision: "decline" } },
      ]);
      expect(registered.warnings).toEqual([]);
      expect(pendingKey()).toBeUndefined();
    }, null));

    test("off: an answer for a replaced request is refused there too", () => surface(async (fixture) => {
      fixture.start();
      ask(fixture);
      const old = card(fixture);
      fixture.child.emit({ id: 7, method: "item/commandExecution/requestApproval", params: { threadId: "thread", turnId: "turn", itemId: "other", command: "ls" } });
      await expect(reply(fixture, "accept", 7, old)).rejects.toThrow(STRINGS.approvalReplaced);
      expect(answers(fixture.child)).toEqual([]);
      await reply(fixture, "accept");
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
    }, null));

    test.each(["accept", "acceptForSession", "somethingNew"])("the panel's %s waits for unsaved edits, Decline does not", (decision) =>
      surface(async (fixture) => {
        const file = local(fixture, "file.txt");
        const editor = fixture.open("file.txt", "before\n");
        fixture.start();
        fixture.item([update("file.txt")], false);
        ask(fixture);
        editor.type("unsaved");
        await expect(reply(fixture, decision)).rejects.toThrow(fillText(STRINGS.approvalDirty, { file }));
        expect(answers(fixture.child)).toEqual([]);
        expect(editor.document.getText()).toBe("unsaved");
        await reply(fixture, "decline");
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
      }));

    test.each([
      ["no list", {}, ["accept", "acceptForSession"]],
      ["a list that is null", { availableDecisions: null }, ["accept", "acceptForSession"]],
      ["each answer", { availableDecisions: ["accept", "acceptForSession", "decline", "cancel"] }, ["accept", "acceptForSession"]],
      ["accept once", { availableDecisions: ["accept", "decline"] }, ["accept"]],
      ["only the wider answer", { availableDecisions: ["acceptForSession", "decline"] }, ["acceptForSession"]],
      ["only refusals", { availableDecisions: ["decline", "cancel"] }, []],
      ["an empty list", { availableDecisions: [] }, []],
      ["a list that is no list", { availableDecisions: "accept" }, []],
      ["an unknown word beside accept", { availableDecisions: ["accept", "acceptForever"] }, []],
      ["a number beside accept", { availableDecisions: ["accept", 5] }, []],
      ["null beside accept", { availableDecisions: ["accept", null] }, []],
      ["a list beside accept", { availableDecisions: ["accept", ["accept"]] }, []],
      ["an object beside accept", { availableDecisions: ["accept", { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["ls"] } }] }, []],
    ])("the answers a request offers: %s", (_name, extra, taken) => surface(async (fixture) => {
      local(fixture, "file.txt");
      local(fixture, "other.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      const sent = () => answers(fixture.child).map(({ result }) => (result as { decision: string }).decision);
      let written = 0;
      const newly = () => { const all = sent(); const added = all.slice(written); written = all.length; return added; };
      // The panel's own card, each approving answer and one no request takes.
      for (const decision of ["accept", "acceptForSession", "approved"]) {
        ask(fixture, 7, extra);
        if (taken.includes(decision)) await reply(fixture, decision);
        else await expect(reply(fixture, decision), decision).rejects.toThrow(STRINGS.approvalNotOffered);
        expect(newly(), decision).toEqual(taken.includes(decision) ? [decision] : []);
      }
      const once = taken.includes("accept");
      // The button above the diff names the diff; the command from the palette takes the active tab.
      for (const byAddress of [true, false]) {
        ask(fixture, 7, extra);
        await run(OPEN_DIFF_COMMAND);
        const right = registered.tabs.at(-1)!.input.modified!;
        expect(offered()).toEqual(once ? [[right.toString()], true] : [[], false]);
        registered.warnings.length = 0;
        await run(ACCEPT_DIFF_COMMAND, ...(byAddress ? [right] : []));
        expect(registered.warnings).toEqual(once ? [] : [STRINGS.approvalNotOffered]);
        expect(newly()).toEqual(once ? ["accept"] : []);
        if (!once) {
          await run(DECLINE_DIFF_COMMAND, ...(byAddress ? [right] : []));
          expect(newly()).toEqual(["decline"]);
        }
        expect(offered()).toEqual([[], false]);
      }
      // All files of the change in one tab.
      fixture.item([update("file.txt"), update("other.txt")], false);
      ask(fixture, 7, extra);
      await run(OPEN_DIFF_COMMAND);
      expect(registered.tabs.at(-1)!.input.textDiffs).toHaveLength(2);
      expect(offered()).toEqual([[], once]);
      expect(contextKey("ragon.multiDiffAcceptable") ?? false).toBe(once);
      await run(ACCEPT_DIFF_COMMAND);
      expect(newly()).toEqual(once ? ["accept"] : []);
    }));

    test("the title bar's Accept follows the tab that is open and the request that waits", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      await run(OPEN_DIFF_COMMAND);
      const right = registered.tabs[0].input.modified!.toString();
      expect(offered()).toEqual([[], false]);
      ask(fixture, 7, { availableDecisions: ["decline"] });
      expect(pendingKey()).toBe(true);
      expect(offered()).toEqual([[], false]);
      // Another request under the id ends the first and its diff; a diff opened for it has its Accept.
      ask(fixture, 7, { availableDecisions: ["accept", "decline"] });
      expect(registered.tabs).toEqual([]);
      expect(offered()).toEqual([[], false]);
      await run(OPEN_DIFF_COMMAND);
      const next = registered.tabs[0].input.modified!.toString();
      expect(next).not.toBe(right);
      expect(offered()).toEqual([[next], true]);
      // The same request sent again is still the same.
      ask(fixture, 7, { availableDecisions: ["accept", "decline"] });
      expect(offered()).toEqual([[next], true]);
      registered.tabs.push({ isDirty: false, input: { uri: Uri.file("/elsewhere.txt") } });
      registered.tabsChanged.fire();
      expect(offered()).toEqual([[next], false]);
      ask(fixture, 8);
      expect(offered()).toEqual([[], false]);
    }));

    const started = (fixture: ReturnType<typeof withSurface>, item: object, method = "item/started") =>
      fixture.emit(method, { threadId: "thread", turnId: "turn", item: { id: "patch", type: "fileChange", status: "inProgress", changes: [update("file.txt")], ...item } });
    type Told = [name: string, tell: (fixture: ReturnType<typeof withSurface>) => void, reason: "approvalOver" | "approvalNotRunning" | null];
    const TOLD: Told[] = [
      ["that is completed", (f) => f.item([update("file.txt")], true), "approvalOver"],
      ["that failed", (f) => started(f, { status: "failed" }), "approvalOver"],
      ["that was declined", (f) => started(f, { status: "declined" }), "approvalOver"],
      ["whose end says that it runs", (f) => started(f, {}, "item/completed"), "approvalOver"],
      ["without a state", (f) => started(f, { status: undefined }), "approvalNotRunning"],
      ["whose state is a word that is not known", (f) => started(f, { status: "soon" }), "approvalNotRunning"],
      ["that failed, and another one began under its id", (f) => { f.item([update("file.txt")], false); started(f, { status: "failed" }, "item/completed"); started(f, { changes: [update("other.txt")] }); }, "approvalOver"],
      ["that is over, and many came after it", (f) => { f.item([update("file.txt")], true); for (let n = 0; n < 1100; n += 1) started(f, { id: `other-${n}` }); }, "approvalOver"],
      ["that failed and began again", (f) => { f.item([update("file.txt")], false); started(f, { status: "failed" }, "item/completed"); f.item([update("file.txt")], false); }, null],
    ];
    test.each(TOLD)("the panel accepts only a change in progress: one %s", (_name, tell, reason) => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      tell(fixture);
      ask(fixture);
      if (reason) {
        for (const decision of ["accept", "acceptForSession"]) await expect(reply(fixture, decision)).rejects.toThrow(STRINGS[reason]);
        expect(answers(fixture.child)).toEqual([]);
      }
      const decision = reason ? "decline" : "accept";
      await reply(fixture, decision);
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision } }]);
    }));

    const ENDS: Told[] = [
      ["failed", (f) => started(f, { status: "failed" }), "approvalOver"],
      ["was declined, and began again", (f) => { started(f, { status: "declined" }); f.item([update("file.txt")], false); }, "approvalOver"],
      ["has no state any more", (f) => started(f, { status: null }), "approvalNotRunning"],
    ];
    test.each(ENDS)("the diff's title bar accepts nothing once the change %s, and still declines", (_name, tell, reason) => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      tell(fixture);
      await run(OPEN_DIFF_COMMAND);
      await run(ACCEPT_DIFF_COMMAND);
      expect(registered.warnings).toEqual([STRINGS[reason!]]);
      expect(answers(fixture.child)).toEqual([]);
      await run(DECLINE_DIFF_COMMAND);
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
    }));

    // The title bar asks no question of its own any more (#4011): a request with more than its diff shows is answered in the
    // panel, and once its change has ended neither place accepts it.
    test("the change of a request the title bar cannot answer ends: nothing is accepted", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture, 7, { grantRoot: "/granted" });
      await run(OPEN_DIFF_COMMAND);
      await run(ACCEPT_DIFF_COMMAND);
      expect(registered.warnings).toEqual([STRINGS.approvalPartial]);
      started(fixture, { status: "declined" });
      registered.warnings.length = 0;
      await run(ACCEPT_DIFF_COMMAND);
      expect(registered.warnings).toEqual([STRINGS.approvalOver]);
      await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalOver);
      expect(answers(fixture.child)).toEqual([]);
    }));

    test("the diff of a change that ended takes no answer, and the panel still declines", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      const right = registered.tabs[0].input.modified!;
      fixture.item([update("file.txt")], true);
      await run(ACCEPT_DIFF_COMMAND, right);
      expect(registered.warnings).toEqual([STRINGS.approvalGone]);
      await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalOver);
      expect(answers(fixture.child)).toEqual([]);
      await reply(fixture, "decline");
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
    }));

    test("the panel's Accept passes once the file is saved, and for unsaved edits elsewhere", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      local(fixture, "other.txt");
      const editor = fixture.open("file.txt", "before\n");
      fixture.open("other.txt", "before\n").type("unsaved");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      editor.type("saved\n");
      await expect(reply(fixture, "accept")).rejects.toThrow("Save or revert");
      editor.save();
      await reply(fixture, "accept");
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
    }));

    /**
     * The servers the host asks for a file from now on. None is reached: a server has no file here, and `Z:` is the
     * folder `team` of the server `files`.
     */
    function askedServers(): string[] {
      const asked: string[] = [];
      const missing = (file: string) => Object.assign(new Error(`ENOENT: ${file}`), { code: "ENOENT" });
      const watch = (on: object, name: string, ofDrive?: (file: string) => string) => {
        const real = (on as Record<string, (...args: unknown[]) => unknown>)[name];
        vi.spyOn(on as Record<string, (...args: unknown[]) => unknown>, name).mockImplementation((...args) => {
          const file = /(?:[A-Za-z]:|\\)\\.*$/.exec(String(args[0]))?.[0] ?? "";
          if (ofDrive && /^z:/i.test(file)) return ofDrive(file);
          const server = /^\\\\([^\\]+)/.exec(file)?.[1];
          if (server === undefined) return real.apply(on, args);
          asked.push(server);
          throw missing(file);
        });
      };
      for (const name of ["lstatSync", "statSync", "existsSync", "openSync", "readFileSync"]) watch(fs, name);
      watch(fs.realpathSync, "native", (file) => `\\\\files\\team${file.slice(2)}`);
      return asked;
    }

    const FROM_C = "C:\\work";
    const ON_SERVER = "\\\\files\\team\\a.txt";
    test.each<[name: string, unsaved: string, folder: string, change: [file: string, to?: string], taken: boolean, asked: string[], workspace?: string]>([
      ["a file on a server", "c:\\ws\\open.txt", FROM_C, [ON_SERVER], false, []],
      ["a file on a server, forward slashes", "c:\\ws\\open.txt", FROM_C, ["//files/team/a.txt"], false, []],
      ["a file that goes to a server", "c:\\ws\\open.txt", FROM_C, ["a.txt", ON_SERVER], false, []],
      ["a file of a thread on a server", "c:\\ws\\open.txt", "\\\\files\\team", ["a.txt"], false, []],
      ["a file on another server than the unsaved one", "\\\\other\\team\\open.txt", FROM_C, [ON_SERVER], false, ["other"]],
      ["another file on the server of the unsaved one", "\\\\files\\team\\open.txt", FROM_C, ["\\\\FILES\\team\\a.txt"], true, ["files", "FILES"]],
      ["the unsaved file on a server", ON_SERVER, FROM_C, [ON_SERVER], false, ["files"]],
      ["another file on the server a drive stands for", "Z:\\open.txt", FROM_C, [ON_SERVER], true, ["files"]],
      ["the unsaved file on the server a drive stands for", "Z:\\a.txt", FROM_C, [ON_SERVER], false, ["files"]],
      ["a file on the server of the workspace", "c:\\ws\\open.txt", FROM_C, [ON_SERVER], true, ["files"], "\\\\files\\team"],
      ["a file on a drive", "c:\\ws\\open.txt", FROM_C, ["a.txt"], true, []],
    ])("with unsaved edits elsewhere, only a server the editor has open is asked: %s", (_name, unsaved, folder, [file, to], taken, servers, workspace) => surface(async (fixture) => {
      if (workspace !== undefined) registered.workspaceFolders = [{ uri: Uri.file(workspace) }];
      const editor = new TextEditor(Uri.file(unsaved), "before\n");
      registered.editors.push(editor);
      fixture.start("thread", "turn", folder);
      const asked = askedServers();
      const request = (id: number) => {
        fixture.item([{ ...update(file), kind: { type: "update", move_path: to ?? null } }], false);
        ask(fixture, id);
      };
      request(7);
      editor.type("unsaved");
      // Nothing is asked before the person says yes.
      expect(asked).toEqual([]);
      if (taken) await reply(fixture, "accept");
      else {
        await expect(reply(fixture, "accept")).rejects.toThrow("Save or revert");
        expect(answers(fixture.child)).toEqual([]);
        await reply(fixture, "decline");
      }
      expect([...new Set(asked)].sort()).toEqual([...servers].sort());
      asked.length = 0;
      // Reverted, not saved: this machine has no such file to write.
      editor.document.isDirty = false;
      request(8);
      await reply(fixture, "accept", 8);
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: taken ? "accept" : "decline" } }, { id: 8, result: { decision: "accept" } }]);
      expect(asked).toEqual([]);
    }, enabled, "win32"));

    test("a change that landed on a server is told only for the file it is", () => surface(async (fixture) => {
      const asked = askedServers();
      const other = new TextEditor(Uri.file("c:\\ws\\open.txt"), "before\n");
      const mapped = new TextEditor(Uri.file("Z:\\a.txt"), "before\n");
      registered.editors.push(other, mapped);
      fixture.start("thread", "turn", FROM_C);
      other.type("unsaved");
      fixture.item([update(ON_SERVER)], true);
      expect(registered.warnings).toEqual([]);
      expect(asked).toEqual([]);
      mapped.type("unsaved");
      fixture.item([update(ON_SERVER), update("\\\\other\\team\\b.txt")], true);
      expect([...new Set(asked)]).toEqual(["files"]);
      expect(registered.warnings).toEqual([fillText(STRINGS.dirtyLanded, { files: mapped.document.uri.fsPath })]);
    }, enabled, "win32"));

    test("a move target, a linked name, a notebook tab and an unknown change are guarded too", () => surface(async (fixture) => {
      const real = local(fixture, "real.txt");
      const links = canLinkFiles();
      if (links) fs.symlinkSync(real, path.join(fixture.root, "link.txt"));
      const target = local(fixture, "target.txt");
      const notebook = local(fixture, "book.ipynb");
      fixture.start();
      const cases: [object[] | null, string, () => () => void][] = [
        [[{ ...update("a.txt"), kind: { type: "update", move_path: "target.txt" } }], target, () => {
          const editor = fixture.open("target.txt", "before\n");
          editor.type("unsaved");
          return () => editor.save();
        }],
        ...(links ? [[[update("link.txt")], real, () => {
          const editor = fixture.open("real.txt", "before\n");
          editor.type("unsaved");
          return () => editor.save();
        }] as [object[], string, () => () => void]] : []),
        [[update("book.ipynb")], notebook, () => {
          registered.tabs = [{ isDirty: true, input: { uri: Uri.file(notebook) } }];
          return () => { registered.tabs = []; };
        }],
        [null, target, () => {
          const editor = registered.editors[0];
          editor.type("unsaved again");
          return () => editor.save();
        }],
      ];
      for (const [index, [changes, file, open]] of cases.entries()) {
        const itemId = `item-${index}`;
        if (changes) fixture.emit("item/started", { threadId: "thread", turnId: "turn", item: { id: itemId, type: "fileChange", status: "inProgress", changes } });
        ask(fixture, index, {}, itemId);
        const save = open();
        await expect(reply(fixture, "accept", index)).rejects.toThrow(fillText(STRINGS.approvalDirty, { file }));
        save();
        // A change the panel never got is guarded, and then not accepted either.
        if (changes) await reply(fixture, "accept", index);
        else await expect(reply(fixture, "accept", index)).rejects.toThrow(STRINGS.approvalUnshown);
      }
      expect(answers(fixture.child).map(({ id }) => id)).toEqual(links ? [0, 1, 2] : [0, 1]);
    }));

    const command = { command: "ls", cwd: "/work", itemId: "other" };
    const replacements: [string, (fixture: ReturnType<typeof withSurface>) => void][] = [
      ["another kind", (fixture) => fixture.child.emit({
        id: 7, method: "item/commandExecution/requestApproval", params: { threadId: "thread", turnId: "turn", ...command },
      })],
      ["another thread", (fixture) => ask(fixture, 7, { threadId: "thread-2" })],
      ["another turn", (fixture) => ask(fixture, 7, { turnId: "turn-2" })],
      ["the same change, asked again", (fixture) => ask(fixture, 7, { startedAtMs: 2 })],
      ["the same change after the first was answered elsewhere", (fixture) => {
        fixture.emit("serverRequest/resolved", { threadId: "thread", requestId: 7 });
        ask(fixture, 7, { startedAtMs: 2 });
      }],
      ["one that is the same in every field, after the first was resolved", (fixture) => {
        fixture.emit("serverRequest/resolved", { threadId: "thread", requestId: 7 });
        ask(fixture);
      }],
    ];

    test.each(replacements)("a control kept from a replaced request answers nothing, the current one answers once: %s", (_name, replace) =>
      surface(async (fixture) => {
        local(fixture, "file.txt");
        fixture.start();
        fixture.start("thread-2", "turn");
        fixture.start("thread", "turn-2");
        fixture.item([update("file.txt")], false);
        fixture.item([update("file.txt")], false, "thread-2", "turn");
        fixture.item([update("file.txt")], false, "thread", "turn-2");
        ask(fixture);
        await run(OPEN_DIFF_COMMAND);
        const kept = registered.tabs[0].input.modified!;
        const old = card(fixture);
        expect(offered()).toEqual([[kept.toString()], true]);
        replace(fixture);
        expect(offered()).toEqual([[], false]);
        registered.warnings.length = 0;
        for (const id of [ACCEPT_DIFF_COMMAND, DECLINE_DIFF_COMMAND]) await run(id, kept);
        expect(registered.warnings).toEqual([STRINGS.approvalGone, STRINGS.approvalGone]);
        // The old card says what it showed. One that does not say it could be either.
        await expect(reply(fixture, "accept", 7, old)).rejects.toThrow(STRINGS.approvalReplaced);
        await expect(reply(fixture, "acceptForSession", 7, old)).rejects.toThrow(STRINGS.approvalReplaced);
        await expect(send(fixture, { id: 7, result: { decision: "accept" } })).rejects.toThrow(STRINGS.approvalReplaced);
        expect(answers(fixture.child)).toEqual([]);
        await reply(fixture, "accept");
        await expect(reply(fixture, "accept")).rejects.toThrow();
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
      }));

    describe.each([["native diffs on", enabled], ["native diffs off", null]] as const)("a positive answer is for the request its card showed: %s", (_name, setting) => {
      const fails = async (fixture: ReturnType<typeof withSurface>, seen: unknown) => {
        for (const decision of ["accept", "acceptForSession"]) {
          await expect(send(fixture, { id: 7, result: { decision }, ...(seen === undefined ? {} : { seen }) })).rejects.toThrow(STRINGS.approvalReplaced);
        }
        expect(answers(fixture.child)).toEqual([]);
      };
      const begin = (fixture: ReturnType<typeof withSurface>, ...names: string[]) => {
        for (const name of ["file.txt", "other.txt"]) local(fixture, name);
        fixture.start();
        fixture.item(names.map((name) => update(name)), false);
        ask(fixture);
        return card(fixture);
      };

      test("a request that is the same in every field as the one resolved before it", () => surface(async (fixture) => {
        const old = begin(fixture, "file.txt");
        fixture.emit("serverRequest/resolved", { threadId: "thread", requestId: 7 });
        ask(fixture);
        const now = card(fixture);
        expect({ ...now, arrival: null }).toEqual({ ...old, arrival: null });
        await fails(fixture, old);
        await fails(fixture, undefined);
        await reply(fixture, "accept");
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
      }, setting));

      test("a request sent again while it waits is still the one the card showed", () => surface(async (fixture) => {
        const first = begin(fixture, "file.txt");
        ask(fixture);
        await reply(fixture, "accept", 7, first);
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
      }, setting));

      test("a missing or partial account of the request", () => surface(async (fixture) => {
        const { arrival, ...unmarked } = begin(fixture, "file.txt");
        const { item, ...unlisted } = card(fixture);
        for (const seen of [undefined, null, {}, unmarked, { arrival }, unlisted, { ...unlisted, item: null }, { ...unlisted, item: { changes: [] } }]) await fails(fixture, seen);
        await reply(fixture, "accept", 7, { ...unlisted, item: item as object });
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
      }, setting));

      test("a list of files that changed after the question: neither the old card nor the new list", () => surface(async (fixture) => {
        const seen = begin(fixture, "file.txt");
        fixture.item([update("file.txt"), update("other.txt")], false);
        await fails(fixture, seen);
        await fails(fixture, { ...seen, item: { changes: [update("file.txt"), update("other.txt")].map(({ path: name, kind }) => ({ path: name, kind })) } });
        fixture.item([update("file.txt")], false);
        await fails(fixture, seen);
        await reply(fixture, "decline", 7, seen);
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
      }, setting));

      test("an ordinary update whose card leaves the null move target out passes, a changed target does not", () => surface(async (fixture) => {
        const seen = begin(fixture, "file.txt");
        const as = (kind: object) => ({ ...seen, item: { changes: [{ path: "file.txt", kind }] } });
        expect(update("file.txt").kind).toEqual({ type: "update", move_path: null });
        await fails(fixture, as({ type: "update", move_path: "new.txt" }));
        await reply(fixture, "accept", 7, as({ type: "update" }));
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
      }, setting));

      test("a command, and a question nobody approves", () => surface(async (fixture) => {
        fixture.start();
        for (const [method, params, result] of [
          ["item/commandExecution/requestApproval", { threadId: "thread", turnId: "turn", itemId: "other", command: "ls" }, { decision: "accept" }],
          ["item/tool/requestUserInput", { threadId: "thread", turnId: "turn", itemId: "other", questions: [] }, { answers: {} }],
        ] as const) {
          fixture.child.emit({ id: 9, method, params });
          const old = card(fixture, 9);
          fixture.emit("serverRequest/resolved", { threadId: "thread", requestId: 9 });
          fixture.child.emit({ id: 9, method, params });
          const before = answers(fixture.child).length;
          for (const seen of [undefined, old]) await expect(send(fixture, { id: 9, result, seen })).rejects.toThrow(STRINGS.approvalReplaced);
          expect(answers(fixture.child)).toHaveLength(before);
          await send(fixture, { id: 9, result, seen: card(fixture, 9) });
          expect(answers(fixture.child).at(-1)).toEqual({ id: 9, result });
        }
      }, setting));
    });

    /** What an answer to each method looks like at the child, whatever is switched on in the editor. */
    describe.each([["native diffs on", enabled], ["native diffs off", null]] as const)("the answers each request takes: %s", (_name, setting) => {
      type Fixture = ReturnType<typeof withSurface>;
      const at = { threadId: "thread", turnId: "turn", itemId: "patch" };
      const older = { conversationId: "thread", callId: "patch" };
      const wanted = { network: { enabled: true }, fileSystem: { read: null, write: ["/srv/out"] } };
      const rule = { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["git", "status"] } };
      const host = (action: string, name = "files.example") => ({ applyNetworkPolicyAmendment: { network_policy_amendment: { host: name, action } } });
      const part = { type: "inputText", text: "done" };
      const empty = { action: "accept", content: {}, _meta: null };
      const olderAnswers = {
        refuse: [{ decision: "abort" }, { decision: { denied: { rejection: "no" } } }],
        take: [{ decision: "approved" }, { decision: "approved_for_session" }],
        not: [{ decision: "accept" }, { decision: "decline" }, { decision: "denied" }, { decision: "timed_out" }, { decision: "abort", permissions: wanted }, { decision: "approved_mcp_policy_amendment" },
          { decision: { denied: { rejection: "no" }, approved: {} } }, { decision: { denied: { rejection: "no", also: 1 } } }, { decision: { approved_execpolicy_amendment: { proposed_execpolicy_amendment: ["ls"] } } }],
      };
      interface Row { name: string; method: string; params: object; refuse: object[]; take: object[]; not: object[] }
      const rows: Row[] = [
        { name: "a file change", method: "item/fileChange/requestApproval", params: { ...at, startedAtMs: 1 },
          refuse: [{ decision: "decline" }, { decision: "cancel" }], take: [{ decision: "accept" }, { decision: "acceptForSession" }],
          not: [{}, { decision: "approved" }, { decision: "abort" }, { decision: "denied" }, { action: "decline" }, { permissions: {} }, { permissions: {}, scope: "turn" }, { decision: "decline", permissions: wanted },
            { decision: "decline", action: "accept" }, { decision: "accept", action: "decline" }, { decision: "decline", permissions: null }, rule, { decision: rule }, { decision: ["decline"] }] },
        { name: "a file change that takes one answer", method: "item/fileChange/requestApproval", params: { ...at, startedAtMs: 1, availableDecisions: ["accept", "decline"] },
          refuse: [{ decision: "cancel" }], take: [{ decision: "accept" }], not: [{ decision: "acceptForSession" }] },
        { name: "a file change that takes no approval", method: "item/fileChange/requestApproval", params: { ...at, startedAtMs: 1, availableDecisions: ["cancel"] },
          refuse: [{ decision: "decline" }], take: [], not: [{ decision: "accept" }, { decision: "acceptForSession" }] },
        { name: "a command", method: "item/commandExecution/requestApproval", params: { ...at, command: "git status", proposedExecpolicyAmendment: ["git", "status"], proposedNetworkPolicyAmendments: [{ host: "files.example", action: "allow" }, { host: "files.example", action: "deny" }] },
          refuse: [{ decision: "decline" }, { decision: "cancel" }], take: [{ decision: "accept" }, { decision: "acceptForSession" }, { decision: rule }, { decision: host("allow") }, { decision: host("deny") }],
          not: [{}, { decision: "denied" }, { decision: "abort" }, { permissions: {}, scope: "turn" }, { decision: "cancel", permissions: wanted }, { decision: host("allow", "other.example") }, { decision: { ...rule, ...host("deny") } },
            { decision: { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["git"] } } }, { decision: { acceptWithExecpolicyAmendment: { execpolicy_amendment: ["git", "status"], also: 1 } } }] },
        { name: "a command that takes one answer", method: "item/commandExecution/requestApproval", params: { ...at, command: "ls", proposedExecpolicyAmendment: ["git", "status"], availableDecisions: ["accept", "cancel"] },
          refuse: [{ decision: "decline" }, { decision: "cancel" }], take: [{ decision: "accept" }], not: [{ decision: "acceptForSession" }, { decision: rule }] },
        { name: "a command whose list has a rule", method: "item/commandExecution/requestApproval", params: { ...at, command: "ls", availableDecisions: [rule, "cancel"] },
          refuse: [{ decision: "cancel" }], take: [{ decision: rule }], not: [{ decision: "accept" }, { decision: host("allow") }] },
        { name: "permissions", method: "item/permissions/requestApproval", params: { ...at, environmentId: null, startedAtMs: 1, cwd: "/work", reason: null, permissions: wanted },
          refuse: [{ permissions: {}, scope: "turn" }, { permissions: {} }], take: [{ permissions: wanted, scope: "turn" }, { permissions: { network: { enabled: true } }, scope: "turn" }],
          not: [{}, { decision: "decline" }, { decision: "accept" }, { decision: "decline", permissions: wanted }, { decision: "decline", permissions: wanted, scope: "session" }, { decision: "decline", permissions: {}, scope: "turn" },
            { action: "cancel", permissions: wanted }, { permissions: wanted, scope: "session" }, { permissions: {}, scope: "session" }, { permissions: {}, scope: "turn", strictAutoReview: true },
            { permissions: { fileSystem: { read: null, write: ["/"] } }, scope: "turn" }, { permissions: { ...wanted, clipboard: true }, scope: "turn" }, { permissions: null, scope: "turn" }, { permissions: [], scope: "turn" }] },
        { name: "an older command", method: "execCommandApproval", params: { ...older, approvalId: null, command: ["ls", "-l"], cwd: "/work", reason: null, parsedCmd: [] }, ...olderAnswers },
        { name: "an older change", method: "applyPatchApproval", params: { ...older, fileChanges: { "a.ts": { type: "add", content: "x" }, "b.ts": { type: "update", unified_diff: "@@", move_path: null } }, reason: null, grantRoot: null }, ...olderAnswers },
        { name: "a form", method: "mcpServer/elicitation/request", params: { threadId: "thread", turnId: "turn", serverName: "s", mode: "form", _meta: null, message: "m", requestedSchema: { type: "object", properties: { decision: { type: "string" } } } },
          refuse: [{ action: "decline", content: null, _meta: null }, { action: "cancel", content: null, _meta: null }, { action: "decline" }], take: [empty, { ...empty, content: { decision: "deny" } }],
          not: [{}, { decision: "decline" }, { action: "decline", content: { decision: "allow" }, _meta: null }, { ...empty, _meta: { persist: "always" } }, { action: "decline", content: null, _meta: { persist: "always" } },
            { ...empty, content: { other: 1 } }, { ...empty, content: "x" }, { ...empty, decision: "decline" }] },
        { name: "a link", method: "mcpServer/elicitation/request", params: { threadId: "thread", turnId: null, serverName: "s", mode: "url", _meta: null, message: "m", url: "https://example.test", elicitationId: "e" },
          refuse: [{ action: "decline", content: null, _meta: null }], take: [empty, { ...empty, content: null }], not: [{ ...empty, content: { token: "x" } }] },
        { name: "an identity check", method: "mcpServer/elicitation/request", params: { threadId: "thread", turnId: null, serverName: "s", mode: "openai/userVerification", _meta: null, title: "t", description: "d", challenge: "c" },
          refuse: [{ action: "decline", content: null, _meta: null }], take: [], not: [empty] },
        { name: "a question", method: "item/tool/requestUserInput", params: { ...at, questions: [{ id: "q", header: "H", question: "Which?", options: null }], isBlocking: true },
          refuse: [], take: [{ answers: { q: { answers: ["user_note: this"] } } }, { answers: { q: { answers: [] } } }],
          not: [{}, { action: "decline" }, { decision: "decline" }, { answers: { other: { answers: [] } } }, { answers: { q: { answers: "x" } } }, { answers: {}, decision: "accept" }] },
        { name: "a tool call", method: "item/tool/call", params: { threadId: "thread", turnId: "turn", callId: "c", namespace: null, tool: "t", arguments: {} },
          refuse: [], take: [{ success: true, contentItems: [part] }, { success: false, contentItems: [part] }],
          not: [{}, { decision: "decline" }, { success: true }, { success: true, contentItems: [{ ...part, imageUrl: "x" }] }, { success: true, contentItems: [part], decision: "accept" }] },
        { name: "the time", method: "currentTime/read", params: { threadId: "thread" }, refuse: [], take: [{ currentTimeAt: 5 }], not: [{}, { decision: "decline" }, { currentTimeAt: "5" }, { currentTimeAt: 5, decision: "accept" }] },
        ...["account/chatgptAuthTokens/refresh", "attestation/generate", "something/new"].map((method) => ({ name: method, method, params: {}, refuse: [], take: [], not: [{}, { decision: "decline" }, { action: "decline" }, { permissions: {} }, { token: "x" }] })),
      ];
      const begin = (fixture: Fixture, { method, params }: Row) => {
        local(fixture, "file.txt");
        fixture.start();
        if (method === "item/fileChange/requestApproval") fixture.item([update("file.txt")], false);
        fixture.child.emit({ id: 7, method, params });
      };
      const error = { code: -32601, message: "no" };

      test.each(rows.flatMap((row) => row.refuse.map((result) => [row.name, JSON.stringify(result), row, result] as const)))("%s: a refusal passes without a word about its card: %s", (_row, _result, row, result) => surface(async (fixture) => {
        begin(fixture, row);
        await send(fixture, { id: 7, result });
        expect(answers(fixture.child)).toEqual([{ id: 7, result }]);
      }, setting));

      test.each(rows.map((row) => [row.name, row] as const))("%s: an error refuses, an error with a result beside it does not pass", (_row, row) => surface(async (fixture) => {
        begin(fixture, row);
        const seen = card(fixture);
        for (const result of [...row.take, ...row.refuse, {}]) await expect(send(fixture, { id: 7, result, error, seen })).rejects.toThrow();
        for (const bad of [null, "no", {}, { ...error, result: {} }]) await expect(send(fixture, { id: 7, error: bad, seen })).rejects.toThrow();
        expect(answers(fixture.child)).toEqual([]);
        await send(fixture, { id: 7, error });
        expect(answers(fixture.child)).toEqual([{ id: 7, error }]);
      }, setting));

      test.each(rows.flatMap((row) => row.take.map((result) => [row.name, JSON.stringify(result), row, result] as const)))("%s: a positive answer needs its card: %s", (_row, _result, row, result) => surface(async (fixture) => {
        begin(fixture, row);
        const seen = card(fixture);
        for (const bad of [undefined, {}, { ...seen, arrival: "other" }, { ...seen, method: "other" }, { ...seen, params: { other: 1 } }]) await expect(send(fixture, { id: 7, result, seen: bad })).rejects.toThrow(STRINGS.approvalReplaced);
        await expect(send(fixture, { id: 7, result, seen, method2: "x" })).rejects.toThrow(STRINGS.approvalNotOffered);
        expect(answers(fixture.child)).toEqual([]);
        await send(fixture, { id: 7, result, seen });
        expect(answers(fixture.child)).toEqual([{ id: 7, result }]);
      }, setting));

      test.each(rows.flatMap((row) => row.not.map((result) => [row.name, JSON.stringify(result), row, result] as const)))("%s: what is no answer to it does not pass, with its card or without: %s", (_row, _result, row, result) => surface(async (fixture) => {
        begin(fixture, row);
        for (const seen of [undefined, null, {}]) await expect(send(fixture, { id: 7, result, seen })).rejects.toThrow();
        await expect(send(fixture, { id: 7, result, seen: card(fixture) })).rejects.toThrow(STRINGS.approvalNotOffered);
        expect(answers(fixture.child)).toEqual([]);
        await send(fixture, { id: 7, error });
        expect(answers(fixture.child)).toHaveLength(1);
      }, setting));

      /** The request, the answer and the files of the cases that the panel's cards are held to, at the child. */
      type Shared = { name: string; method: string; params: Record<string, unknown>; changes?: unknown[]; ran?: string; approve: boolean; shown: { unshown: string[] } };
      const filled = (changes: unknown[]) => changes.map((entry) => (typeof entry === "object" && entry !== null ? { diff: "text", ...entry } : entry));
      test.each((APPROVAL_CASES as Shared[]).map((entry) => [entry.name, entry] as const))("a card's own case: %s", (_case, entry) => surface(async (fixture) => {
        fixture.start("t1", "u1");
        const params = { ...entry.params, threadId: "t1", turnId: "u1", itemId: "i1" };
        const about = { threadId: "t1", turnId: "u1" };
        if (entry.changes) fixture.emit("item/started", { ...about, item: { type: "fileChange", id: "i1", status: "inProgress", changes: filled(entry.changes) } });
        if (entry.ran) fixture.emit("item/started", { ...about, item: { type: "commandExecution", id: "i1", status: "inProgress", command: entry.ran } });
        fixture.child.emit({ id: 7, method: entry.method, params });
        const seen = { ...card(fixture), ...(entry.ran && !entry.params.command ? { item: { command: entry.ran } } : {}) };
        const accept = { id: 7, result: { decision: "accept" }, seen };
        if (entry.approve) await send(fixture, accept);
        else {
          const listed = entry.shown.unshown.every((field) => field === "availableDecisions");
          await expect(send(fixture, accept)).rejects.toThrow(listed && (entry.method === "item/fileChange/requestApproval" || !entry.shown.unshown.length) ? STRINGS.approvalNotOffered : STRINGS.approvalUnshown);
          expect(answers(fixture.child)).toEqual([]);
          await send(fixture, { id: 7, result: { decision: "decline" } });
        }
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: entry.approve ? "accept" : "decline" } }]);
      }, setting));

      test("a command that only its item says is the one its card showed", () => surface(async (fixture) => {
        fixture.start();
        const item = (command: string) => fixture.emit("item/started", { threadId: "thread", turnId: "turn", item: { type: "commandExecution", id: "patch", status: "inProgress", command } });
        item("ls");
        const params = { ...at, networkApprovalContext: { host: "files.example", protocol: "https" } };
        fixture.child.emit({ id: 7, method: "item/commandExecution/requestApproval", params });
        const accept = (command: string) => send(fixture, { id: 7, result: { decision: "accept" }, seen: { ...card(fixture), item: { command } } });
        await expect(accept("rm")).rejects.toThrow(STRINGS.approvalReplaced);
        item("rm");
        for (const command of ["ls", "rm"]) await expect(accept(command)).rejects.toThrow(STRINGS.approvalReplaced);
        expect(answers(fixture.child)).toEqual([]);
        await send(fixture, { id: 7, result: { decision: "accept" }, seen: { ...card(fixture), item: null } });
        expect(answers(fixture.child)).toHaveLength(1);
      }, setting));

      // #4227: an approval of a command or of permissions needs its item in progress, as one of a change does, by the rule
      // the panel's cards follow (desktop/ui/src/approval-scope.ts), also when the item is long forgotten. A refusal always goes.
      const step = (fixture: Fixture, method: "item/started" | "item/completed", item: object, id = "patch") =>
        fixture.emit(method, { threadId: "thread", turnId: "turn", item: { type: "commandExecution", id, command: "ls", ...item } });
      const asks = {
        command: { method: "item/commandExecution/requestApproval", params: { ...at, command: "ls" }, accept: { decision: "accept" }, decline: { decision: "decline" } },
        permissions: { method: "item/permissions/requestApproval", params: { ...at, environmentId: null, startedAtMs: 1, cwd: "/work", reason: null, permissions: wanted },
          accept: { permissions: wanted, scope: "turn" }, decline: { permissions: {}, scope: "turn" } },
      };
      type Asks = keyof typeof asks;
      const notRunning: [string, (fixture: Fixture) => void, "approvalOver" | "approvalNotRunning", Asks[]][] = [
        ["its state is missing", (fixture) => step(fixture, "item/started", {}), "approvalNotRunning", ["command", "permissions"]],
        ["its state is null", (fixture) => step(fixture, "item/started", { status: null }), "approvalNotRunning", ["command", "permissions"]],
        ["its state is no known word", (fixture) => step(fixture, "item/started", { status: "pending" }), "approvalNotRunning", ["command", "permissions"]],
        ["it says that it completed", (fixture) => step(fixture, "item/started", { status: "completed" }), "approvalOver", ["command", "permissions"]],
        ["it completed", (fixture) => step(fixture, "item/completed", { status: "completed" }), "approvalOver", ["command", "permissions"]],
        ["it failed", (fixture) => step(fixture, "item/completed", { status: "failed" }), "approvalOver", ["command", "permissions"]],
        ["it was declined", (fixture) => step(fixture, "item/completed", { status: "declined" }), "approvalOver", ["command", "permissions"]],
        ["it ended in progress", (fixture) => step(fixture, "item/completed", { status: "inProgress" }), "approvalOver", ["command", "permissions"]],
        ["it ended and began again", (fixture) => {
          step(fixture, "item/completed", { status: "completed" });
          step(fixture, "item/started", { status: "inProgress", command: "rm" });
        }, "approvalOver", ["command", "permissions"]],
        ["it is a change", (fixture) => fixture.item([update("file.txt")], false), "approvalNotRunning", ["command"]],
        ["it is a step of another kind", (fixture) => fixture.emit("item/started", { threadId: "thread", turnId: "turn", item: { type: "mcpToolCall", id: "patch", status: "inProgress" } }),
          "approvalNotRunning", ["command"]],
        ["it completed before many others began", (fixture) => {
          step(fixture, "item/completed", { status: "completed" });
          for (let other = 0; other < 300; other += 1) step(fixture, "item/started", { status: "inProgress" }, `other${other}`);
        }, "approvalOver", ["command", "permissions"]],
      ];
      test.each(notRunning.flatMap(([name, tell, why, kinds]) => kinds.map((kind) => [kind, name, tell, why] as const)))(
        "an approval of %s whose item is not in progress is refused, a refusal goes: %s", (kind, _name, tell, why) => surface(async (fixture) => {
          fixture.start();
          tell(fixture);
          const { method, params, accept, decline } = asks[kind];
          fixture.child.emit({ id: 7, method, params });
          await expect(send(fixture, { id: 7, result: accept, seen: card(fixture) })).rejects.toThrow(STRINGS[why]);
          expect(answers(fixture.child)).toEqual([]);
          await send(fixture, { id: 7, result: decline });
          expect(answers(fixture.child)).toEqual([{ id: 7, result: decline }]);
        }, setting));

      test.each(Object.keys(asks) as Asks[])("an approval of %s whose item ends after it was asked is refused, a refusal goes", (kind) => surface(async (fixture) => {
        fixture.start();
        step(fixture, "item/started", { status: "inProgress" });
        const { method, params, accept, decline } = asks[kind];
        fixture.child.emit({ id: 7, method, params });
        const seen = card(fixture);
        step(fixture, "item/completed", { status: "completed" });
        await expect(send(fixture, { id: 7, result: accept, seen })).rejects.toThrow(STRINGS.approvalOver);
        expect(answers(fixture.child)).toEqual([]);
        await send(fixture, { id: 7, result: decline });
        expect(answers(fixture.child)).toEqual([{ id: 7, result: decline }]);
      }, setting));

      test.each(Object.keys(asks) as Asks[])("an approval of %s whose item is in progress goes", (kind) => surface(async (fixture) => {
        fixture.start();
        step(fixture, "item/started", { status: "inProgress" });
        const { method, params, accept } = asks[kind];
        fixture.child.emit({ id: 7, method, params });
        await send(fixture, { id: 7, result: accept, seen: card(fixture) });
        expect(answers(fixture.child)).toEqual([{ id: 7, result: accept }]);
      }, setting));

      test.each<[string, (fixture: Fixture) => void, object]>([
        ["a change", (fixture) => {
          fixture.item([update("file.txt")], false, "unknown");
          ask(fixture, 7, { threadId: "unknown" });
        }, { decision: "accept" }],
        ["a move out of a file it can name", (fixture) => {
          fixture.item([{ ...update(local(fixture, "file.txt")), kind: { type: "update", move_path: "new.txt" } }], false, "unknown");
          ask(fixture, 7, { threadId: "unknown" });
        }, { decision: "accept" }],
        ["an older change", (fixture) => fixture.child.emit({
          id: 7, method: "applyPatchApproval", params: { conversationId: "unknown", callId: "patch", fileChanges: { "file.txt": { type: "delete", content: "x" } } },
        }), { decision: "approved" }],
      ])("files the host cannot name are not accepted, though the card's list is the item's: %s", (_case, request, result) => surface(async (fixture) => {
        request(fixture);
        await expect(send(fixture, { id: 7, result, seen: card(fixture) })).rejects.toThrow(STRINGS.approvalUnshown);
        expect(answers(fixture.child)).toEqual([]);
        await send(fixture, { id: 7, error });
        expect(answers(fixture.child)).toHaveLength(1);
      }, setting));

      let id = 100;
      /**
       * Asks about `file` in every place of a request that names one, both ways a change is asked about, and answers yes.
       * `good` names its file by itself. Where the yes is refused, a no still goes out.
       */
      const asksAbout = async (fixture: Fixture, thread: string, file: string, good: string, taken: boolean) => {
        const change = (from: string, to?: string) => ({ ...update(from), kind: { type: "update", ...(to === undefined ? {} : { move_path: to }) } });
        const lists: [string, ReturnType<typeof change>, object][] = [
          ["the file", change(file), {}], ["the file, moved away", change(file, good), {}], ["where a file goes", change(good, file), {}],
          // An empty one is no folder at all.
          ...(file ? [["the folder to write in", change(good), { grantRoot: file }] as [string, ReturnType<typeof change>, object]] : []),
        ];
        for (const [place, { path: from, kind, diff }, extra] of lists) {
          for (const old of [false, true]) {
            const itemId = `item-${++id}`;
            if (old) {
              fixture.child.emit({ id, method: "applyPatchApproval", params: { conversationId: thread, callId: itemId, fileChanges: { [from]: { ...kind, unified_diff: diff } }, ...extra } });
            } else {
              fixture.emit("item/started", { threadId: thread, turnId: "turn", item: { id: itemId, type: "fileChange", status: "inProgress", changes: [{ path: from, kind, diff }] } });
              ask(fixture, id, { threadId: thread, ...extra }, itemId);
            }
            const before = answers(fixture.child).length;
            const yes = { id, result: { decision: old ? "approved" : "accept" } };
            const outcome = await send(fixture, { ...yes, seen: card(fixture, id) }).then(() => "sent", (error: Error) => error.message);
            const about = `${place}, ${old ? "older" : "newer"} request`;
            // A list with an empty path is not read at all: such a request has no files to compare with either.
            if (taken) expect(outcome, about).toBe("sent");
            else expect([STRINGS.approvalUnshown, ...(file ? [] : [STRINGS.approvalReplaced])], about).toContain(outcome);
            if (!taken) await send(fixture, { id, error });
            expect(answers(fixture.child).slice(before), about).toEqual([taken ? yes : { id, error }]);
          }
        }
      };

      describe.each(Object.keys(FOLDERS) as Folder[])("paths on Windows, the thread's folder: %s", (folder) => {
        test.each(WINDOWS_PATHS)("%s: %j", (_name, file, names) => surface(async (fixture) => {
          const cwd = FOLDERS[folder];
          if (cwd !== null) fixture.start("on-windows", "turn", cwd);
          await asksAbout(fixture, "on-windows", file, "C:\\good.txt", names[folder] !== null);
        }, setting, "win32"));
      });

      test.each(UNCLEAR_FOLDERS)("paths on Windows, a folder that does not say where it is: %j", (cwd) => surface(async (fixture) => {
        fixture.start("on-windows", "turn", cwd);
        for (const file of ["a.txt", "C:a.txt", "\\a.txt", "/a.txt"]) await asksAbout(fixture, "on-windows", file, "C:\\good.txt", false);
      }, setting, "win32"));

      describe.each(PARTS)("paths on Windows, every name in one part: %s", (part) => {
        /** Each path in every place of a request, from a folder on drive C; then a thread whose folder has the name. */
        const everywhere = async (fixture: Fixture, name: string, taken: boolean) => {
          fixture.start("on-windows", "turn", "C:\\work");
          for (const file of [...startingPaths(part, name), ...leaningPaths(part, name)]) await asksAbout(fixture, "on-windows", file, "C:\\good.txt", taken);
          for (const [index, folder] of threadFolders(part, name).entries()) {
            fixture.start(`in-folder-${index}`, "turn", folder);
            for (const file of ["a.txt", "\\src\\a.txt"]) await asksAbout(fixture, `in-folder-${index}`, file, "D:\\good.txt", taken);
            await asksAbout(fixture, `in-folder-${index}`, "D:\\src\\a.txt", "D:\\good.txt", true);
          }
        };
        test.each(GOOD_NAMES[part])("taken with %j", (name) => surface((fixture) => everywhere(fixture, name, true), setting, "win32"));
        test.each(BAD_NAMES[part])("refused with %s: %j", (_fault, name) => surface((fixture) => everywhere(fixture, name, false), setting, "win32"));
      });

      test.each(GOOD_NAMES.server)("paths on Windows, no server is asked for a change that names it: %j", (name) => surface(async (fixture) => {
        const asked = askedServers();
        fixture.start("on-windows", "turn", "C:\\work");
        for (const file of startingPaths("server", name)) await asksAbout(fixture, "on-windows", file, "C:\\good.txt", true);
        fixture.start("in-folder", "turn", `\\\\${name}\\team`);
        await asksAbout(fixture, "in-folder", "a.txt", "D:\\good.txt", true);
        expect(asked).toEqual([]);
      }, setting, "win32"));

      test.each(BAD_DRIVES)("paths on Windows, no letter of a drive: %j", (file) => surface(async (fixture) => {
        fixture.start("on-windows", "turn", "C:\\work");
        await asksAbout(fixture, "on-windows", file, "C:\\good.txt", false);
        fixture.start("in-folder", "turn", file);
        await asksAbout(fixture, "in-folder", "a.txt", "C:\\good.txt", false);
      }, setting, "win32"));

      test.each<[string, string | null, boolean]>([
        ["a.txt", null, false], ["a.txt", "work", false], ["a.txt", "/work", true], ["/srv/a.txt", null, true], ["C:\\a.txt", null, false], ["C:a.txt", "/work", true],
      ])("paths on Linux and macOS: %j from %j", (file, cwd, taken) => surface(async (fixture) => {
        if (cwd !== null) fixture.start("elsewhere", "turn", cwd);
        await asksAbout(fixture, "elsewhere", file, "/good.txt", taken);
      }, setting, "linux"));
    });

    test("files the host cannot name are not accepted, with nothing unsaved anywhere", () => surface(async (fixture) => {
      // The thread was never announced, so a relative path has no folder.
      fixture.item([update("file.txt")], false, "unknown");
      ask(fixture, 7, { threadId: "unknown" });
      for (const decision of ["accept", "acceptForSession"]) {
        await expect(reply(fixture, decision)).rejects.toThrow(STRINGS.approvalUnshown);
      }
      expect(answers(fixture.child)).toEqual([]);
      const absolute = local(fixture, "file.txt");
      fixture.item([update(absolute)], false, "unknown");
      // The list came after the question, so it is another one's.
      await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalReplaced);
      ask(fixture, 7, { threadId: "unknown", startedAtMs: 2 });
      await reply(fixture, "accept");
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
    }));

    /** Whether a `when` clause of the manifest holds, for the few operators it uses. */
    const holds = (when: string, resource: string): boolean => when.split(" || ").some((all) => all.split(" && ").every((term) => {
      const scheme = resource.split(":")[0];
      const [left, operator, right] = /^(\S+)(?: (==|=~|in) (.+))?$/.exec(term)!.slice(1);
      if (operator === "==") return left === "resourceScheme" && scheme === right;
      if (operator === "=~") return left === "resourceScheme" && new RegExp(right.slice(1, -1)).test(scheme);
      if (operator === "in") return left === "resource" && ((contextKey(right) as string[] | undefined) ?? []).includes(resource);
      return contextKey(left) === true;
    }));
    /** The buttons above each group's open tab. The editor gives a diff of several files an address of its own, which no tab says. */
    const titles = () => window.tabGroups.all.map(({ activeTab }) => {
      const resource = activeTab?.input.textDiffs ? "multi-diff-editor:made-by-the-editor" : String(activeTab?.input.modified ?? activeTab?.input.uri);
      return (manifest.contributes.menus["editor/title"] as { command: string; when: string }[])
        .filter(({ when }) => holds(when, resource)).map(({ command }) => command);
    });
    const both = [ACCEPT_DIFF_COMMAND, DECLINE_DIFF_COMMAND];
    const above = () => Uri.from({ scheme: "multi-diff-editor", path: "made-by-the-editor" });

    test.each([["the left one", 0], ["the right one", 1]])("two groups with diffs of several files, active: %s", (_name, active) => surface(async (fixture) => {
      for (const name of ["a.txt", "b.txt", "c.txt"]) local(fixture, name);
      fixture.start("thread", "turn");
      fixture.start("thread-2", "turn");
      fixture.item([update("a.txt"), update("b.txt")], false);
      fixture.item([update("b.txt"), update("c.txt")], false, "thread-2", "turn");
      ask(fixture, 1);
      ask(fixture, 2, { threadId: "thread-2", availableDecisions: ["decline"] });
      await run(OPEN_DIFF_COMMAND);
      expect(titles()).toEqual([both]);
      registered.activeGroup = 1;
      const pick = vi.spyOn(window, "showQuickPick").mockImplementation(async (items: readonly unknown[]) => items.at(3) as never);
      await run(OPEN_DIFF_COMMAND);
      pick.mockRestore();
      registered.activeGroup = active;
      registered.tabsChanged.fire();
      expect(window.tabGroups.all.map(({ activeTab }) => activeTab!.input.textDiffs!.length)).toEqual([2, 2]);
      // Nothing says which of the two a button is above: neither has Accept, and a press answers nothing.
      expect(titles()).toEqual([[DECLINE_DIFF_COMMAND], [DECLINE_DIFF_COMMAND]]);
      for (const id of both) {
        registered.warnings.length = 0;
        await run(id, above());
        expect(registered.warnings).toEqual([STRINGS.approvalGone]);
      }
      expect(answers(fixture.child)).toEqual([]);
      // The right one goes: the left one's button answers for it, also while another tab beside it is active.
      registered.tabs.pop();
      registered.tabs.push({ isDirty: false, group: 1, input: { uri: Uri.file("/elsewhere.txt") } });
      registered.tabsChanged.fire();
      expect(titles()).toEqual([both, []]);
      await run(ACCEPT_DIFF_COMMAND, above());
      expect(answers(fixture.child)).toEqual([{ id: 1, result: { decision: "accept" } }]);
    }));

    test("a diff of several files that is not ours beside one that is: no Accept, and none sent", () => surface(async (fixture) => {
      for (const name of ["a.txt", "b.txt"]) local(fixture, name);
      fixture.start();
      fixture.item([update("a.txt"), update("b.txt")], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      registered.tabs.push({ isDirty: false, group: 1, input: { textDiffs: [{ original: Uri.file("/x"), modified: Uri.file("/y") }] } });
      registered.tabsChanged.fire();
      expect(titles()).toEqual([[DECLINE_DIFF_COMMAND], [DECLINE_DIFF_COMMAND]]);
      await run(ACCEPT_DIFF_COMMAND, above());
      expect(registered.warnings).toEqual([STRINGS.approvalGone]);
      expect(answers(fixture.child)).toEqual([]);
    }));

    test("an address that is no diff of ours answers nothing for the active tab", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      for (const uri of [Uri.file("/elsewhere.txt"), registered.tabs[0].input.original, null, "text"]) {
        for (const id of both) await run(id, uri);
      }
      expect(registered.warnings).toEqual(Array(8).fill(STRINGS.approvalGone));
      expect(answers(fixture.child)).toEqual([]);
    }));

    test("the diff answers the request it shows, and closes; the panel's later answer is refused", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      await run(OPEN_DIFF_COMMAND);
      await run(ACCEPT_DIFF_COMMAND);
      expect(answers(fixture.child)).toEqual([]);
      expect(registered.warnings).toEqual([STRINGS.approvalGone]);
      ask(fixture, "seven");
      expect(pendingKey()).toBe(true);
      const [, right] = registered.executions.find(({ id }) => id === "vscode.diff")!.args;
      registered.tabs.push({ isDirty: false, input: { uri: Uri.file("/elsewhere.txt") } });
      await run(ACCEPT_DIFF_COMMAND, right);
      expect(answers(fixture.child)).toEqual([{ id: "seven", result: { decision: "accept" } }]);
      expect(registered.tabs).toHaveLength(1);
      expect(pendingKey()).toBe(false);
      await expect(reply(fixture, "decline", "seven")).rejects.toThrow();
      await run(DECLINE_DIFF_COMMAND, right);
      expect(answers(fixture.child)).toHaveLength(1);
    }));

    test("an answer in the panel, or elsewhere, closes the diff", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      for (const settle of [
        () => reply(fixture, "decline"),
        async () => fixture.emit("serverRequest/resolved", { threadId: "thread", requestId: 7 }),
      ]) {
        ask(fixture);
        await run(OPEN_DIFF_COMMAND);
        expect(registered.tabs).toHaveLength(1);
        await settle();
        expect(registered.tabs).toEqual([]);
        expect(pendingKey()).toBe(false);
      }
    }));

    test("the diff's Accept waits for unsaved edits and follows the saved file", () => surface(async (fixture) => {
      const file = local(fixture, "file.txt", "before\nend\n");
      const editor = fixture.open("file.txt", "before\nend\n");
      fixture.start();
      fixture.item([{ ...update("file.txt"), diff: "@@ -1,2 +1,2 @@\n-before\n+after\n end\n" }], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      editor.type("before\nend\nmine\n");
      await run(ACCEPT_DIFF_COMMAND);
      expect(registered.warnings).toEqual([fillText(STRINGS.approvalDirty, { file })]);
      expect(answers(fixture.child)).toEqual([]);
      editor.save();
      const right = registered.tabs[0].input.modified!;
      expect(registered.providers.get(PROPOSED_SCHEME)!.provideTextDocumentContent(right)).toBe("after\nend\nmine\n");
      await run(ACCEPT_DIFF_COMMAND);
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
    }));

    test("bug #5900: decline_stale_preview_of_same_pending_request", () => surface(async (fixture) => {
      const file = local(fixture, "file.txt", "before\nend\n");
      fixture.start();
      fixture.item([{ ...update("file.txt"), diff: "@@ -1,2 +1,2 @@\n-before\n+after\n end\n" }], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      const right = registered.tabs[0].input.modified!;
      fs.writeFileSync(file, "before\nend\nby another program\n");
      await run(DECLINE_DIFF_COMMAND, right);
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
    }));

    test("a diff that is out of date is redrawn, not answered", () => surface(async (fixture) => {
      const file = local(fixture, "file.txt", "before\nend\n");
      fixture.start();
      fixture.item([{ ...update("file.txt"), diff: "@@ -1,2 +1,2 @@\n-before\n+after\n end\n" }], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      fs.writeFileSync(file, "before\nend\nby another program\n");
      await run(ACCEPT_DIFF_COMMAND);
      expect(registered.warnings).toEqual([STRINGS.approvalGone]);
      expect(answers(fixture.child)).toEqual([]);
      await run(ACCEPT_DIFF_COMMAND);
      expect(answers(fixture.child)).toHaveLength(1);
    }));

    /** Opens the first diff offered and presses its Accept, by the button above it or from the palette on the active tab. */
    async function pressAccept(byAddress: boolean) {
      registered.warnings.length = 0;
      await run(ACCEPT_DIFF_COMMAND, ...(byAddress ? [registered.tabs.at(-1)!.input.modified] : []));
      return [...registered.warnings];
    }
    const patched = (fixture: ReturnType<typeof withSurface>, changes: unknown, itemId = "patch") =>
      fixture.emit("item/fileChange/patchUpdated", { threadId: "thread", turnId: "turn", itemId, changes });
    /** The change begins as the server says it does, and its list is updated: only a change in progress takes an approval (#4227). */
    const begun = (fixture: ReturnType<typeof withSurface>, changes: unknown, itemId = "patch") => {
      fixture.emit("item/started", { threadId: "thread", turnId: "turn", item: { id: itemId, type: "fileChange", status: "inProgress", changes } });
      patched(fixture, changes, itemId);
    };

    describe("the cases every approval card is held to", () => {
      type Case = { name: string; method: string; params: Record<string, unknown>; changes?: unknown[]; approve: boolean; shown: { unshown: string[] } };
      const cases = (APPROVAL_CASES as Case[]).filter(({ method }) => method === "item/fileChange/requestApproval");
      /** The case's list with a diff in each entry that has room for one, so that only what the case is about is wrong. */
      const filled = (changes: unknown[]) => changes.map((entry) => {
        if (typeof entry !== "object" || entry === null) return entry;
        const type = (entry as { kind?: { type?: string } }).kind?.type;
        return { ...entry, diff: type === "add" ? "after\n" : type === "delete" ? "before\n" : update("x").diff };
      });
      const reason = ({ approve, shown }: Case) =>
        approve ? null : shown.unshown.some((field) => field !== "availableDecisions") ? STRINGS.approvalUnshown : STRINGS.approvalNotOffered;
      const setUp = (fixture: ReturnType<typeof withSurface>) => {
        fs.mkdirSync(path.join(fixture.root, "src"));
        for (const name of ["open.txt", "b.ts", "c.ts", "d.ts"]) local(fixture, name);
        fixture.start();
      };
      const here = (params: Record<string, unknown>) => ({ ...params, threadId: "thread", turnId: "turn" });

      test("there are cases of both kinds", () => {
        expect(cases.filter(({ approve }) => approve).length).toBeGreaterThan(2);
        expect(cases.filter(({ approve }) => !approve).length).toBeGreaterThan(20);
      });

      test.each(cases.map((entry) => [entry.name, entry] as const))("panel: %s", (_name, entry) => surface(async (fixture) => {
        setUp(fixture);
        if (entry.changes) begun(fixture, filled(entry.changes), "i1");
        ask(fixture, 7, here(entry.params), "i1");
        const refused = reason(entry);
        if (refused) {
          await expect(reply(fixture, "accept")).rejects.toThrow(refused);
          await expect(reply(fixture, "acceptForSession")).rejects.toThrow(refused);
          expect(answers(fixture.child)).toEqual([]);
        }
        const last = refused ? "decline" : "accept";
        await reply(fixture, last);
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: last } }]);
      }));

      // The case comes while a good diff of the same item is open, and that diff's own file stays in the list.
      describe.each([["title bar", false], ["diff", true]] as const)("%s", (_place, byAddress) => {
        test.each(cases.map((entry) => [entry.name, entry] as const))("%s", (_name, entry) => surface(async (fixture) => {
          setUp(fixture);
          begun(fixture, [update("open.txt")], "i1");
          ask(fixture, 1, {}, "i1");
          await run(OPEN_DIFF_COMMAND);
          expect(offered()).toEqual([[registered.tabs[0].input.modified!.toString()], true]);
          expect(await pressAccept(byAddress)).toEqual([]);
          expect(answers(fixture.child)).toEqual([{ id: 1, result: { decision: "accept" } }]);

          ask(fixture, 7, { ...here(entry.params), itemId: entry.changes ? "i1" : "i2" });
          await run(OPEN_DIFF_COMMAND);
          const listAtFault = entry.approve || entry.shown.unshown.includes("files");
          if (entry.changes && listAtFault) {
            patched(fixture, entry.changes.length ? [update("open.txt"), ...filled(entry.changes)] : [], "i1");
          }
          expect(offered()).toEqual([[], false]);
          // Without a list there is no diff of the change; with a good one this diff shows one file of it.
          const none = !entry.changes?.length;
          // A list the diff view cannot read either takes the diff itself away.
          const gone = none || !registered.providers.get(PROPOSED_SCHEME)!
            .provideTextDocumentContent(registered.tabs.at(-1)!.input.modified!).startsWith("after");
          if (entry.approve || !listAtFault) expect(gone).toBe(none);
          expect(await pressAccept(byAddress)).toEqual([gone ? STRINGS.approvalGone : reason(entry) ?? STRINGS.approvalPartial]);
          expect(answers(fixture.child)).toHaveLength(1);
        }));
      });
    });

    test.each([
      ["a command", { command: "ls" }], ["a folder", { cwd: "/work" }], ["a kind", { kind: "command" }],
      ["an approval id", { approvalId: "a1" }], ["an environment", { environmentId: "local" }],
      ["a host", { networkApprovalContext: { host: "files.example", protocol: "https" } }],
      ["permissions", { additionalPermissions: { network: { enabled: true } } }],
      ["command actions", { commandActions: [] }], ["a rule", { proposedExecpolicyAmendment: ["ls"] }],
      ["a reason that is no text", { reason: { text: "x" } }], ["a folder to write in that is no text", { grantRoot: ["/srv"] }],
      ["a folder to write in that is blank", { grantRoot: " " }],
    ])("a file change with what only another request has, or cannot be read, is not accepted: %s", (_name, extra) => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture, 7, extra);
      await run(OPEN_DIFF_COMMAND);
      expect(offered()).toEqual([[], false]);
      for (const byAddress of [true, false]) expect(await pressAccept(byAddress)).toEqual([STRINGS.approvalUnshown]);
      await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalUnshown);
      expect(answers(fixture.child)).toEqual([]);
      await run(DECLINE_DIFF_COMMAND);
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
    }));

    test.each([[true], [false]])("a newest list that cannot be read is said in the diff, which takes a decline only (by address: %s)", (byAddress) =>
      surface(async (fixture) => {
        local(fixture, "file.txt");
        fixture.start();
        fixture.item([update("file.txt")], false);
        ask(fixture, 7);
        await run(OPEN_DIFF_COMMAND);
        const sides = [registered.tabs[0].input.original!, registered.tabs[0].input.modified!];
        const texts = () => sides.map((side) => registered.providers.get(side.scheme)!.provideTextDocumentContent(side));
        expect(offered()).toEqual([[sides[1].toString()], true]);

        patched(fixture, [{ ...update("file.txt"), kind: { type: "swapped" } }], "patch");
        expect(texts()).toEqual([STRINGS.nativeDiffUnread, STRINGS.nativeDiffUnread]);
        expect(offered()).toEqual([[], false]);
        expect(await pressAccept(byAddress)).toEqual([STRINGS.approvalGone]);
        expect(answers(fixture.child)).toEqual([]);

        // A list that can be read again takes the text's place; what was asked before it takes no Accept any more.
        patched(fixture, [update("file.txt")], "patch");
        expect(texts()).toEqual(["before\n", "after\n"]);
        expect(offered()).toEqual([[], false]);
        expect(await pressAccept(byAddress)).toEqual([STRINGS.approvalReplaced]);

        patched(fixture, [{ ...update("file.txt"), kind: { type: "swapped" } }], "patch");
        registered.warnings.length = 0;
        await run(DECLINE_DIFF_COMMAND, ...(byAddress ? [sides[1]] : []));
        expect(registered.warnings).toEqual([]);
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
      }));

    test.each(["threadId", "turnId", "itemId"])("a request that does not name its %s is refused, not accepted, in the panel", (field) =>
      surface(async (fixture) => {
        local(fixture, "file.txt");
        fixture.start();
        fixture.item([update("file.txt")], false);
        ask(fixture, 7, { [field]: undefined });
        await run(OPEN_DIFF_COMMAND);
        expect(await pressAccept(true)).toEqual([STRINGS.approvalGone]);
        await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalUnshown);
        expect(answers(fixture.child)).toEqual([]);
        await reply(fixture, "decline");
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
        expect(pendingKey()).toBe(false);
      }));

    test.each<[string, object[], object]>([
      ["one file of several", [update("file.txt"), update("other.txt")], {}],
      ["a file and one outside the workspace", [update("file.txt"), update("/elsewhere/other.txt")], {}],
      ["the same file twice", [update("file.txt"), update("file.txt")], {}],
      ["a reason", [update("file.txt")], { reason: "to save" }],
      ["a folder to write in", [update("file.txt")], { grantRoot: "/granted" }],
      ["a deletion", [{ path: "file.txt", kind: { type: "delete" }, diff: "before\n" }], {}],
      ["a move", [{ ...update("file.txt"), kind: { type: "update", move_path: "new.txt" } }], {}],
      ["a move in the older spelling", [{ ...update("file.txt"), kind: { type: "update", movePath: "new.txt" } }], {}],
      ["a new file with nothing in it", [{ path: "new.txt", kind: { type: "add" }, diff: "" }], {}],
    ])("a diff that does not show the whole request has no Accept, and the panel has: %s", (name, changes, extra) =>
      surface(async (fixture) => {
        local(fixture, "file.txt");
        local(fixture, "other.txt");
        fixture.start();
        fixture.item(changes, false);
        ask(fixture, 7, extra);
        const modified = await openOne();
        expect(modified).toBeDefined();
        expect(offered()).toEqual([[], false]);
        for (const args of [[modified], []]) {
          registered.warnings.length = 0;
          await run(ACCEPT_DIFF_COMMAND, ...args);
          expect(registered.warnings).toEqual([STRINGS.approvalPartial]);
        }
        expect(answers(fixture.child)).toEqual([]);
        // Whether the change is in progress is read from a list in the spelling the server uses now (#4227): a move in
        // the older one is not read there, so the panel only declines it.
        const older = name === "a move in the older spelling";
        if (older) await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalNotRunning);
        const decision = older ? "decline" : "accept";
        await reply(fixture, decision);
        expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision } }]);
      }));

    /** Opens the diff of one file, the last one offered. */
    async function openOne() {
      const pick = vi.spyOn(window, "showQuickPick").mockImplementation(async (items: readonly unknown[]) => items.at(-1) as never);
      try {
        await run(OPEN_DIFF_COMMAND);
      } finally {
        pick.mockRestore();
      }
      return registered.tabs.at(-1)?.input.modified;
    }

    test("a diff that showed the whole request loses its Accept for good when the change grows", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      local(fixture, "other.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      const right = registered.tabs[0].input.modified!.toString();
      expect(offered()).toEqual([[right], true]);
      patched(fixture, [update("file.txt"), update("other.txt")]);
      expect(offered()).toEqual([[], false]);
      expect(await pressAccept(true)).toEqual([STRINGS.approvalPartial]);
      // The list the question came with was not the one shown in between.
      patched(fixture, [update("file.txt")]);
      expect(offered()).toEqual([[], false]);
      expect(await pressAccept(true)).toEqual([STRINGS.approvalReplaced]);
      expect(answers(fixture.child)).toEqual([]);
      ask(fixture, 7, { startedAtMs: 2 });
      await run(OPEN_DIFF_COMMAND);
      expect(await pressAccept(true)).toEqual([]);
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
    }));

    test("a diff that shows a newer text than the one asked about has no Accept", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      expect(offered()[1]).toBe(true);
      patched(fixture, [update("file.txt", "before", "something else")]);
      expect(offered()).toEqual([[], false]);
      for (const byAddress of [true, false]) expect(await pressAccept(byAddress)).toEqual([STRINGS.approvalReplaced]);
      expect(answers(fixture.child)).toEqual([]);
    }));

    test("a diff whose request a newer one about the same change has overtaken answers nothing", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      const old = card(fixture);
      ask(fixture, 8);
      await expect(reply(fixture, "accept", 7, old)).rejects.toThrow(STRINGS.approvalReplaced);
      await reply(fixture, "decline", 8);
      await run(OPEN_DIFF_COMMAND);
      expect(offered()).toEqual([[], false]);
      expect(answers(fixture.child)).toEqual([{ id: 8, result: { decision: "decline" } }]);
    }));

    test.each([
      ["a character that is not text", { ...update("file.txt"), diff: "@@ -1 +1 @@\n-before\n+other\0\n" }],
      ["more text than a diff takes", { ...update("file.txt"), diff: `@@ -1 +1 @@\n-before\n+${"x".repeat(6 * 1024 * 1024)}\n` }],
    ])("a diff that cannot show the newest change does not accept it for the one it shows: %s", (_name, newest) => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      expect(offered()[1]).toBe(true);
      patched(fixture, [newest]);
      expect(offered()).toEqual([[], false]);
      for (const byAddress of [true, false]) expect(await pressAccept(byAddress)).toEqual([STRINGS.approvalGone]);
      expect(answers(fixture.child)).toEqual([]);
      patched(fixture, [update("file.txt")]);
      expect(await pressAccept(true)).toEqual([STRINGS.approvalReplaced]);
      ask(fixture, 7, { startedAtMs: 2 });
      await run(OPEN_DIFF_COMMAND);
      expect(await pressAccept(true)).toEqual([]);
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "accept" } }]);
    }));

    test("a newer message about the change that names no turn takes Accept away until it is asked again", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      fixture.emit("item/fileChange/patchUpdated", { threadId: "thread", itemId: "patch", changes: [update("other.txt")] });
      expect(offered()).toEqual([[], false]);
      expect(await pressAccept(true)).toEqual([STRINGS.approvalUnshown]);
      await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalUnshown);
      patched(fixture, [update("file.txt")]);
      await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalReplaced);
      // What was known of the change is not known any more: it takes an approval once it is told in progress again (#4227).
      fixture.item([update("file.txt")], false);
      ask(fixture, 7, { startedAtMs: 2 });
      await reply(fixture, "accept");
      expect(answers(fixture.child)).toHaveLength(1);
    }));

    test("a move with two different targets is not accepted, and one named in both spellings is not read as in progress", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      const move = (move_path: string, movePath: string) => [{ ...update("file.txt"), kind: { type: "update", move_path, movePath } }];
      fixture.item(move("a.txt", "b.txt"), false);
      ask(fixture);
      await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalUnshown);
      fixture.item(move("a.txt", "a.txt"), false);
      ask(fixture, 7, { startedAtMs: 2 });
      // The editor names the file the same either way, but whether the change is in progress is read from a list in one
      // spelling only (#4227).
      await expect(reply(fixture, "accept")).rejects.toThrow(STRINGS.approvalNotRunning);
      await reply(fixture, "decline");
      expect(answers(fixture.child)).toEqual([{ id: 7, result: { decision: "decline" } }]);
    }));

    test("a restarted child's request with the same id is not answered by the old diff", () => surface(async (fixture) => {
      local(fixture, "file.txt");
      fixture.start();
      fixture.item([update("file.txt")], false);
      ask(fixture);
      await run(OPEN_DIFF_COMMAND);
      const old = registered.tabs[0].input.modified;
      await fixture.restart(true);
      expect(pendingKey()).toBe(false);
      const next = fixture.children[1];
      next.emit({ id: 7, method: "item/fileChange/requestApproval", params: { threadId: "thread", turnId: "turn", itemId: "patch" } });
      await run(ACCEPT_DIFF_COMMAND, old);
      expect(answers(fixture.child)).toEqual([]);
      expect(answers(next)).toEqual([]);
      expect(registered.warnings).toEqual([STRINGS.approvalGone]);
    }));

    test("a change that lands under unsaved edits warns, keeps them and compares with the disk", () => surface(async (fixture) => {
      const file = local(fixture, "file.txt");
      const editor = fixture.open("file.txt", "before\n");
      editor.type("unsaved");
      fixture.start();
      fixture.item([update("file.txt")], false);
      expect(registered.warnings).toEqual([]);
      fs.writeFileSync(file, "after\n");
      fixture.item([update("file.txt")], true);
      await vi.waitFor(() => expect(registered.executions.some(({ id }) => id === "vscode.diff")).toBe(true));
      expect(registered.warnings).toEqual([fillText(STRINGS.dirtyLanded, { files: file })]);
      const [disk, buffer] = registered.executions.find(({ id }) => id === "vscode.diff")!.args as Uri[];
      expect(registered.providers.get(BEFORE_SCHEME)!.provideTextDocumentContent(disk)).toBe("after\n");
      expect(buffer.fsPath).toBe(file);
      expect(editor.document.getText()).toBe("unsaved");
    }));
  });

  test("opens two read-only proposed sides, refreshes the stream, and rejects unissued URIs", async () => {
    const fixture = withSurface(enabled);
    try {
      fs.writeFileSync(path.join(fixture.root, "file.txt"), "before\n");
      fixture.start();
      fixture.item([update("file.txt")], false);
      await registered.commands.get(OPEN_DIFF_COMMAND)?.();
      const opened = registered.executions.find(({ id }) => id === "vscode.diff");
      expect(opened).toBeDefined();
      const [left, right] = opened!.args as Uri[];
      expect([left.scheme, right.scheme]).toEqual([BEFORE_SCHEME, PROPOSED_SCHEME]);
      const provider = registered.providers.get(PROPOSED_SCHEME)!;
      expect(registered.providers.get(BEFORE_SCHEME)?.provideTextDocumentContent(left)).toBe("before\n");
      expect(provider.provideTextDocumentContent(right)).toBe("after\n");
      expect(() => provider.provideTextDocumentContent(Uri.from({
        path: "/different.txt", scheme: PROPOSED_SCHEME, query: right.query,
      }))).toThrow();
      const changed = vi.fn();
      const changedBefore = vi.fn();
      provider.onDidChange?.(changed);
      registered.providers.get(BEFORE_SCHEME)?.onDidChange?.(changedBefore);
      fixture.emit("item/fileChange/patchUpdated", {
        threadId: "thread", turnId: "turn", itemId: "patch", changes: [update("file.txt", "before", "new proposal")],
      });
      expect(provider.provideTextDocumentContent(right)).toBe("new proposal\n");
      expect(changed).toHaveBeenCalledExactlyOnceWith(right);
      expect(changedBefore).not.toHaveBeenCalled();
      expect(registered.edits).toEqual([]);
      expect(fs.readFileSync(path.join(fixture.root, "file.txt"), "utf8")).toBe("before\n");
    } finally {
      fixture.dispose();
    }
  });

  test("only a completed turn can undo in the open editor after confirmation", async () => {
    const fixture = withSurface(enabled);
    try {
      const file = path.join(fixture.root, "file.txt");
      fs.writeFileSync(file, "after\n");
      const editor = fixture.open("file.txt", "after\n");
      fixture.start();
      fixture.item([update("file.txt")], true);
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("after\n");
      fixture.finish("failed");
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("after\n");
      fixture.start("thread", "success");
      fixture.item([update("file.txt")], true, "thread", "success");
      fixture.finish("completed", "thread", "success");
      await registered.commands.get(OPEN_DIFF_COMMAND)?.();
      const opened = registered.executions.find(({ id }) => id === "vscode.diff");
      expect(opened).toBeDefined();
      const [left, right] = opened!.args as Uri[];
      expect(registered.providers.get(BEFORE_SCHEME)?.provideTextDocumentContent(left)).toBe("before\n");
      expect(registered.providers.get(PROPOSED_SCHEME)?.provideTextDocumentContent(right)).toBe("after\n");
      registered.confirm = false;
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("after\n");
      registered.confirm = true;
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("before\n");
      expect(editor.document.isDirty).toBe(true);
      expect(fs.readFileSync(file, "utf8")).toBe("after\n");
      expect(registered.edits).toEqual([]);
      const version = editor.document.version;
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.version).toBe(version);
    } finally {
      fixture.dispose();
    }
  });

  test("a thread in the second folder has a native diff and undo (#6076)", async () => {
    const fixture = withSurface(enabled);
    try {
      const second = path.join(fixture.temp, "second");
      fs.mkdirSync(second);
      fs.writeFileSync(path.join(second, ".git"), "");
      registered.workspaceFolders!.push({ uri: Uri.file(second) });
      const file = path.join(second, "edit.txt");
      fs.writeFileSync(file, "after\n");
      const editor = new TextEditor(Uri.file(file), "after\n");
      registered.editors.push(editor);
      fixture.start("second-thread", "second-turn", second);
      fixture.item([update("edit.txt")], true, "second-thread", "second-turn");
      fixture.finish("completed", "second-thread", "second-turn");

      await registered.commands.get(OPEN_DIFF_COMMAND)?.();
      const opened = registered.executions.find(({ id }) => id === "vscode.diff");
      expect(opened).toBeDefined();
      const [left, right] = opened!.args as Uri[];
      expect(registered.providers.get(BEFORE_SCHEME)?.provideTextDocumentContent(left)).toBe("before\n");
      expect(registered.providers.get(PROPOSED_SCHEME)?.provideTextDocumentContent(right)).toBe("after\n");
      registered.confirm = true;
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("before\n");
    } finally {
      fixture.dispose();
    }
  });

  test("undo restores unopened and background files and reports distinct skips", async () => {
    const fixture = withSurface(enabled);
    try {
      const local = (file: string) => path.join(fixture.root, file);
      const outside = path.join(fixture.temp, "outside.txt");
      for (const file of [outside, ...["ok", "closed", "background", "dirty", "changed", "added", "moved"].map((name) => local(name + ".txt"))]) {
        fs.writeFileSync(file, "after\n");
      }
      // Without the right to link a file, a linked folder stands at the name: the undo refuses any link there.
      if (canLinkFiles()) fs.symlinkSync(outside, local("link.txt"));
      else fs.symlinkSync(fixture.temp, local("link.txt"), "junction");
      const ok = fixture.open("ok.txt", "after\n");
      const background = new TextEditor(Uri.file(local("background.txt")), "after\n");
      registered.backgroundEditors.push(background);
      const dirty = fixture.open("dirty.txt", "after\n");
      dirty.type("unsaved");
      const changed = fixture.open("changed.txt", "after\n");
      fixture.open("moved.txt", "after\n");
      fixture.start();
      fixture.item([
        update(outside), update("../outside.txt"), update("link.txt"), update("ok.txt"), update("closed.txt"), update("background.txt"),
        update("dirty.txt"), update("changed.txt"),
        { path: "added.txt", kind: { type: "add" }, diff: "after\n" },
        { path: "deleted.txt", kind: { type: "delete" }, diff: "deleted contents\r\n" },
        { ...update("old.txt"), kind: { type: "update", move_path: "moved.txt" } },
      ], true);
      fixture.turnDiff(["added.txt", "added.txt", true], ["old.txt", "moved.txt"]);
      fixture.finish();
      fs.writeFileSync(local("changed.txt"), "after\nadditional edit\n");
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(ok.document.getText()).toBe("before\n");
      expect(background.document.getText()).toBe("before\n");
      const visibleEditor = (file: string) => {
        const uri = Uri.file(local(file)).toString();
        return registered.editors.find(({ document }) => document.uri.toString() === uri);
      };
      expect(visibleEditor("closed.txt")?.document.getText()).toBe("before\n");
      expect(fs.readFileSync(local("closed.txt"), "utf8")).toBe("after\n");
      expect(fs.readFileSync(local("background.txt"), "utf8")).toBe("after\n");
      expect(dirty.document.getText()).toBe("unsaved");
      expect(changed.document.getText()).toBe("after\n");
      expect(fs.readFileSync(outside, "utf8")).toBe("after\n");
      // The file the turn made is gone, the one it deleted is back byte for byte, and the moved one has
      // its name again, with its edit undone in the editor for review.
      expect(fs.existsSync(local("added.txt"))).toBe(false);
      expect(fs.readFileSync(local("deleted.txt"), "utf8")).toBe("deleted contents\r\n");
      expect(fs.existsSync(local("moved.txt"))).toBe(false);
      expect(fs.readFileSync(local("old.txt"), "utf8")).toBe("after\n");
      expect(visibleEditor("old.txt")?.document.getText()).toBe("before\n");
      for (const name of ["outside", "link", "dirty", "changed"]) {
        expect(registered.warnings.at(-1)).toContain(name + ".txt");
      }
      const warning = registered.warnings.at(-1);
      expect(warning).not.toContain("closed.txt");
      expect(warning).not.toContain("background.txt");
      for (const name of ["added", "deleted", "old", "moved"]) expect(warning).not.toContain(name + ".txt");
      expect(warning).toContain(`dirty.txt (${STRINGS.nativeUndoDirty})`);
      expect(warning).toContain(`changed.txt (${STRINGS.nativeUndoChanged})`);
    } finally {
      fixture.dispose();
    }
  });

  test("undo asks, skips and reports in the editor's language", async () => {
    registered.language = "de";
    const german = stringsFor("de");
    const fixture = withSurface(enabled);
    try {
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(registered.warnings.at(-1)).toBe(german.nativeUndoUnavailable);
      // A name with a placeholder in it is a name.
      const name = "{files}.txt";
      const file = path.join(fixture.root, name);
      fs.writeFileSync(file, "after\n");
      fixture.start();
      fixture.item([update(name)], true);
      fixture.finish();
      fs.writeFileSync(file, "later\n");
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      const [asked, told] = registered.warnings.slice(-2);
      expect(asked).toMatch(new RegExp(`^${german.nativeUndoTurn.replace("?", "\\?").replace("{id}", ".+")}$`));
      expect(told).toBe(german.nativeUndoSkipped.replace("{files}", () => `${name} (${german.nativeUndoChanged})`));
    } finally {
      fixture.dispose();
    }
  });

  test("undo skips Auto Save and respects the editor model version at application", async () => {
    const fixture = withSurface(enabled);
    try {
      const file = path.join(fixture.root, "file.txt");
      fs.writeFileSync(file, "after\n");
      const editor = fixture.open("file.txt", "after\n");
      fixture.start();
      fixture.item([update("file.txt")], true);
      fixture.finish();
      registered.configuration.set("files.autoSave", "afterDelay");
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("after\n");
      expect(registered.warnings.at(-1)).toContain(`file.txt (${STRINGS.nativeUndoAutoSave})`);
      registered.configuration.set("files.autoSave", "off");
      editor.beforeApply = () => editor.type("new editor text\n");
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("new editor text\n");
      expect(registered.warnings.at(-1)).toBe(STRINGS.nativeUndoFailed);
      expect(registered.edits).toEqual([]);
      expect(fs.readFileSync(file, "utf8")).toBe("after\n");
    } finally {
      fixture.dispose();
    }
  });

  test.each(["disk changed", "child replaced", "Auto Save enabled"])(
    "undo revalidates after showing a previously unopened editor (%s)", async (change) => {
      const fixture = withSurface(enabled);
      const show = window.showTextDocument.bind(window);
      const spy = vi.spyOn(window, "showTextDocument").mockImplementation(async (doc) => {
        const editor = await show(doc);
        if (change === "disk changed") fs.writeFileSync(doc.uri.fsPath, "changed on disk\n");
        if (change === "child replaced") await fixture.restart(true);
        if (change === "Auto Save enabled") registered.configuration.set("files.autoSave", "afterDelay");
        return editor;
      });
      try {
        fs.writeFileSync(path.join(fixture.root, "file.txt"), "after\n");
        fixture.start();
        fixture.item([update("file.txt")], true);
        fixture.finish();
        await registered.commands.get(UNDO_TURN_COMMAND)?.();
        expect(spy).toHaveBeenCalledOnce();
        expect(registered.editors[0].document.getText()).toBe("after\n");
        expect(registered.editors[0].document.isDirty).toBe(false);
        const reason = {
          "disk changed": STRINGS.nativeUndoChanged,
          "child replaced": STRINGS.nativeUndoInterrupted,
          "Auto Save enabled": STRINGS.nativeUndoAutoSave,
        }[change];
        expect(registered.warnings.at(-1)).toContain(`file.txt (${reason})`);
      } finally {
        spy.mockRestore();
        fixture.dispose();
      }
    },
  );

  test("undo leaves created, deleted and moved files that changed since the turn", async () => {
    const fixture = withSurface(enabled);
    try {
      const local = (file: string) => path.join(fixture.root, file);
      for (const file of ["added.txt", "open.txt", "moved.txt", "taken-new.txt"]) fs.writeFileSync(local(file), "after\n");
      const open = fixture.open("open.txt", "after\n");
      fixture.start();
      fixture.item([
        { path: "added.txt", kind: { type: "add" }, diff: "after\n" },
        { path: "open.txt", kind: { type: "add" }, diff: "after\n" },
        { path: "deleted.txt", kind: { type: "delete" }, diff: "old\n" },
        { ...update("old.txt"), kind: { type: "update", move_path: "moved.txt" } },
        { ...update("taken.txt"), kind: { type: "update", move_path: "taken-new.txt" } },
      ], true);
      fixture.turnDiff(["added.txt", "added.txt", true], ["open.txt", "open.txt", true],
        ["old.txt", "moved.txt"], ["taken.txt", "taken-new.txt"]);
      fixture.finish();
      fs.writeFileSync(local("added.txt"), "mine\n");
      open.type("unsaved");
      fs.writeFileSync(local("deleted.txt"), "mine\n");
      fs.writeFileSync(local("moved.txt"), "mine\n");
      fs.writeFileSync(local("taken.txt"), "mine\n");
      const files = () => Object.fromEntries(fs.readdirSync(fixture.root).map((file) => [file, fs.readFileSync(local(file), "utf8")]));
      const before = files();
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(files()).toEqual(before);
      expect(registered.edits).toEqual([]);
      const warning = registered.warnings.at(-1);
      for (const file of ["added.txt", "deleted.txt", "old.txt", "moved.txt", "taken.txt", "taken-new.txt"]) {
        expect(warning).toContain(`${file} (${STRINGS.nativeUndoChanged})`);
      }
      expect(warning).toContain(`open.txt (${STRINGS.nativeUndoDirty})`);
    } finally {
      fixture.dispose();
    }
  });

  test("undo of a move with an edit needs Auto Save off before it touches the file; a plain move does not", async () => {
    const fixture = withSurface(enabled);
    try {
      const local = (file: string) => path.join(fixture.root, file);
      fixture.start();
      const moves = [
        { ...update("edited.txt"), kind: { type: "update", move_path: "edited-new.txt" } },
        { path: "plain.txt", kind: { type: "update", move_path: "plain-new.txt" }, diff: "\n\nMoved to: plain-new.txt" },
      ];
      // The turn's diff says nothing about a plain move: that its target was free is seen before the move.
      fixture.item(moves, false);
      fs.writeFileSync(local("edited-new.txt"), "after\n");
      fs.writeFileSync(local("plain-new.txt"), "same\n", { mode: 0o755 });
      fixture.item(moves, true);
      fixture.finish();
      registered.configuration.set("files.autoSave", "afterDelay");
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(fs.readdirSync(fixture.root).filter((file) => file !== ".git").sort()).toEqual(["edited-new.txt", "plain.txt"]);
      // Windows keeps no executable bit.
      if (process.platform !== "win32") expect(fs.statSync(local("plain.txt")).mode & 0o777).toBe(0o755);
      expect(registered.warnings.at(-1)).toContain(`edited.txt (${STRINGS.nativeUndoAutoSave})`);
    } finally {
      fixture.dispose();
    }
  });

  test.each([
    ["the turn's diff shows the earlier text", true, STRINGS.nativeUndoReplaced],
    ["nothing shows whether they were there", false, STRINGS.nativeUndoMaybeReplaced],
  ])("undo keeps files the agent added or moved over: %s", async (_name, shown, reason) => {
    const fixture = withSurface(enabled);
    try {
      const local = (file: string) => path.join(fixture.root, file);
      // The working folder is below the repository, and the diff names files from the repository.
      fs.rmSync(local(".git"));
      fs.mkdirSync(path.join(fixture.temp, ".git"));
      fs.writeFileSync(local("notes.txt"), "mine\n");
      fs.writeFileSync(local("target.txt"), "mine too\n");
      const changes = [
        { path: "notes.txt", kind: { type: "add" }, diff: "after\n" },
        { ...update("source.txt"), kind: { type: "update", move_path: "target.txt" } },
        { path: "made.txt", kind: { type: "add" }, diff: "after\n" },
      ];
      fixture.start();
      fixture.item(changes, false);
      for (const file of ["notes.txt", "target.txt", "made.txt"]) fs.writeFileSync(local(file), "after\n");
      fixture.item(changes, true);
      if (shown) {
        fixture.turnDiff(["workspace/notes.txt", "workspace/notes.txt"], ["workspace/source.txt", "workspace/source.txt"],
          ["workspace/target.txt", "workspace/target.txt"], ["workspace/made.txt", "workspace/made.txt", true]);
      }
      fixture.finish();
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(fs.readdirSync(fixture.root).sort()).toEqual(["notes.txt", "target.txt"]);
      expect(fs.readFileSync(local("notes.txt"), "utf8")).toBe("after\n");
      expect(fs.readFileSync(local("target.txt"), "utf8")).toBe("after\n");
      const warning = registered.warnings.at(-1);
      expect(warning).toContain(`notes.txt (${reason})`);
      expect(warning).toContain(`target.txt (${reason})`);
      expect(warning).toContain(`source.txt (${STRINGS.nativeUndoLinked})`);
      expect(warning).not.toContain("made.txt");
    } finally {
      fixture.dispose();
    }
  });

  test("undo says so when the editor does not apply a file change", async () => {
    const fixture = withSurface(enabled);
    const spy = vi.spyOn(workspace, "applyEdit").mockResolvedValue(false);
    try {
      fs.writeFileSync(path.join(fixture.root, "added.txt"), "after\n");
      fixture.start();
      fixture.item([{ path: "added.txt", kind: { type: "add" }, diff: "after\n" }], true);
      fixture.turnDiff(["added.txt", "added.txt", true]);
      fixture.finish();
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(registered.warnings.at(-1)).toBe(STRINGS.nativeUndoFailed);
    } finally {
      spy.mockRestore();
      fixture.dispose();
    }
  });

  test.each([
    ["every line", "before\r\n", "after\n", "@@ -1 +1 @@\n-before\r\n+after\n"],
    ["one line", "a\r\nb\r\nc\r\n", "a\r\nB\nc\r\n", "@@ -1,3 +1,3 @@\n a\r\n-b\r\n+B\n c\r\n"],
    ["a streamed chunk", "a\r\nb\r\nc\r\n", "a\r\nB\nc\r\n", "@@ -1,3 +1,3 @@\n a\r\n-b\r\n+B\n c\r\n", "@@ a\n-b\n+B\n c\n"],
  ])("preview and undo keep a CRLF file the agent wrote LF lines into (%s)", async (_name, before, after, diff, streamed) => {
    const fixture = withSurface(enabled);
    try {
      const file = path.join(fixture.root, "file.txt");
      const change = { ...update("file.txt"), diff };
      fs.writeFileSync(file, before);
      fixture.start();
      fixture.item([{ ...change, diff: streamed ?? diff }], false);
      await registered.commands.get(OPEN_DIFF_COMMAND)?.();
      const [left, right] = registered.executions.find(({ id }) => id === "vscode.diff")!.args as Uri[];
      expect(registered.providers.get(BEFORE_SCHEME)?.provideTextDocumentContent(left)).toBe(before);
      expect(registered.providers.get(PROPOSED_SCHEME)?.provideTextDocumentContent(right)).toBe(after);
      fs.writeFileSync(file, after);
      // The editor opens a file of mixed endings with the one most lines have.
      const editor = fixture.open("file.txt", after.includes("\r\n") ? after.replace(/\r?\n/g, "\r\n") : after);
      fixture.item([change], true);
      fixture.finish();
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe(before);
      expect(editor.document.isDirty).toBe(true);
      expect(fs.readFileSync(file, "utf8")).toBe(after);
    } finally {
      fixture.dispose();
    }
  });

  test("undo declines a file whose original mixed its line endings", async () => {
    const fixture = withSurface(enabled);
    try {
      const file = path.join(fixture.root, "file.txt");
      fs.writeFileSync(file, "after\nend\n");
      const editor = fixture.open("file.txt", "after\nend\n");
      fixture.start();
      fixture.item([{ ...update("file.txt"), diff: "@@ -1,2 +1,2 @@\n-before\n-end\r\n+after\n+end\n" }], true);
      fixture.finish();
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(registered.warnings.at(-1)).toContain(`file.txt (${STRINGS.nativeUndoLineEndings})`);
      expect(editor.document.isDirty).toBe(false);
    } finally {
      fixture.dispose();
    }
  });

  // bug #5631: the session drops turns when the workspace root uses a directory alias.
  test("workspace_alias_keeps_native_diff_and_undo", async () => {
    const fixture = withSurface(enabled, undefined, undefined, undefined, true);
    try {
      const file = path.join(fixture.root, "file.txt");
      fs.writeFileSync(file, "before\n");
      fixture.start();
      fixture.item([update(file)], false);
      await registered.commands.get(OPEN_DIFF_COMMAND)!();
      const opened = registered.executions.find(({ id }) => id === "vscode.diff");
      expect(opened).toBeDefined();
      const [left, right] = opened!.args as Uri[];
      expect(registered.providers.get(BEFORE_SCHEME)?.provideTextDocumentContent(left)).toBe("before\n");
      expect(registered.providers.get(PROPOSED_SCHEME)?.provideTextDocumentContent(right)).toBe("after\n");

      fs.writeFileSync(file, "after\n");
      const editor = fixture.open("file.txt", "after\n");
      fixture.item([update(file)], true);
      fixture.finish();
      await registered.commands.get(UNDO_TURN_COMMAND)!();
      expect(editor.document.getText()).toBe("before\n");
    } finally {
      fixture.dispose();
    }
  });

  test("a thread named by the real path of an aliased workspace folder keeps its native diff (#5631, #6076)", async () => {
    const fixture = withSurface(enabled, undefined, undefined, undefined, true);
    try {
      const real = fs.realpathSync(fixture.root);
      expect(real).not.toBe(fixture.root);
      fs.writeFileSync(path.join(real, "file.txt"), "before\n");
      fixture.start("thread", "turn", real);
      fixture.item([update("file.txt")], false);
      await registered.commands.get(OPEN_DIFF_COMMAND)!();
      expect(registered.executions.map(({ id }) => id)).toContain("vscode.diff");
    } finally {
      fixture.dispose();
    }
  });

  test("workspace_alias_retargeted_fails_closed", async () => {
    const fixture = withSurface(enabled, undefined, undefined, undefined, true);
    try {
      const file = path.join(fixture.root, "file.txt");
      fs.writeFileSync(file, "before\n");
      fixture.start();
      fixture.item([update(file)], false);
      fs.writeFileSync(file, "after\n");
      const editor = fixture.open("file.txt", "after\n");
      fixture.item([update(file)], true);
      fixture.finish();
      const other = path.join(fixture.temp, "other");
      fs.mkdirSync(path.join(other, "workspace"), { recursive: true });
      fs.writeFileSync(path.join(other, "workspace", "file.txt"), "after\n");
      const alias = path.dirname(fixture.root);
      fs.unlinkSync(alias);
      fs.symlinkSync(other, alias, "junction");
      await registered.commands.get(UNDO_TURN_COMMAND)!();
      expect(editor.document.getText()).toBe("after\n");
      expect(fs.readFileSync(path.join(fixture.temp, "workspace", "file.txt"), "utf8")).toBe("after\n");
      expect(fs.readFileSync(path.join(other, "workspace", "file.txt"), "utf8")).toBe("after\n");
    } finally {
      fixture.dispose();
    }
  });

  test("native preview and undo retain matching CRLF line endings", async () => {
    const fixture = withSurface(enabled);
    try {
      const file = path.join(fixture.root, "file.txt");
      const change = { ...update("file.txt"), diff: "@@ -1 +1 @@\n-before\r\n+after\r\n" };
      fs.writeFileSync(file, "before\r\n");
      fixture.start();
      fixture.item([change], false);
      await registered.commands.get(OPEN_DIFF_COMMAND)?.();
      const opened = registered.executions.find(({ id }) => id === "vscode.diff");
      const [left, right] = opened!.args as Uri[];
      expect(registered.providers.get(BEFORE_SCHEME)?.provideTextDocumentContent(left)).toBe("before\r\n");
      expect(registered.providers.get(PROPOSED_SCHEME)?.provideTextDocumentContent(right)).toBe("after\r\n");
      fs.writeFileSync(file, "after\r\n");
      const editor = fixture.open("file.txt", "after\r\n");
      fixture.item([change], true);
      fixture.finish();
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("before\r\n");
      expect(fs.readFileSync(file, "utf8")).toBe("after\r\n");
    } finally {
      fixture.dispose();
    }
  });

  describe("the files of a Windows child", () => {
    const ROOT = "c:\\ws";
    /**
     * The real session on Windows, by the system handed to it: Windows paths, and a disk that has only the folder
     * `C:\ws`, which is `disk` here. As on Windows, Node finds a path without its drive by the folder of the process.
     */
    async function onWindows(check: (fixture: ReturnType<typeof withSurface>, disk: string) => Promise<void>) {
      const disk = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "ragon-windows-disk-")));
      const win = path.win32;
      const real = (file: string) => {
        const inside = /^c:\\ws(?:\\(.*))?$/i.exec(win.normalize(file));
        if (!inside) throw Object.assign(new Error(`ENOENT: ${file}`), { code: "ENOENT" });
        return path.join(disk, ...(inside[1] ?? "").split("\\"));
      };
      const system: DiffSystem = {
        windows: true,
        path: { ...win, resolve: (...parts) => win.resolve("C:\\ws", ...parts) },
        lstat: (file) => fs.lstatSync(real(file), { bigint: true }),
        realpath: (file) => win.join("C:\\ws", path.relative(disk, fs.realpathSync.native(real(file))).split(path.sep).join("\\")),
        exists: (file) => /^c:\\ws(?:\\|$)/i.test(file) && fs.existsSync(real(file)),
        open: (file, flags) => fs.openSync(real(file), flags),
      };
      for (const folder of ["src", "lib"]) {
        fs.mkdirSync(path.join(disk, folder));
        fs.writeFileSync(path.join(disk, folder, "a.txt"), "before\n");
      }
      fs.writeFileSync(path.join(disk, ".git"), "");
      const fixture = withSurface(enabled, "win32", { root: ROOT, system });
      try {
        await check(fixture, disk);
      } finally {
        fixture.dispose();
        fs.rmSync(disk, { recursive: true, force: true });
      }
    }
    const openFile = (file: string, text: string) => {
      const editor = new TextEditor(Uri.file(file), text);
      registered.editors.push(editor);
      return editor;
    };
    const run = (id: string) => registered.commands.get(id)!();
    const diffs = () => registered.executions.filter(({ id }) => id === "vscode.diff" || id === "vscode.changes");
    const sides = () => {
      const [left, right] = diffs().at(-1)!.args as Uri[];
      return [registered.providers.get(BEFORE_SCHEME)!.provideTextDocumentContent(left), registered.providers.get(PROPOSED_SCHEME)!.provideTextDocumentContent(right)];
    };

    test.each<[folder: string, file: string]>([
      ["C:\\ws", "src\\a.txt"], ["C:\\ws", "src/a.txt"], ["c:/ws", "src\\a.txt"], ["C:\\ws", "C:\\ws\\src\\a.txt"], ["C:\\ws", "c:/ws/src/a.txt"],
      ["C:\\ws", "C:src\\a.txt"], ["C:\\ws\\src", "a.txt"], ["C:\\ws\\lib", "\\ws\\src\\a.txt"],
    ])("a change opens as a diff and its undo is in that file: from %j, %j", (folder, file) => onWindows(async (fixture, disk) => {
      const wanted = openFile("c:\\ws\\src\\a.txt", "after\n");
      const other = openFile("c:\\ws\\lib\\a.txt", "after\n");
      fixture.start("thread", "turn", folder);
      fixture.item([update(file)], false);
      await run(OPEN_DIFF_COMMAND);
      expect(diffs()).toHaveLength(1);
      expect(sides()).toEqual(["before\n", "after\n"]);
      for (const name of ["src", "lib"]) fs.writeFileSync(path.join(disk, name, "a.txt"), "after\n");
      fixture.item([update(file)], true);
      fixture.finish();
      await run(OPEN_DIFF_COMMAND);
      expect(diffs()).toHaveLength(2);
      expect(diffs()[1].args[2]).toBe("src\\a.txt");
      await run(UNDO_TURN_COMMAND);
      expect(wanted.document.getText()).toBe("before\n");
      expect(other.document.getText()).toBe("after\n");
    }));

    test("an undo finds a file that is open in the background by the other case of its drive letter (#4511)", () => onWindows(async (fixture, disk) => {
      const background = new TextEditor(Uri.file("C:\\ws\\src\\a.txt"), "after\n");
      registered.backgroundEditors.push(background);
      fs.writeFileSync(path.join(disk, "src", "a.txt"), "after\n");
      fixture.start("thread", "turn", "C:\\ws");
      fixture.item([update("src\\a.txt")], true);
      fixture.finish();
      await run(UNDO_TURN_COMMAND);
      expect(background.document.getText()).toBe("before\n");
    }));

    test.each(["\\ws", "/ws", "\\ws\\src", "ws", "C:ws", "C:", "C:.", "\\\\?\\C:\\ws", "\\??\\C:\\ws", "D:\\ws", ""])(
      "a thread whose folder does not say it is in the workspace gives no diff and no edit: %j", (folder) => onWindows(async (fixture, disk) => {
        const editors = ["src", "lib"].map((name) => openFile(`c:\\ws\\${name}\\a.txt`, "after\n"));
        const files = ["a.txt", "src\\a.txt", "\\ws\\src\\a.txt", "C:\\ws\\src\\a.txt"];
        for (const [index, file] of files.entries()) {
          for (const name of ["src", "lib"]) fs.writeFileSync(path.join(disk, name, "a.txt"), "before\n");
          fixture.start("unclear", `turn-${index}`, folder);
          fixture.item([update(file)], false, "unclear", `turn-${index}`);
          await run(OPEN_DIFF_COMMAND);
          for (const name of ["src", "lib"]) fs.writeFileSync(path.join(disk, name, "a.txt"), "after\n");
          fixture.item([update(file)], true, "unclear", `turn-${index}`);
          fixture.finish("completed", "unclear", `turn-${index}`);
          await run(OPEN_DIFF_COMMAND);
          await run(UNDO_TURN_COMMAND);
        }
        expect(diffs()).toEqual([]);
        expect(registered.edits).toEqual([]);
        expect(editors.map(({ document }) => document.getText())).toEqual(["after\n", "after\n"]);
        // The same change from a folder that says so, in the same session.
        fixture.start("thread", "turn", "C:\\ws");
        fixture.item([update("src\\a.txt")], true);
        fixture.finish();
        await run(OPEN_DIFF_COMMAND);
        expect(diffs()).toHaveLength(1);
        await run(UNDO_TURN_COMMAND);
        expect(editors.map(({ document }) => document.getText())).toEqual(["before\n", "after\n"]);
      }));

    test.each([
      "D:src\\a.txt", "C:\\other\\a.txt", "\\src\\a.txt", "..\\ws\\src\\a.txt", ".\\src\\a.txt", "\\\\files\\team\\a.txt", "\\\\files@SSL\\team\\a.txt",
      "\\\\?\\C:\\ws\\src\\a.txt", "src\\a.txt.", "src\\a.txt ", "src\\a.txt::$DATA", "src\\nul", "src.\\a.txt",
      "src\\nul .txt", "src\\conin$",
    ])("a change that names no file of the workspace gives no diff and no edit: %j", (file) => onWindows(async (fixture, disk) => {
      const editor = openFile("c:\\ws\\src\\a.txt", "after\n");
      // A disk that is not Windows' own can have a file of such a name: then only the check refuses it.
      const here = process.platform !== "win32" && file.startsWith("src") ? path.join(disk, ...file.split("\\")) : null;
      const write = (text: string) => {
        fs.writeFileSync(path.join(disk, "src", "a.txt"), text);
        if (here === null) return;
        fs.mkdirSync(path.dirname(here), { recursive: true });
        fs.writeFileSync(here, text);
      };
      const same = here === null ? null : openFile(`c:\\ws\\${file}`, "after\n");
      write("before\n");
      fixture.start("thread", "turn", "C:\\ws");
      fixture.item([update(file)], false);
      await run(OPEN_DIFF_COMMAND);
      write("after\n");
      fixture.item([update(file)], true);
      fixture.finish();
      await run(OPEN_DIFF_COMMAND);
      await run(UNDO_TURN_COMMAND);
      expect(diffs()).toEqual([]);
      expect(registered.edits).toEqual([]);
      expect(editor.document.getText()).toBe("after\n");
      if (same) expect(same.document.getText()).toBe("after\n");
    }));
  });

  test("native path comparison folds only the Windows drive letter", () => {
    const file = String.raw`c:\Work\file.txt`;
    expect(diffPathKey(String.raw`C:\Work\file.txt`)).toBe(file);
    expect(diffPathKey("C:\\Work\\")).toBe("c:\\Work\\");
    expect(diffPathKey(String.raw`C:\Work\FILE.txt`)).not.toBe(file);
    expect(diffPathKey(String.raw`C:\work\file.txt`)).not.toBe(file);
    expect(diffPathKey(String.raw`C:\WORK~1\file.txt`)).not.toBe(file);
    expect(diffPathKey(String.raw`D:\Work\file.txt`)).not.toBe(file);
    expect(diffPathKey("/Work/file.txt")).toBe("/Work/file.txt");
  });

  test("preserves literal patch-shaped add and delete payloads in host diffs", async () => {
    const fixture = withSurface(enabled);
    try {
      const added = "diff --git a/other b/other\n@@ -0,0 +1 @@\n+literal\n";
      const deleted = "@@ -1 +0,0 @@\r\n-literal\r\n";
      const add = { path: "added.patch", kind: { type: "add" }, diff: added };
      const remove = { path: "deleted.patch", kind: { type: "delete" }, diff: deleted };
      const sides = async () => {
        await registered.commands.get(OPEN_DIFF_COMMAND)?.();
        const opened = registered.executions.at(-1);
        expect(opened?.id).toBe("vscode.changes");
        const resources = opened!.args[1] as [Uri, Uri, Uri][];
        return resources.map(([, left, right]) => [
          registered.providers.get(BEFORE_SCHEME)?.provideTextDocumentContent(left),
          registered.providers.get(PROPOSED_SCHEME)?.provideTextDocumentContent(right),
        ]);
      };
      fs.writeFileSync(path.join(fixture.root, "deleted.patch"), deleted);
      fixture.start();
      fixture.item([add, remove], false);
      expect(await sides()).toEqual([["", added], [deleted, ""]]);
      fs.unlinkSync(path.join(fixture.root, "deleted.patch"));
      fs.writeFileSync(path.join(fixture.root, "added.patch"), added);
      fixture.item([add, remove], true);
      fixture.finish();
      expect(await sides()).toEqual([["", added], [deleted, ""]]);
    } finally {
      fixture.dispose();
    }
  });

  test("the multi-file diff groups a turn and reverses repeated edits to a file in order", async () => {
    const fixture = withSurface(enabled);
    try {
      const first = path.join(fixture.root, "first.txt");
      fs.writeFileSync(first, "final\n");
      fs.writeFileSync(path.join(fixture.root, "second.txt"), "after\n");
      const editor = fixture.open("first.txt", "final\n");
      fixture.start();
      fixture.item([update("first.txt", "before", "middle"), update("second.txt")], true);
      fixture.emit("item/completed", {
        threadId: "thread", turnId: "turn",
        item: { id: "another-patch", type: "fileChange", status: "completed", changes: [update("first.txt", "middle", "final")] },
      });
      fixture.finish();
      await registered.commands.get(OPEN_DIFF_COMMAND)?.();
      const opened = registered.executions.find(({ id }) => id === "vscode.changes");
      expect(opened).toBeDefined();
      const resources = opened!.args[1] as [Uri, Uri, Uri][];
      expect(resources).toHaveLength(2);
      expect(registered.providers.get(BEFORE_SCHEME)?.provideTextDocumentContent(resources[0][1])).toBe("before\n");
      expect(registered.providers.get(PROPOSED_SCHEME)?.provideTextDocumentContent(resources[0][2])).toBe("final\n");
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("before\n");
    } finally {
      fixture.dispose();
    }
  });

  test("work/start replacement invalidates pending Undo confirmation and the completed turn", async () => {
    const fixture = withSurface(enabled);
    try {
      fs.writeFileSync(path.join(fixture.root, "file.txt"), "after\n");
      const editor = fixture.open("file.txt", "after\n");
      fixture.start();
      fixture.item([update("file.txt")], true);
      fixture.finish();
      expect(await fixture.restart(false)).toMatchObject({ started: false });
      registered.beforeConfirm = async () => {
        expect(await fixture.restart(true)).toMatchObject({ started: true });
      };
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(fixture.children).toHaveLength(2);
      expect(fixture.child.stopped()).toBe(1);
      expect(editor.document.getText()).toBe("after\n");
      registered.beforeConfirm = undefined;
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(registered.warnings.at(-1)).toBe(STRINGS.nativeUndoUnavailable);
    } finally {
      fixture.dispose();
    }
  });

  test("work/start replacement invalidates open proposals and ignores the retired child", async () => {
    const fixture = withSurface(enabled);
    try {
      fs.writeFileSync(path.join(fixture.root, "file.txt"), "before\n");
      fixture.start();
      fixture.item([update("file.txt")], false);
      await registered.commands.get(OPEN_DIFF_COMMAND)?.();
      const [, right] = registered.executions.at(-1)!.args as Uri[];
      const provider = registered.providers.get(PROPOSED_SCHEME)!;
      expect(provider.provideTextDocumentContent(right)).toBe("after\n");
      expect(await fixture.restart(true)).toMatchObject({ started: true });
      fixture.emit("item/fileChange/patchUpdated", {
        threadId: "thread", turnId: "turn", itemId: "patch", changes: [update("file.txt")],
      });
      expect(provider.provideTextDocumentContent(right)).toBe(STRINGS.nativeDiffUnavailable);
      await registered.commands.get(OPEN_DIFF_COMMAND)?.();
      expect(registered.warnings.at(-1)).toBe(STRINGS.nativeDiffUnavailable);
    } finally {
      fixture.dispose();
    }
  });

  test("a child exit clears the turn and a forged webview event cannot repopulate it", async () => {
    const fixture = withSurface(enabled);
    try {
      fs.writeFileSync(path.join(fixture.root, "file.txt"), "after\n");
      const editor = fixture.open("file.txt", "after\n");
      fixture.start();
      fixture.item([update("file.txt")], true);
      fixture.finish();
      fixture.child.exit(1);
      fixture.view.webview.receive({
        ragonRequest: 2, message: { method: "turn/completed", params: { threadId: "thread", turn: { id: "turn", status: "completed" } } },
      });
      await registered.commands.get(UNDO_TURN_COMMAND)?.();
      expect(editor.document.getText()).toBe("after\n");
      expect(registered.warnings.at(-1)).toBe(STRINGS.nativeUndoUnavailable);
    } finally {
      fixture.dispose();
    }
  });
});

function openContainerTab() {
  registered.commands.get(OPEN_TAB_COMMAND)!();
  return registered.panels.at(-1)!;
}

describe("dev containers (IE-3), behind [features] ide_dev_containers", () => {
  let home = "";
  beforeEach(() => {
    home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-devc-ext-"));
  });
  afterEach(() => fs.rmSync(home, { recursive: true, force: true }));

  const open = (on: boolean, remote: string | undefined, ragonPath: () => string | null) => {
    fs.writeFileSync(path.join(home, "config.toml"), `[features]\nide_dev_containers = ${on}\n`);
    const harness = createHarness({ codexHome: home });
    activate(context, {
      ...harness.options,
      remoteName: () => remote,
      findRagon: () => {
        const found = ragonPath();
        return found === null ? null : { path: found, via: "path" };
      },
    });
    const view = new FakeWebviewView();
    (registered.views[0]!.provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
    return { harness, view };
  };

  test.each([false, true])("container_panel_explains_missing_binary_and_retries (tab=%s)", async (tab) => {
    let installed: string | null = null;
    const { harness, view } = open(true, "dev-container", () => installed);
    await vi.waitFor(() => expect(registered.clipboard).toEqual([INSTALL_COMMAND]));
    expect(registered.messages).toEqual([{ message: stringsFor("fr").containerNoRagon, actions: [stringsFor("fr").copyInstallCommand] }]);
    const surface = tab ? openContainerTab() : view;
    expect(surface.webview.html).toContain(stringsFor("fr").containerNoRagon);
    expect(surface.webview.html).toContain(INSTALL_COMMAND);
    expect(surface.webview.html).toContain('id="ragon-container-retry"');
    expect(surface.webview.html).not.toContain("main.js");

    const { click } = connectPreload(surface.webview);
    surface.webview.receive({ ragonRequest: 1, message: { type: "work/start" } });
    click("ragon-container-retry");
    expect(harness.children).toHaveLength(0);
    expect(harness.runs).toHaveLength(0);
    expect(surface.webview.html).not.toContain("main.js");

    installed = "/usr/bin/ragon";
    click("ragon-container-retry");
    expect(surface.webview.html).toContain("main.js");
    const { bridge } = connectPreload(surface.webview);
    await expect(bridge.sendMessageFromView({ type: "work/start" })).resolves.toMatchObject({ started: true });
    await expect(bridge.sendMessageFromView({ type: "work/start" })).resolves.toMatchObject({ started: false });
    expect(harness.children).toHaveLength(1);
  });

  test("Add file does nothing beside the install offer, and reaches the chat opened after Try again", async () => {
    fs.writeFileSync(path.join(home, "config.toml"), "[features]\nide_dev_containers = true\n");
    let installed: string | null = null;
    const file = Uri.file(path.join(home, "example.txt"));
    const relative = vi.spyOn(workspace, "asRelativePath").mockReturnValue("example.txt");
    onTestFinished(() => relative.mockRestore());
    activate(context, {
      ...createHarness({ codexHome: home }).options,
      workspaceFolder: () => home,
      remoteName: () => "dev-container",
      findRagon: () => (installed === null ? null : { path: installed, via: "path" }),
    });
    registered.workspaceFolders = [{ uri: Uri.file(home) }];
    const at = { line: 0, character: 0 };
    registered.contextEditor = {
      document: { uri: file, getText: () => "text", offsetAt: (position) => position.character },
      selection: { start: at, end: at },
      selections: [{ start: at, end: at }],
    };
    const { webview } = openSidebarView();
    await registered.commands.get("ragon.addFileToThread")!();

    installed = "/usr/bin/ragon";
    connectPreload(webview).click("ragon-container-retry");
    const { bridge } = connectPreload(webview);
    const ask = () => bridge.sendMessageFromView({ type: "work/editor-context", cwd: home, text: "Read this", enabled: true });
    expect(await ask()).toMatchObject({ file: null });
    await registered.commands.get("ragon.addFileToThread")!();
    expect(await ask()).toMatchObject({ file: { name: "example.txt", path: file.fsPath } });
  });

  test("off: the same container gets no offer and the panel is connected as before", async () => {
    const { view } = open(false, "dev-container", () => null);
    const { bridge } = connectPreload(view.webview);
    await expect(bridge.sendMessageFromView({ type: "work/start" })).rejects.toThrow(stringsFor("fr").notInstalled);
    expect(registered.messages).toEqual([]);
  });

  test("on: a local machine, or a container that has ragon, gets no offer", () => {
    open(true, undefined, () => null);
    open(true, "ssh-remote", () => null);
    open(true, "attached-container", () => "/usr/bin/ragon");
    expect(registered.messages).toEqual([]);
  });
});

test.skipIf(process.platform === "win32").each([false, true])("container request and applied diff cross the session transport (tab=%s)", async tab => {
  const fs = await import("node:fs");
  const { tmpdir } = await import("node:os");
  const { join } = await import("node:path");
  const dir = fs.mkdtempSync(join(tmpdir(), "container-session-"));
  const file = join(dir, "note.txt");
  const patch = "@@ -1 +1 @@\n-before\n+after\n";
  try {
    fs.writeFileSync(file, "before\n", { flag: "wx" });
    const decoy = join(dir, "decoy");
    fs.mkdirSync(join(decoy, "ragon"), { recursive: true });
    const binary = join(dir, "ragon");
    fs.writeFileSync(binary, [
      `#!${process.execPath}`,
      'const fs = require("node:fs");',
      'let ready = false;',
      'const send = frame => console.log(JSON.stringify(frame));',
      'require("node:readline").createInterface({input: process.stdin}).on("line", line => {',
      '  const f = JSON.parse(line);',
      '  if (f.method === "initialize") { send({id:f.id,result:{userAgent:"fixture"}}); return; }',
      '  if (f.method === "initialized") { ready = true; return; }',
      '  if (!ready) return;',
      '  if (f.method === "thread/start") { send({id:f.id,result:{thread:{id:"fixture-thread"}}}); return; }',
      '  if (f.method !== "turn/start" || f.params.threadId !== "fixture-thread" || f.params.input[0].text !== "update note") return;',
      '  if (fs.readFileSync("note.txt","utf8") !== "before\\n") process.exit(1);',
      '  fs.writeFileSync("note.txt", "after\\n");',
      '  send({id:f.id,result:{turn:{id:"t"}}});',
      `  send({method:"item/completed",params:{item:{type:"fileChange",changes:[{path:"note.txt",kind:{type:"update"},diff:${JSON.stringify(patch)}}]}}});`,
      '});',
    ].join("\n"), { flag: "wx", mode: 0o700 });
    fs.writeFileSync(join(dir, "config.toml"), "[features]\nide_dev_containers = true\n");
    const { appServer } = await import("./node");
    const spawnServer = vi.fn(appServer);
    activate(context, { env: { PATH: [decoy, dir].join(":"), HOME: dir, CODEX_HOME: dir }, platform: "linux", spawnServer, restart: null,
      remoteName: () => "dev-container", executableSetting: () => undefined, workspaceFolder: () => dir, airgappedOn: async () => false });
    const surface = tab ? openContainerTab() : new FakeWebviewView();
    if (!tab) (registered.views[0]!.provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(surface);
    const webview = surface.webview;
    const listeners: Array<(event: { data: unknown }) => void> = [];
    const window = {
      addEventListener(_type: string, handler: typeof listeners[number]) { listeners.push(handler); },
      electronBridge: undefined as unknown as { sendMessageFromView(message: unknown): Promise<void> },
    };
    runInNewContext(readFileSync(new URL("../media/preload.js", import.meta.url), "utf8"), {
      window, acquireVsCodeApi: () => ({ postMessage: (frame: unknown) => webview.receive(frame) }),
    });
    const bridge = window.electronBridge;
    const rpc = new RpcClient({ send: message => bridge.sendMessageFromView({ type: "work/send", message }) });
    const completed = vi.fn();
    rpc.onNotification = completed;
    const post = webview.postMessage.bind(webview);
    webview.postMessage = async (frame: unknown) => {
      for (const listener of listeners) listener({ data: frame });
      const event = frame as { channel?: string; payload?: unknown };
      if (event.channel === "work://message") rpc.receive(event.payload);
      return post(frame);
    };
    await bridge.sendMessageFromView({ type: "work/start" });
    expect(spawnServer.mock.calls[0][0].path).toBe(binary);
    await rpc.request("initialize", { clientInfo: { name: "ragon_vscode", version: "1", title: null }, capabilities: null });
    await rpc.initialized();
    const { thread } = await rpc.request("thread/start", {});
    await rpc.request("turn/start", { threadId: thread.id, input: [{ type: "text", text: "update note", text_elements: [] }] });
    await vi.waitFor(() => expect(completed).toHaveBeenCalledWith({ method: "item/completed", params: {
      item: { type: "fileChange", changes: [{ path: "note.txt", kind: { type: "update" }, diff: patch }] },
    } }));
    expect(fs.readFileSync(file, "utf8")).toBe("after\n");
    surface.dispose();
  } finally {
    deactivate();
    fs.rmSync(dir, {recursive:true, force:true});
  }
}, 20_000);

describe("IE-5: [features] ide_version_check gates work/start", () => {
  const homes: string[] = [];
  afterEach(() => {
    vi.restoreAllMocks();
    for (const home of homes.splice(0)) fs.rmSync(home, { recursive: true, force: true });
  });

  /** A home whose config.toml holds `config` (none when null), and a harness that probes with `probe`. */
  function gated(config: string | null, probe: NonNullable<ExtensionOptions["compatibility"]>) {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ix5-"));
    homes.push(home);
    if (config !== null) fs.writeFileSync(path.join(home, "config.toml"), config);
    const harness = createHarness({ codexHome: home });
    const compatibility = vi.fn(probe);
    harness.options.compatibility = compatibility;
    return { ...harness, compatibility };
  }
  const ON = "[features]\nide_version_check = true\n";
  const connect = () => connectPreload(openSidebarView().webview).bridge;

  test.each([null, "", "[features]\nide_version_check = false\n", "[features]\nide_version_check = \"true\"\n", "not toml ["])(
    "off (config %j): the session starts without asking for a version",
    async (config) => {
      const warning = vi.spyOn(editorWindow, "showWarningMessage");
      const harness = gated(config, async () => ({ level: "refuse", message: "no." }));
      activate(context, harness.options);
      await expect(connect().sendMessageFromView({ type: "work/start" })).resolves.toMatchObject({ started: true });
      expect(harness.compatibility).not.toHaveBeenCalled();
      expect(warning).not.toHaveBeenCalled();
      expect(harness.children).toHaveLength(1);
    },
  );

  test("on: a refusal starts no child and reaches the panel", async () => {
    const harness = gated(ON, async () => ({ level: "refuse", message: "Update ragon." }));
    activate(context, harness.options);
    await expect(connect().sendMessageFromView({ type: "work/start" })).rejects.toThrow("Update ragon.");
    expect(harness.children).toHaveLength(0);
  });

  test("on: a warning is shown once and the session starts; the packaged version is the one compared", async () => {
    const warning = vi.spyOn(editorWindow, "showWarningMessage");
    const harness = gated(ON, async () => ({ level: "warn", message: "Versions differ." }));
    activate({ ...(context as object), extension: { packageJSON: { version: "7.8.9" } } } as never, harness.options);
    const bridge = connect();
    await expect(bridge.sendMessageFromView({ type: "work/start" })).resolves.toMatchObject({ started: true });
    await expect(bridge.sendMessageFromView({ type: "work/start" })).resolves.toMatchObject({ started: false });
    expect(warning.mock.calls).toEqual([["Versions differ."]]);
    expect(harness.compatibility.mock.calls[0][0]).toBe("/opt/ragon/bin/ragon");
    expect(harness.compatibility.mock.calls[0][2]).toBe("7.8.9");
    expect(harness.children).toHaveLength(1);
  });

  test("server_exit_reconnects_through_compatibility_check", async () => {
    const harness = gated(ON, async () => ({ level: "ok", message: null }));
    activate(context, { ...harness.options, restart: { max: 2, delayMs: 1 } });
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);
    const start = () => bridge.sendMessageFromView({ type: "work/start" });
    await expect(start()).resolves.toMatchObject({ started: true });

    harness.children[0]!.exit(1);
    await vi.waitFor(() => expect(events).toContainEqual({ channel: "work://restart", payload: null }));
    expect(harness.children).toHaveLength(1);
    await expect(start()).resolves.toMatchObject({ started: true });
    expect(harness.compatibility).toHaveBeenCalledTimes(2);
    expect(harness.children).toHaveLength(2);

    harness.compatibility.mockResolvedValueOnce({ level: "refuse", message: "Update ragon." });
    events.length = 0;
    harness.children[1]!.exit(1);
    await vi.waitFor(() => expect(events).toContainEqual({ channel: "work://restart", payload: null }));
    await expect(start()).rejects.toThrow("Update ragon.");
    expect(harness.compatibility).toHaveBeenCalledTimes(3);
    expect(harness.children).toHaveLength(2);
  });

  test("on: a second start joins the probe in flight, and a stop cancels both", async () => {
    let answer!: (result: { level: "ok"; message: null }) => void;
    const harness = gated(ON, () => new Promise((resolve) => { answer = resolve; }));
    activate(context, harness.options);
    const bridge = connect();
    const first = expect(bridge.sendMessageFromView({ type: "work/start" })).rejects.toThrow("cancelled");
    const second = expect(bridge.sendMessageFromView({ type: "work/start" })).rejects.toThrow("cancelled");
    await bridge.sendMessageFromView({ type: "work/stop" });
    answer({ level: "ok", message: null });
    await Promise.all([first, second]);
    expect(harness.compatibility).toHaveBeenCalledOnce();
    expect(harness.children).toHaveLength(0);
  });

  test("on: a window closed during the probe starts nothing", async () => {
    let answer!: (result: { level: "ok"; message: null }) => void;
    const harness = gated(ON, () => new Promise((resolve) => { answer = resolve; }));
    activate(context, harness.options);
    const view = openSidebarView();
    const { bridge } = connectPreload(view.webview);
    void bridge.sendMessageFromView({ type: "work/start" });
    await vi.waitFor(() => expect(harness.compatibility).toHaveBeenCalled());
    view.dispose();
    answer({ level: "ok", message: null });
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(harness.children).toHaveLength(0);
  });
});

// The answers of specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §14.6, through the panel's bridge and the real dispatcher.
describe("the host requests of spec 14.6 (#5892)", () => {
  const windows = process.platform === "win32";

  /** A panel over a workspace folder, a home of its own and a `ragon` that notes how it was run. */
  function hostPanel(overrides: ExtensionOptions = {}) {
    const temp = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-host-requests-"));
    onTestFinished(() => fs.rmSync(temp, { recursive: true, force: true }));
    const [home, project, log] = ["home", "project", "runs.log"].map((name) => path.join(temp, name));
    const script = path.join(temp, windows ? "ragon.cjs" : "ragon");
    const ragon = windows ? path.join(temp, "ragon.cmd") : script;
    fs.mkdirSync(home);
    fs.mkdirSync(path.join(project, "src"), { recursive: true });
    fs.writeFileSync(path.join(project, "src", "a.ts"), "one\ntwo\nthree\n");
    fs.writeFileSync(script, `${windows ? "" : `#!${process.execPath}\n`}const fs = require("node:fs");
const [name, question] = process.argv.slice(2);
if (name === "airgapped") console.log('{"level":"off","source":"default"}');
else if (question === "--status") console.log("advisor node: box (recorded)\\nlevel: auto");
else if (question === "never answer") {
  fs.writeFileSync(${JSON.stringify(log)}, String(process.pid));
  setInterval(() => {}, 1000);
} else {
  fs.appendFileSync(${JSON.stringify(log)}, [process.cwd(), process.env.CODEX_THREAD_ID ?? "none", question].join("|"));
  console.log("Take the smaller change.");
}
`, { mode: 0o755 });
    if (windows) fs.writeFileSync(ragon, `@"${process.execPath}" "${script}" %*\r\n`);
    registered.workspaceFolders = [{ uri: Uri.file(project) }];
    const { options, children } = createHarness({ codexHome: home, ragonPath: ragon });
    const system = process.env.SystemRoot || "C:\\Windows";
    const env = windows
      ? { ...options.env, SystemRoot: system, ComSpec: process.env.ComSpec || path.join(system, "System32", "cmd.exe"), PATH: path.join(system, "System32") }
      : options.env;
    activate(context, { ...options, env, workspaceFolder: () => project, ...overrides });
    const view = openSidebarView();
    return {
      temp, home, project, real: fs.realpathSync.native(project), log, children, view,
      send: connectPreload(view.webview).bridge.sendMessageFromView,
      /** The files and folders this window was asked to show. */
      shown: () => registered.executions.filter(({ id }) => id === "vscode.open" || id === "revealInExplorer").map(({ args }) => (args[0] as Uri).fsPath),
    };
  }

  /** A link to a folder; a junction on Windows, which takes no permission. */
  const linkFolder = (target: string, link: string) => fs.symlinkSync(target, link, "junction");

  test("the inventory records the panel's status/text refusal (bug #5892)", async () => {
    const { send } = hostPanel({ locale: () => "en" });
    const inventory = JSON.parse(readFileSync(new URL("../../../desktop/ui/src/host-inventory.json", import.meta.url), "utf8"));
    await expect(send({ type: "status/text" })).rejects.toThrow("The Ragon panel cannot send status/text.");
    expect(inventory.messages["status/text"].ide).toBe("none");
  });

  test("work/attach stores a pasted image under the home folder and answers its path (bug #5892)", async () => {
    const { home, children, send } = hostPanel();
    const image = Buffer.from("a picture");
    const answer = (await send({ type: "work/attach", name: "../shot.png", kind: "image", data: image.toString("base64") })) as { path: string; bytes: number };
    expect(answer.bytes).toBe(image.length);
    expect(path.relative(path.join(home, "attachments"), answer.path)).toMatch(/^\d{8}[\\/]shot\.png$/);
    expect(fs.readFileSync(answer.path)).toEqual(image);
    if (!windows) expect(fs.statSync(answer.path).mode & 0o777).toBe(0o600);
    await send({ type: "work/start" });
    const turn = { id: 1, method: "turn/start", params: {
      threadId: "t1", input: [{ type: "localImage", path: answer.path }],
    } };
    await send({ type: "work/send", message: turn });
    expect(children[0].written).toContainEqual(turn);
  });

  const pasted = (text: string) => ({ type: "work/attach", name: "shot.png", kind: "image", data: Buffer.from(text).toString("base64") });

  test("a paste removes old day folders and leaves a file or a link of such a name (bug #5892)", async () => {
    const { temp, home, send } = hostPanel();
    const attachments = path.join(home, "attachments");
    const day = (ago: number) => new Date(Date.now() - ago * 86_400_000).toISOString().slice(0, 10).replace(/-/g, "");
    const [recent, folder, file, link] = [day(3), day(40), day(41), day(42)];
    const elsewhere = path.join(temp, "elsewhere");
    for (const made of [path.join(attachments, recent), path.join(attachments, folder), elsewhere]) {
      fs.mkdirSync(made, { recursive: true });
      fs.writeFileSync(path.join(made, "kept.png"), "old");
    }
    fs.writeFileSync(path.join(attachments, file), "the user's own file");
    linkFolder(elsewhere, path.join(attachments, link));
    const { path: stored } = (await send(pasted("new"))) as { path: string };
    expect(fs.readdirSync(attachments).sort()).toEqual([link, file, recent, path.basename(path.dirname(stored))].sort());
    expect(fs.readFileSync(path.join(attachments, file), "utf8")).toBe("the user's own file");
    expect(fs.readFileSync(path.join(elsewhere, "kept.png"), "utf8")).toBe("old");
  });

  test("a paste gets the next number when the desktop app takes its name just before the write (bug #5892)", async () => {
    const { home, send } = hostPanel();
    const write = fs.writeFileSync;
    const others: string[] = [];
    let writing = false;
    const spy = vi.spyOn(fs, "writeFileSync").mockImplementation((...args) => {
      // The name is chosen and its file is not there yet: the other app's whole paste runs here, twice.
      if (!writing && others.length < 2) {
        writing = true;
        const data = Buffer.from(`desktop ${others.length + 1}`).toString("base64");
        others.push(writeWorkAttachment(home, { name: "shot.png", kind: "image", data }).path);
        writing = false;
      }
      write(...args);
    });
    onTestFinished(() => spy.mockRestore());
    const { path: stored } = (await send(pasted("editor"))) as { path: string };
    expect([...others, stored].map((file) => path.basename(file))).toEqual(["shot.png", "shot-1.png", "shot-2.png"]);
    expect([...others, stored].map((file) => fs.readFileSync(file, "utf8"))).toEqual(["desktop 1", "desktop 2", "editor"]);
  });

  test("a paste that the disk refuses ends at once with that error (bug #5892)", async () => {
    const { send } = hostPanel();
    const spy = vi.spyOn(fs, "writeFileSync").mockImplementation(() => {
      throw Object.assign(new Error("ENOSPC: no space left on device"), { code: "ENOSPC" });
    });
    onTestFinished(() => spy.mockRestore());
    await expect(send(pasted("new"))).rejects.toThrow("ENOSPC");
    expect(spy).toHaveBeenCalledOnce();
  });

  test("work/advisor-status answers the launcher's node and level (bug #5892)", async () => {
    const { project, send } = hostPanel();
    expect(await send({ type: "work/advisor-status", cwd: project, thread: null })).toEqual({ state: "on", node: "box", level: "auto" });
  });

  test("work/advise asks once, in the thread's folder and for its thread (bug #5892)", async () => {
    const { project, real, log, send } = hostPanel();
    expect(await send({ type: "work/advise", question: "Which way?", cwd: project, thread: "t1" })).toEqual({ ok: true, text: "Take the smaller change." });
    expect(fs.readFileSync(log, "utf8")).toBe(`${real}|t1|Which way?`);
  });

  test("open/url opens the address in the browser and answers it (bug #5892)", async () => {
    const { send } = hostPanel();
    expect(await send({ type: "open/url", url: "https://example.com/docs?q=1", thread: null })).toBe("https://example.com/docs?q=1");
    expect(registered.externalUrls).toEqual(["https://example.com/docs?q=1"]);
  });

  test("editor/open opens a project file in this window (bug #5892)", async () => {
    const { project, real, send } = hostPanel();
    expect(await send({ type: "editor/open", root: project, path: "src/a.ts", line: 2, editor: null })).toBeNull();
    const opened = registered.executions.filter(({ id }) => id === "vscode.open");
    expect(opened.map(({ args }) => (args[0] as Uri).fsPath)).toEqual([path.join(real, "src", "a.ts")]);
    expect(opened[0]?.args[1]).toEqual({ selection: expect.objectContaining({ startLine: 1, startCharacter: 0, endLine: 1, endCharacter: 0 }) });
  });

  test("open/editor shows a project folder in this window's Explorer (bug #5892)", async () => {
    const { project, real, send } = hostPanel();
    expect(await send({ type: "open/editor", dir: path.join(project, "src"), editor: null })).toBeNull();
    const shown = registered.executions.filter(({ id }) => id === "revealInExplorer");
    expect(shown.map(({ args }) => (args[0] as Uri).fsPath)).toEqual([path.join(real, "src")]);
  });

  test("invalid attachments are refused without writing in the workspace or home (bug #5892)", async () => {
    const { home, project, send } = hostPanel();
    for (const [attachment, text] of [
      [{ kind: "file", data: "QQ==" }, "Une image et un dossier personnel sont requis."],
      [{ kind: "image", data: 7 }, "Une image et un dossier personnel sont requis."],
      [{ kind: "image", data: "" }, "La pièce jointe est vide."],
      [{ kind: "image", data: "!!!!" }, "La pièce jointe est vide."],
      [{ kind: "image", data: Buffer.alloc(20 * 1024 * 1024 + 1).toString("base64") }, "La limite est de 20 Mo."],
      [{ kind: "image", data: "A".repeat(28 * 1024 * 1024) }, "La limite est de 20 Mo."],
    ] as const) {
      await expect(send({ type: "work/attach", name: "shot.png", ...attachment })).rejects.toThrow(text);
    }
    expect(fs.existsSync(path.join(home, "attachments"))).toBe(false);
    expect(fs.existsSync(path.join(project, "shot.png"))).toBe(false);
  });

  test("the advisor refuses an outside cwd or empty question without starting a run (bug #5892)", async () => {
    const { home, project, log, send } = hostPanel();
    await expect(send({ type: "work/advisor-status", cwd: home, thread: null }))
      .resolves.toEqual({ state: "unknown", node: null, level: null });
    await expect(send({ type: "work/advise", cwd: home, thread: null, question: "Can you help?" }))
      .resolves.toEqual({ ok: false, reason: "Le conseiller a besoin de Ragon et d’un dossier de cet espace de travail." });
    await expect(send({ type: "work/advise", cwd: project, thread: null, question: " " }))
      .resolves.toEqual({ ok: false, reason: "Posez une question au conseiller : /advisor <question>." });
    expect(fs.existsSync(log)).toBe(false);
  });

  test("external links require both air-gap checks and a non-loopback web address in remote windows (bug #5892)", async () => {
    const airgapped = vi.fn<NonNullable<ExtensionOptions["airgapped"]>>();
    const { project, send } = hostPanel({ airgapped, remoteName: () => "ssh-remote" });
    airgapped.mockImplementation(async (_ragon, _thread, _env, place) =>
      place === project ? { level: "on", source: "project" } : { level: "off", source: "default" });
    const open = (url: string) => send({ type: "open/url", url, thread: "t1" });
    for (const url of ["https://user:pw@example.com", "file:///tmp/fixture", "http://localhost.", "http://127.0.0.2", "http://127.1", "http://[::1]", "http://[::ffff:127.0.0.2]"]) {
      await expect(open(url)).rejects.toThrow("Cette adresse ne peut pas être ouverte dans le navigateur.");
    }
    await expect(open("https://example.com")).rejects.toThrow("Le niveau airgapped restreint l’ouverture des liens.");
    expect(airgapped.mock.calls.map(([, thread, , place]) => [thread, place])).toEqual([["t1", null], ["t1", project]]);
    airgapped.mockResolvedValue({ level: "off", source: "unknown" });
    await expect(open("https://example.com")).rejects.toThrow("Le niveau airgapped restreint l’ouverture des liens.");
    expect(registered.externalUrls).toEqual([]);
  });

  test("a link of no valid thread, with no ragon, or that the editor does not open is refused in the editor's language (bug #5892)", async () => {
    const link = { type: "open/url", url: "https://example.com" };
    const { send } = hostPanel();
    for (const thread of [7, "", "t1 --yes"]) {
      await expect(send({ ...link, thread })).rejects.toThrow("Le lien doit appartenir à une conversation valide.");
    }
    const opening = vi.spyOn(vscodeEnv, "openExternal").mockResolvedValue(false);
    onTestFinished(() => opening.mockRestore());
    await expect(send({ ...link, thread: null })).rejects.toThrow("L’éditeur n’a pas pu ouvrir cette adresse.");
    expect(opening).toHaveBeenCalledOnce();
    const without = hostPanel({ findRagon: () => null });
    await expect(without.send({ ...link, thread: null })).rejects.toThrow("Le niveau airgapped n’a pas pu être lu.");
    expect(opening).toHaveBeenCalledOnce();
    expect(registered.externalUrls).toEqual([]);
  });

  test("editor requests refuse escapes, Git metadata and the wrong entry type (bug #5892)", async () => {
    const { home, project, shown, send } = hostPanel();
    fs.writeFileSync(path.join(home, "private.txt"), "fixture");
    fs.mkdirSync(path.join(project, ".git"));
    fs.writeFileSync(path.join(project, ".git", "config"), "fixture");
    linkFolder(home, path.join(project, "alias"));
    for (const requested of ["../home/private.txt", "alias/private.txt", ".git/config", "src", "missing.txt"]) {
      await expect(send({ type: "editor/open", root: project, path: requested })).rejects.toThrow("Choisissez un fichier dans l’espace de travail.");
    }
    for (const dir of [home, path.join(project, "alias"), path.join(project, ".git"), path.join(project, "src", "a.ts")]) {
      await expect(send({ type: "open/editor", dir })).rejects.toThrow("Choisissez un dossier dans l’espace de travail.");
    }
    expect(shown()).toEqual([]);
  });

  test("a workspace opened through a link is the same workspace by its real name, and the reverse (bug #5892)", async () => {
    const { temp, project, real, log, shown, send } = hostPanel();
    const link = path.join(temp, "link");
    linkFolder(project, link);
    for (const [opened, named] of [[link, real], [real, link]]) {
      registered.workspaceFolders = [{ uri: Uri.file(opened) }];
      fs.rmSync(log, { force: true });
      registered.executions.length = 0;
      expect(await send({ type: "work/advisor-status", cwd: named, thread: null })).toMatchObject({ state: "on" });
      expect(await send({ type: "work/advise", question: "Which way?", cwd: named, thread: null })).toMatchObject({ ok: true });
      expect(fs.readFileSync(log, "utf8")).toBe(`${real}|none|Which way?`);
      await send({ type: "open/editor", dir: path.join(named, "src"), editor: null });
      await send({ type: "editor/open", root: named, path: "src/a.ts", line: null, editor: null });
      // The page sends a file it cannot place below its folder by its full name.
      await send({ type: "editor/open", root: opened, path: path.join(named, "src", "a.ts"), line: null, editor: null });
      const file = path.join(real, "src", "a.ts");
      expect(shown()).toEqual([path.join(real, "src"), file, file]);
    }
  });

  test("editor/open follows a link that stays in the workspace when root is the file's own folder (bug #5892)", async () => {
    const { project, real, shown, send } = hostPanel();
    fs.mkdirSync(path.join(project, "sub"));
    linkFolder(path.join(project, "src"), path.join(project, "sub", "folder"));
    await send({ type: "editor/open", root: path.join(project, "sub"), path: "folder/a.ts", line: null, editor: null });
    if (linksAllowed()) {
      fs.symlinkSync(path.join("..", "src", "a.ts"), path.join(project, "sub", "link.ts"));
      await send({ type: "editor/open", root: path.join(project, "sub"), path: "link.ts", line: null, editor: null });
    }
    expect(new Set(shown())).toEqual(new Set([path.join(real, "src", "a.ts")]));
    // A name that leaves root stays refused, also for a file of the workspace.
    await expect(send({ type: "editor/open", root: path.join(project, "sub"), path: "../src/a.ts" }))
      .rejects.toThrow("Choisissez un fichier dans l’espace de travail.");
  });

  test("a path that leaves the workspace or enters Git's folder on its way is refused, also when it comes back (bug #5892)", async () => {
    const { home, project, log, shown, send } = hostPanel();
    fs.mkdirSync(path.join(project, ".git"));
    for (const [name, place] of [["out", home], ["meta", path.join(project, ".git")]]) {
      linkFolder(path.join(project, "src"), path.join(place, "back"));
      linkFolder(place, path.join(project, name));
      const folder = path.join(project, name, "back");
      await expect(send({ type: "editor/open", root: project, path: `${name}/back/a.ts` })).rejects.toThrow("Choisissez un fichier");
      await expect(send({ type: "open/editor", dir: folder })).rejects.toThrow("Choisissez un dossier");
      await expect(send({ type: "work/advise", cwd: folder, thread: null, question: "Which way?" })).resolves.toMatchObject({ ok: false });
    }
    expect(shown()).toEqual([]);
    expect(fs.existsSync(log)).toBe(false);
  });

  test("a stream of Git's folder is another spelling of it (bug #5892)", async () => {
    const { project, shown, send } = hostPanel();
    for (const name of [".git::$DATA", "GIT~1:$DATA", ".GIT. ::$DATA"]) {
      // On Windows such a name is a stream; elsewhere it is an ordinary file, which shows that the name is refused.
      if (!windows) fs.writeFileSync(path.join(project, name), "fixture");
      await expect(send({ type: "editor/open", root: project, path: name })).rejects.toThrow("Choisissez un fichier");
    }
    expect(shown()).toEqual([]);
  });

  test("the home folder is the one of the platform the panel runs on (bug #5892)", async () => {
    const folders = { HOME: "posix", USERPROFILE: "profile" };
    const platform = windows ? "linux" : "win32";
    const base = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-host-home-"));
    onTestFinished(() => fs.rmSync(base, { recursive: true, force: true }));
    const env = Object.fromEntries(Object.entries(folders).map(([name, folder]) => [name, path.join(base, folder)]));
    const home = path.join(base, platform === "win32" ? folders.USERPROFILE : folders.HOME, ".ragon");
    fs.mkdirSync(home, { recursive: true });
    const watched: string[] = [];
    const { send } = hostPanel({ env, platform, watch: (folder) => { watched.push(folder); return { close() {} }; } });
    const answer = (await send({ type: "work/attach", name: "shot.png", kind: "image", data: "QQ==" })) as { path: string };
    expect(path.relative(home, answer.path)).toMatch(/^attachments[\\/]/);
    expect(watched).toContain(home);
  });

  test("a field of the wrong type is refused and nothing runs (bug #5892)", async () => {
    const { project, log, shown, send } = hostPanel();
    const question = { type: "work/advise", question: "Which way?", cwd: project, thread: "t1" };
    for (const [field, values] of Object.entries({ thread: [7, {}, false, "", "t1 --yes"], cwd: [7, {}, false, undefined], question: [7, {}, null] })) {
      for (const value of values) {
        await expect(send({ ...question, [field]: value })).resolves
          .toEqual({ ok: false, reason: `La demande contient une valeur non valide pour ${field}.` });
        // HM-2: the status request never fails; unknown is its answer.
        if (field !== "question") {
          await expect(send({ ...question, type: "work/advisor-status", [field]: value })).resolves
            .toEqual({ state: "unknown", node: null, level: null });
        }
      }
    }
    const file = { type: "editor/open", root: project, path: "src/a.ts", editor: null };
    for (const line of ["2", {}, true]) {
      await expect(send({ ...file, line })).rejects.toThrow("La demande contient une valeur non valide pour line.");
    }
    expect(fs.existsSync(log)).toBe(false);
    expect(shown()).toEqual([]);
    for (const line of [null, 0, -1]) await send({ ...file, line });
    expect(registered.executions.filter(({ id }) => id === "vscode.open").map(({ args }) => args[1])).toEqual([undefined, undefined, undefined]);
  });

  test("closing the panel ends the advisor's run (bug #5892)", async () => {
    const { project, log, view, send } = hostPanel();
    void send({ type: "work/advise", question: "never answer", cwd: project, thread: null });
    await vi.waitFor(() => expect(fs.readFileSync(log, "utf8")).toMatch(/^\d+$/), { timeout: 20_000 });
    const pid = Number(fs.readFileSync(log, "utf8"));
    const ended = () => {
      try {
        process.kill(pid, 0);
        return false;
      } catch {
        return true;
      }
    };
    onTestFinished(() => { if (!ended()) process.kill(pid, "SIGKILL"); });
    expect(ended()).toBe(false);
    view.dispose();
    await vi.waitFor(() => expect(ended()).toBe(true), { timeout: 10_000 });
  }, 40_000);
});
