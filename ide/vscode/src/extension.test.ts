import fs, { readFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { runInNewContext } from "node:vm";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { binName, writeBin } from "../../../desktop/electron/e2e/node-bin";
import { NAME_TAKEN, UNREACHABLE, WRONG_CREDENTIALS } from "../../../desktop/shared/login";
import { FakeWebview, FakeWebviewView, registered, reset, Uri, window as editorWindow } from "../test/mocks/vscode";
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
import { HOST_ID_PREFIX } from "./node";
import { ContextSocket } from "./ipc";
import { STRINGS } from "./strings";
import { contentSecurityPolicy } from "./webview";

const manifest = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const preloadSource = readFileSync(new URL("../media/preload.js", import.meta.url), "utf8");
const subscriptions: { dispose(): void }[] = [];
const context = { extensionUri: new Uri("/ext"), subscriptions } as never;
const SENTINEL = "s3ntinel-ide-PW-91a4";

const SIGNED_OUT = {
  lang: "en",
  text: { SignInTitle: "Sign in to {0}" },
  reachable: true,
  accounts: true,
  setup: false,
  local: true,
  node: "box",
  primary: "box",
  signedIn: false,
  user: null,
  role: null,
  apiKey: false,
  error: null,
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
  expect(manifest.contributes.commands.map((c: { command: string }) => c.command)).toEqual([OPEN_TAB_COMMAND]);
});

test("activation registers the panel view and the editor-tab command", () => {
  activate(context);
  expect(registered.views.map((v) => v.id)).toEqual([VIEW_ID]);
  expect([...registered.commands.keys()]).toEqual([OPEN_TAB_COMMAND]);
  expect(subscriptions).toHaveLength(2);
  expect(() => deactivate()).not.toThrow();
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

test("the bundle is empty and the page has no inline script or handler", () => {
  activate(context, { env: {}, dirExists: () => false });
  const view = { webview: new FakeWebview() };
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  expect(view.webview.html).not.toMatch(/<script>|\son\w+=/);
  for (const file of ["main.js", "main.css"]) {
    const text = readFileSync(new URL(`../media/${file}`, import.meta.url), "utf8");
    expect(text.replace(/\/\*[\s\S]*?\*\//g, "").trim()).toBe("");
  }
});

const nls = JSON.parse(readFileSync(new URL("../package.nls.json", import.meta.url), "utf8"));
const lookup = (text: string) => nls[text.replace(/^%|%$/g, "")];

test("the manifest's titles are the strings module's, through package.nls.json", () => {
  expect(lookup(manifest.contributes.viewsContainers.activitybar[0].title)).toBe(STRINGS.viewContainerTitle);
  expect(lookup((Object.values(manifest.contributes.views).flat()[0] as { name: string }).name)).toBe(STRINGS.panelTitle);
  expect(lookup(manifest.contributes.commands[0].title)).toBe(STRINGS.openInTabTitle);
  expect(manifest.displayName).toBe(STRINGS.panelTitle);
});

test("the editor tab and the page follow the editor's language", () => {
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
});


/** Connects the real `media/preload.js` bridge inside a VM context to a `FakeWebview`. */
function connectPreload(webview: FakeWebview) {
  const events: unknown[] = [];
  const listeners: ((event: { data: unknown }) => void)[] = [];
  const windowObj: Record<string, unknown> = {
    addEventListener: (_name: string, listener: (event: { data: unknown }) => void) => {
      listeners.push(listener);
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
      for (const listener of listeners) listener({ data: next });
    }
    return p;
  };
  runInNewContext(preloadSource, {
    window: windowObj,
    acquireVsCodeApi: () => ({ postMessage: (msg: unknown) => webview.receive(msg) }),
  });
  const bridge = windowObj.electronBridge as { sendMessageFromView(msg: unknown): Promise<unknown> };
  return { bridge, events };
}

interface StandInChild {
  written: Record<string, unknown>[];
  stopped: () => number;
  running: () => boolean;
  emit: (payload: unknown) => void;
  exit: (code: number | null) => void;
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
    compatibility: async () => ({ level: "ok", message: null }),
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
    harness.children[0].emit({ id: 99, method: "item/commandExecution/requestApproval", params: {} });
    await expect(
      tabConn.bridge.sendMessageFromView({ type: "work/send", message: { id: 99, result: { decision: "accept" } } }),
    ).rejects.toThrow();
    await expect(
      viewConn.bridge.sendMessageFromView({ type: "work/send", message: { id: 99, result: { decision: "accept" } } }),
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
      // Use the real fs.watch-backed watchFolder over tmpHome, tracking open/close counts.
      let openWatches = 0;
      const realWatch = (await import("./account")).watchFolder;
      harness.options.watch = (folder, listener) => {
        const inner = realWatch(folder, listener);
        openWatches += 1;
        let closed = false;
        return {
          close() {
            if (closed) return;
            closed = true;
            openWatches -= 1;
            inner.close();
          },
        };
      };

      activate(context, harness.options);
      const view = openSidebarView();
      registered.commands.get(OPEN_TAB_COMMAND)!();
      const tab = registered.panels[0];

      expect(openWatches).toBe(2);

      const viewConn = connectPreload(view.webview);
      const tabConn = connectPreload(tab.webview);
      await viewConn.bridge.sendMessageFromView({ type: "work/start" });
      await tabConn.bridge.sendMessageFromView({ type: "work/start" });
      await viewConn.bridge.sendMessageFromView({ type: "account/state" });
      await tabConn.bridge.sendMessageFromView({ type: "account/state" });
      expect(openWatches).toBe(2);

      // Disposing the editor tab closes only the tab's watcher and child; sidebar keeps watching.
      tab.dispose();
      expect(openWatches).toBe(1);
      expect(harness.children[1].running()).toBe(false);
      expect(harness.children[0].running()).toBe(true);

      // Real auth.json write in CODEX_HOME notifies the remaining sidebar window.
      status = SIGNED_OUT;
      fs.writeFileSync(path.join(tmpHome, "auth.json"), "{}\n");
      for (let i = 0; i < 100 && viewConn.events.length === 0; i++) {
        await new Promise((r) => setTimeout(r, 20));
      }
      expect(viewConn.events).toEqual([ACCOUNT_UPDATED_FRAME]);
      expect(harness.children[0].written.map((m) => m.method)).toEqual(["account/logout"]);
      expect(tabConn.events).toEqual([]);

      // Disposing extension subscriptions closes the remaining watcher with zero leaks.
      for (const sub of subscriptions) sub.dispose();
      expect(openWatches).toBe(0);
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
      // Exercise production fs.statSync directory tracking and real fs.watch over home.
      harness.options.dirExists = undefined;
      let openWatches = 0;
      let createdWatches = 0;
      const realWatch = (await import("./account")).watchFolder;
      harness.options.watch = (folder, listener) => {
        const inner = realWatch(folder, listener);
        openWatches += 1;
        createdWatches += 1;
        let closed = false;
        return {
          close() {
            if (closed) return;
            closed = true;
            openWatches -= 1;
            inner.close();
          },
        };
      };

      activate(context, harness.options);
      const view = openSidebarView();
      const { bridge, events } = connectPreload(view.webview);

      expect(openWatches).toBe(1);
      expect(createdWatches).toBe(1);

      await bridge.sendMessageFromView({ type: "work/start" });
      await bridge.sendMessageFromView({ type: "account/state" });
      expect(openWatches).toBe(1);
      expect(createdWatches).toBe(1);

      // Remove CODEX_HOME: when missing, old watcher is closed and cleared.
      fs.rmSync(home, { recursive: true });
      await bridge.sendMessageFromView({ type: "work/target" });
      expect(openWatches).toBe(0);

      // Recreate CODEX_HOME: next check re-arms watchAuth cleanly.
      fs.mkdirSync(home, { recursive: true });
      await bridge.sendMessageFromView({ type: "work/target" });
      expect(openWatches).toBe(1);
      expect(createdWatches).toBe(2);

      // Also remove and immediately recreate CODEX_HOME back-to-back before the next check.
      fs.rmSync(home, { recursive: true });
      fs.mkdirSync(home, { recursive: true });
      await bridge.sendMessageFromView({ type: "account/state" });
      expect(openWatches).toBe(1);
      expect(createdWatches).toBe(3);

      // Writing auth.json in the recreated CODEX_HOME triggers refresh -> account/updated frame posted to webview.
      status = SIGNED_OUT;
      fs.writeFileSync(path.join(home, "auth.json"), "{}\n");
      for (let i = 0; i < 100 && events.length === 0; i++) {
        await new Promise((r) => setTimeout(r, 20));
      }
      expect(events).toEqual([ACCOUNT_UPDATED_FRAME]);
      expect(harness.children[0].written.map((m) => m.method)).toEqual(["account/logout"]);

      for (const sub of subscriptions) sub.dispose();
      expect(openWatches).toBe(0);
    } finally {
      fs.rmSync(tmpRoot, { recursive: true, force: true });
    }
  });

  test("speaks JSONL over a real ChildProcess end-to-end and stops it on dispose", async () => {
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ide-proc-"));
    try {
      const pidFile = path.join(tmpDir, "child.pid");
      const standInBin = path.join(tmpDir, binName("ragon-standin"));
      const script = [
        `#!${process.execPath}`,
        'if (process.argv[2] === "--version") { console.log("ragon 0.9.10"); process.exit(0) }',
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
        "setInterval(() => {}, 1000);",
      ].join("\n");
      writeBin(standInBin, script);

      const codexDir = path.join(tmpDir, "codex-home");
      fs.mkdirSync(codexDir, { recursive: true });

      activate(context, {
        env: { CODEX_HOME: codexDir, PATH: "/usr/bin" },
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

test.each([
  ["0.9.10.1", "1.0.0", true],
  ["1.0.0", "0.9.10", false],
  ["x".repeat(8192), "0.9.10", false],
])("work/start checks the configured executable and gates its child (%#)", async (configured, onPath, allow) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-ix5-"));
  const warning = vi.spyOn(editorWindow, "showWarningMessage");
  try {
    const executable = (name: string, version: string) => {
      const file = path.join(dir, binName(name));
      writeBin(file, `#!${process.execPath}\nconsole.log(${JSON.stringify(version)})\n`);
      return file;
    };
    executable("ragon", onPath);
    const selected = executable("selected", configured);
    const { options, children } = createHarness();
    delete options.findRagon;
    delete options.compatibility;
    options.env = { ...options.env, PATH: dir };
    options.executableSetting = () => selected;
    const spawn = vi.fn(options.spawnServer!);
    options.spawnServer = spawn;
    activate(context, options);
    const { bridge } = connectPreload(openSidebarView().webview);
    const start = bridge.sendMessageFromView({ type: "work/start" });
    if (allow) {
      await expect(start).resolves.toMatchObject({ started: true });
      expect(spawn.mock.calls.map(([found]) => found.path)).toEqual([selected]);
      expect(warning).toHaveBeenCalledOnce();
    } else {
      await expect(start).rejects.toThrow();
      expect(children).toHaveLength(0);
      expect(spawn).not.toHaveBeenCalled();
    }
  } finally {
    warning.mockRestore();
    deactivate();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a stopped session cannot launch when its outstanding version probe returns", async () => {
  const { options, children } = createHarness();
  let resolveProbe!: (result: { level: "ok"; message: null }) => void;
  options.compatibility = () => new Promise(resolve => { resolveProbe = resolve; });
  activate(context, options);
  const { bridge } = connectPreload(openSidebarView().webview);
  const start = bridge.sendMessageFromView({ type: "work/start" });
  await expect(bridge.sendMessageFromView({ type: "work/start" })).rejects.toThrow("in progress");
  await bridge.sendMessageFromView({ type: "work/stop" });
  resolveProbe({ level: "ok", message: null });
  await expect(start).rejects.toThrow("cancelled");
  expect(children).toHaveLength(0);
});

test("with a workspace folder open the context socket starts and is disposed with the context (I6)", async () => {
  const start = vi.spyOn(ContextSocket.prototype, "start").mockResolvedValue();
  const dispose = vi.spyOn(ContextSocket.prototype, "dispose");
  try {
    registered.workspaceFolders = [{ uri: new Uri("/w") }];
    activate(context);
    expect(start).toHaveBeenCalledOnce();
    for (const sub of subscriptions) (sub as { dispose(): void }).dispose();
    expect(dispose.mock.instances).toEqual(start.mock.instances);
  } finally {
    vi.restoreAllMocks();
  }
});
