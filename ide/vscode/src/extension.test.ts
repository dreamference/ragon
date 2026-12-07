import fs, { readFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { runInNewContext } from "node:vm";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { NAME_TAKEN, UNREACHABLE, WRONG_CREDENTIALS } from "../../../desktop/shared/login";
import { FakeWebview, FakeWebviewView, Position, Range, registered, reset, Uri } from "../test/mocks/vscode";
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
  expect(manifest.contributes.commands.map((c: { command: string }) => c.command)).toContain(OPEN_TAB_COMMAND);
});

test("activation registers the panel view, the editor-tab command and the diff and approval commands", () => {
  activate(context);
  expect(registered.views.map((v) => v.id)).toEqual([VIEW_ID]);
  expect([...registered.commands.keys()].sort()).toEqual(
    [OPEN_TAB_COMMAND, "ragon.diff.accept", "ragon.diff.decline", "ragon.reviewChanges", "ragon.undoTurnChanges"].sort(),
  );
  expect(subscriptions.length).toBeGreaterThanOrEqual(2);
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

test("the manifest's titles are the strings module's", () => {
  expect(manifest.contributes.viewsContainers.activitybar[0].title).toBe(STRINGS.viewContainerTitle);
  expect(Object.values(manifest.contributes.views).flat()[0]).toMatchObject({ name: STRINGS.panelTitle });
  expect(manifest.contributes.commands[0].title).toBe(STRINGS.openInTabTitle);
  expect(manifest.displayName).toBe(STRINGS.panelTitle);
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
      const standInBin = path.join(tmpDir, "ragon-standin");
      const script = [
        `#!${process.execPath}`,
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
      fs.writeFileSync(standInBin, script, { mode: 0o755 });
      fs.chmodSync(standInBin, 0o755);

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

describe("I12 fix: per-surface approvals, lifecycle reset and thread tracking", () => {
  const fileFrames = (id: number, itemId: string, threadId = "th-1") => [
    {
      method: "item/started",
      params: {
        threadId,
        turnId: "tu-1",
        item: {
          type: "fileChange",
          id: itemId,
          status: "inProgress",
          changes: [{ path: "src/a.ts", kind: { type: "update" }, diff: "@@ -1 +1 @@\n-a\n+b\n" }],
        },
      },
    },
    { id, method: "item/fileChange/requestApproval", params: { threadId, turnId: "tu-1", itemId, startedAtMs: 1 } },
  ];
  const settle = () => new Promise((r) => setTimeout(r, 30));
  let dir: string;
  let dirty: { uri: Uri; isDirty: boolean; getText: () => string };

  beforeEach(() => {
    dir = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-i12-fix-"));
    fs.mkdirSync(path.join(dir, "src"));
    fs.writeFileSync(path.join(dir, "src/a.ts"), "a\n");
    dirty = { uri: Uri.file(path.join(dir, "src/a.ts")), isDirty: true, getText: () => "a // unsaved\n" };
    registered.textDocuments.push(dirty);
  });
  afterEach(() => fs.rmSync(dir, { recursive: true, force: true }));

  const open = (overrides: Parameters<typeof createHarness>[0] = {}) => {
    const harness = createHarness(overrides);
    harness.options.workspaceFolder = () => dir;
    activate(context, harness.options);
    return harness;
  };
  const rawAnswer = (bridge: { sendMessageFromView(m: unknown): Promise<unknown> }, message: unknown) =>
    bridge.sendMessageFromView({ type: "work/send", message });
  const answers = (child: StandInChild) => child.written.filter((frame) => "result" in frame || "error" in frame);

  test("two surfaces: a raw accept on either hits the dirty-buffer guard and never reaches the child", async () => {
    const harness = open();
    const a = connectPreload(openSidebarView().webview);
    const tab = (registered.commands.get(OPEN_TAB_COMMAND) as () => void)();
    void tab;
    await a.bridge.sendMessageFromView({ type: "work/start" });
    const panel = registered.panels[0];
    const b = connectPreload(panel.webview);
    await b.bridge.sendMessageFromView({ type: "work/start" });
    expect(harness.children).toHaveLength(2);
    for (const [n, child] of harness.children.entries()) {
      for (const frame of fileFrames(100 + n, `it-${n}`)) child.emit(frame);
    }
    await settle();
    await expect(rawAnswer(b.bridge, { id: 101, result: { decision: "accept" } })).rejects.toThrow(/Save or revert/);
    await expect(rawAnswer(b.bridge, { id: 101, result: { decision: "acceptForSession" } })).rejects.toThrow(/Save or revert/);
    await expect(rawAnswer(a.bridge, { id: 100, result: { decision: "accept" } })).rejects.toThrow(/Save or revert/);
    expect(harness.children.flatMap(answers)).toEqual([]);
    // Decline stays possible on either surface.
    await expect(rawAnswer(b.bridge, { id: 101, result: { decision: "decline" } })).resolves.toBeNull();
    expect(answers(harness.children[1])).toEqual([{ id: 101, result: { decision: "decline" } }]);
  });

  test("an answer sent in the same tick as the request cannot race past the coordinator", async () => {
    const harness = open();
    const { bridge } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    const [first, second] = fileFrames(7, "it-race");
    harness.children[0].emit(first);
    harness.children[0].emit(second);
    await expect(rawAnswer(bridge, { id: 7, result: { decision: "accept" } })).rejects.toThrow(/Save or revert/);
    expect(answers(harness.children[0])).toEqual([]);
  });

  test("a malformed answer for a pending approval is rejected, not forwarded", async () => {
    const harness = open();
    const { bridge } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    dirty.isDirty = false;
    for (const frame of fileFrames(8, "it-bad")) harness.children[0].emit(frame);
    await settle();
    await expect(rawAnswer(bridge, { id: 8, error: { code: -1, message: "nope" } })).rejects.toThrow(/invalid/);
    await expect(rawAnswer(bridge, { id: 8, result: {} })).rejects.toThrow(/invalid/);
    await expect(rawAnswer(bridge, { id: 8, result: { decision: "maybe" } })).rejects.toThrow(/invalid/);
    expect(answers(harness.children[0])).toEqual([]);
    await expect(rawAnswer(bridge, { id: 8, result: { decision: "accept" } })).resolves.toBeNull();
    expect(answers(harness.children[0])).toEqual([{ id: 8, result: { decision: "accept" } }]);
  });

  test("child exit clears approvals; a trailing requestApproval after the exit is ignored", async () => {
    const harness = open();
    const { bridge, events } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    for (const frame of fileFrames(9, "it-exit")) harness.children[0].emit(frame);
    await settle();
    expect(registered.contextKeys.get("ragon.approvalPending")).toBe(true);
    harness.children[0].exit(1);
    await settle();
    expect(registered.contextKeys.get("ragon.approvalPending")).toBe(false);
    const before = events.length;
    harness.children[0].emit(fileFrames(10, "it-late")[1]);
    await settle();
    expect(registered.contextKeys.get("ragon.approvalPending")).toBe(false);
    expect(events.length).toBe(before);
  });

  test("a binary-switch restart resets the coordinator, the diff records and the active thread", async () => {
    let binary = "/opt/ragon/bin/ragon";
    const harness = open();
    harness.options.findRagon = () => ({ path: binary, via: "path" });
    const { bridge } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    for (const frame of fileFrames(11, "it-switch")) harness.children[0].emit(frame);
    await settle();
    expect(registered.contextKeys.get("ragon.approvalPending")).toBe(true);
    binary = "/opt/ragon/other/ragon";
    expect(await bridge.sendMessageFromView({ type: "work/start" })).toMatchObject({ started: true });
    expect(registered.contextKeys.get("ragon.approvalPending")).toBe(false);
    expect(await bridge.sendMessageFromView({ type: "approval/openDiff", threadId: "th-1", itemId: "it-switch" })).toMatchObject({
      opened: false,
    });
    await registered.commands.get("ragon.reviewChanges")!();
    expect(registered.warnings.at(-1)?.message).toBe(STRINGS.noActiveThread);
  });

  test.each([
    ["thread/started", { method: "thread/started", params: { thread: { id: "th-new", cwd: "/work/project" } } }],
    ["a thread/start response", { id: 41, result: { thread: { id: "th-new" } } }],
  ])("%s sets the thread Review changes acts on", async (_name, frame) => {
    const harness = open({
      onChildWrite: (child, written) => {
        if (written.method === "review/start") child.emit({ id: written.id, result: { reviewThreadId: "r" } });
      },
    });
    const { bridge } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    if ("method" in frame) harness.children[0].emit(frame);
    else {
      await rawAnswer(bridge, { id: 41, method: "thread/start", params: {} });
      harness.children[0].emit(frame);
    }
    await registered.commands.get("ragon.reviewChanges")!();
    const review = harness.children[0].written.find((w) => w.method === "review/start");
    expect(review?.params).toMatchObject({ threadId: "th-new", target: { type: "uncommittedChanges" } });
  });

  test("withEditorContext shifts text_elements by the UTF-8 byte delta and never double-prefixes", async () => {
    const range = new Range(new Position(0, 0), new Position(0, 1));
    registered.activeEditor = {
      document: { uri: Uri.file(path.join(dir, "src/a.ts")), getText: () => "a" },
      selection: range,
      selections: [range],
    };
    const harness = open();
    const { bridge } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    const text = "héllo ünï";
    const input = { type: "text", text, text_elements: [{ byteRange: { start: 0, end: Buffer.byteLength(text) }, placeholder: "p" }] };
    await rawAnswer(bridge, { id: 1, method: "turn/start", params: { threadId: "th-1", input: [input] } });
    const sent = harness.children[0].written.find((w) => w.method === "turn/start") as { params: { input: { text: string; text_elements: { byteRange: { start: number; end: number } }[] }[] } };
    const out = sent.params.input[0];
    const delta = Buffer.byteLength(out.text) - Buffer.byteLength(text);
    expect(out.text.endsWith(text)).toBe(true);
    expect(delta).toBeGreaterThan(0);
    expect(out.text.startsWith("# Context from my IDE setup:")).toBe(true);
    expect(out.text_elements[0].byteRange).toEqual({ start: delta, end: delta + Buffer.byteLength(text) });
    await rawAnswer(bridge, { id: 2, method: "turn/start", params: { threadId: "th-1", input: [{ type: "text", text: out.text, text_elements: [] }] } });
    const second = harness.children[0].written.filter((w) => w.method === "turn/start")[1] as { params: { input: { text: string }[] } };
    expect(second.params.input[0].text).toBe(out.text);
  });

  const commandFrame = (id: number) => ({
    id,
    method: "item/commandExecution/requestApproval",
    params: { threadId: "th-1", turnId: "tu-1", itemId: `cmd-${id}`, command: "ls", cwd: dir, startedAtMs: 1 },
  });

  test("a malformed answer for a pending command approval is rejected, not forwarded", async () => {
    const harness = open();
    const { bridge } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    harness.children[0].emit(commandFrame(21));
    await settle();
    await expect(rawAnswer(bridge, { id: 21, error: { code: -1, message: "x" } })).rejects.toThrow(/invalid/);
    await expect(rawAnswer(bridge, { id: 21, result: { decision: "bogus" } })).rejects.toThrow(/invalid/);
    await expect(rawAnswer(bridge, { id: 21, result: {} })).rejects.toThrow(/invalid/);
    expect(answers(harness.children[0])).toEqual([]);
  });

  test("a late server request after the exit never reaches the filter, so a raw answer to it goes nowhere", async () => {
    const harness = open();
    const { bridge } = connectPreload(openSidebarView().webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    harness.children[0].exit(1);
    harness.children[0].emit(fileFrames(31, "it-late")[1]);
    await settle();
    await expect(rawAnswer(bridge, { id: 31, result: { decision: "accept" } })).rejects.toThrow();
    expect(answers(harness.children[0])).toEqual([]);
    // A trailing notification must not bring the dead thread back either.
    harness.children[0].emit({ method: "thread/started", params: { thread: { id: "th-ghost", cwd: dir } } });
    await settle();
    await registered.commands.get("ragon.reviewChanges")!();
    expect(registered.warnings.at(-1)?.message).toBe(STRINGS.noActiveThread);
  });

  describe("two surfaces share the registered providers and commands", () => {
    const twoSurfaces = async () => {
      const harness = open();
      const a = connectPreload(openSidebarView().webview);
      (registered.commands.get(OPEN_TAB_COMMAND) as () => void)();
      const b = connectPreload(registered.panels[0].webview);
      await a.bridge.sendMessageFromView({ type: "work/start" });
      await b.bridge.sendMessageFromView({ type: "work/start" });
      dirty.isDirty = false;
      for (const [n, child] of harness.children.entries()) {
        for (const frame of fileFrames(200 + n, `it-${n}`, `th-${n}`)) child.emit(frame);
      }
      await settle();
      await settle();
      return { harness, a, b };
    };
    const proposedUris = () =>
      registered.tabGroups
        .flatMap((group) => group.tabs)
        .map((tab) => (tab.input as { modified?: Uri }).modified)
        .filter((uri): uri is Uri => uri?.scheme === "ragon-proposed");

    test("Accept on a surface's proposed diff answers only that surface's child, and both documents resolve", async () => {
      const { harness } = await twoSurfaces();
      const uris = proposedUris();
      expect(uris).toHaveLength(2);
      const provider = registered.contentProviders.get("ragon-proposed")!;
      for (const uri of uris) expect(String(provider.provideTextDocumentContent(uri))).toContain("b");
      expect(() => provider.provideTextDocumentContent(new Uri("/x", "ragon-proposed", "token=nope"))).toThrow();
      const accept = registered.commands.get("ragon.diff.accept")!;
      const result = (await accept(uris[1])) as { won: boolean };
      expect(result.won).toBe(true);
      expect(answers(harness.children[0])).toEqual([]);
      expect(answers(harness.children[1])).toEqual([{ id: 201, result: { decision: "accept" } }]);
    });

    test("Accept with no target and two pending approvals fails closed", async () => {
      const { harness } = await twoSurfaces();
      registered.tabGroups.forEach((group) => {
        group.tabs.length = 0;
        group.activeTab = undefined;
      });
      expect(await registered.commands.get("ragon.diff.accept")!()).toMatchObject({ won: false });
      expect(await registered.commands.get("ragon.diff.decline")!()).toMatchObject({ won: false });
      expect(harness.children.flatMap(answers)).toEqual([]);
    });

    test("Review changes fails closed when two surfaces each have an active thread", async () => {
      const { harness } = await twoSurfaces();
      await registered.commands.get("ragon.reviewChanges")!();
      expect(registered.warnings.at(-1)?.message).toBe(STRINGS.noActiveThread);
      expect(harness.children.flatMap((child) => child.written.filter((w) => w.method === "review/start"))).toEqual([]);
    });
  });
});

