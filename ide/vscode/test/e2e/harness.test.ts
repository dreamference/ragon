/**
 * T7, in-process: the extension host's `activate()` drives the scripted app-server
 * (`desktop/electron/e2e/stand-in.ts`, generated as a real executable and spawned over stdio).
 * Deterministic and fast: no VS Code download, no display. The real-editor run is `test:e2e`.
 */
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { runInNewContext } from "node:vm";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { received, writeStandIn } from "../../../../desktop/electron/e2e/stand-in";
import { createRequire } from "node:module";
import { ExtensionMode, type FakeTextDocument, FakeWebviewView, Range, registered, reset, Uri } from "../mocks/vscode";
import { ACCEPT_DIFF_COMMAND, DECLINE_DIFF_COMMAND } from "../../src/diff";
import { activate } from "../../src/extension";
import { CONTEXT_HEADER, REQUEST_DELIMITER } from "../../src/context";
import { STRINGS } from "../../src/strings";

const preloadSource = readFileSync(new URL("../../media/preload.js", import.meta.url), "utf8");

/** The stand-in's `client.py`: lines 12–17 are the hunk's context, so `DIFF` applies to it. */
const CLIENT_PY = [
  ...Array.from({ length: 11 }, (_, i) => `# filler ${i + 1}`),
  "    for attempt in range(attempts):",
  "        try:",
  "            return session.get(url, timeout=10)",
  "        except ConnectionError:",
  "            time.sleep(1)",
  "    return None",
  "",
].join("\n");

/** Connects the real `media/preload.js` bridge in a VM context to a `FakeWebview`. */
function connectPreload(webview: FakeWebviewView["webview"]) {
  const events: unknown[] = [];
  const listeners: ((event: { data: unknown }) => void)[] = [];
  const windowObj: Record<string, unknown> = {
    addEventListener: (_name: string, listener: (event: { data: unknown }) => void) => listeners.push(listener),
  };
  let seen = webview.posted.length;
  const origPost = webview.postMessage.bind(webview);
  webview.postMessage = (data: unknown) => {
    const p = origPost(data);
    while (seen < webview.posted.length) {
      const next = webview.posted[seen++];
      events.push(next);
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

function openSidebarView(): FakeWebviewView {
  const view = new FakeWebviewView();
  (registered.views[0].provider as { resolveWebviewView(v: unknown): void }).resolveWebviewView(view);
  return view;
}

/** The app-server answers in `received.jsonl` one line per request; this waits until one matches. */
async function waitForReceived(home: string, match: (line: Record<string, unknown>) => boolean) {
  let found: Record<string, unknown> | undefined;
  await vi.waitFor(
    () => {
      found = received(home).find(match) as Record<string, unknown> | undefined;
      expect(found).toBeDefined();
    },
    { timeout: 4_000, interval: 20 },
  );
  return found!;
}

/** The proposed side of the diff tab the approval opened (fails when none opened). */
async function diffTargetUri(): Promise<Uri> {
  const tab = await vi.waitFor(
    () => {
      const found = registered.tabGroups.flatMap((group) => group.tabs).find((t) => t.input && "modified" in (t.input as object));
      expect(found).toBeDefined();
      return found!;
    },
    { timeout: 4_000 },
  );
  return (tab.input as { modified: Uri }).modified;
}

let home: string;
let workspace: string;
let subscriptions: { dispose(): void }[];

beforeEach(() => {
  reset();
  home = mkdtempSync(path.join(os.tmpdir(), "ragon-ide-e2e-"));
  workspace = path.join(home, "src", "fetcher");
  mkdirSync(workspace, { recursive: true });
  writeFileSync(path.join(workspace, "client.py"), CLIENT_PY);
  subscriptions = [];
});

afterEach(() => {
  for (const sub of subscriptions) sub.dispose();
  rmSync(home, { recursive: true, force: true });
});

function startExtension(ragonPath: string, folder: string = workspace) {
  activate({ extensionUri: new Uri("/ext"), subscriptions } as never, {
    env: { CODEX_HOME: home, PATH: process.env.PATH ?? "/usr/bin" },
    executableSetting: () => ragonPath,
    workspaceFolder: () => folder,
    dirExists: () => true,
    watch: () => ({ close() {} }) as never,
    authSettleMs: 0,
    requestTimeoutMs: 5_000,
    restart: null,
  });
}

describe("T7 in-process: the host drives the stand-in app-server over stdio", () => {
  test("a user message reaches the app-server as a turn/start on the Work thread", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    const view = openSidebarView();
    const { bridge } = connectPreload(view.webview);

    expect(await bridge.sendMessageFromView({ type: "work/start" })).toMatchObject({ started: true });
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 101, method: "turn/start", params: { threadId: "n-ide-1", input: [{ type: "text", text: "Summarise the retry loop", text_elements: [] }] } },
    });

    const turn = await waitForReceived(home, (line) => line.method === "turn/start");
    expect(turn.id).toBe(101);
  });

  // Scenario 1 of T7: the editor selection reaches the app-server as the §4.1 context block (I5).
  test("sends the editor selection as the §4.1 context block ahead of the user's text", async () => {
    const ragonPath = writeStandIn(home, home);
    registered.workspaceFolders = [{ uri: Uri.file(path.join(home, "src")) }];
    const selected = "for attempt in range(attempts):";
    const selection = new Range(11, 0, 11, selected.length);
    registered.activeEditor = {
      document: { uri: Uri.file(path.join(workspace, "client.py")), getText: () => selected },
      selection,
      selections: [selection],
    };
    startExtension(ragonPath);
    const view = openSidebarView();
    const { bridge } = connectPreload(view.webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 102, method: "turn/start", params: { threadId: "n-ide-1", input: [{ type: "text", text: "Why does the loop return None?", text_elements: [] }] } },
    });
    const turn = await waitForReceived(home, (line) => line.method === "turn/start");
    const text = JSON.stringify(turn.params);
    const sent = (turn.params as { input: { text: string }[] }).input[0].text;
    expect(sent.startsWith(CONTEXT_HEADER)).toBe(true);
    expect(text).toContain("fetcher/client.py");
    expect(text).toContain(selected);
    expect(sent.endsWith(`${REQUEST_DELIMITER}\nWhy does the loop return None?`)).toBe(true);
  });

  test("a file change waiting for approval reaches the panel", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 103, method: "turn/start", params: { threadId: "n-ide-1", input: [{ type: "text", text: "Fix the retry with a file change to approve", text_elements: [] }] } },
    });
    await vi.waitFor(() => expect(JSON.stringify(events)).toContain("item/fileChange/requestApproval"), { timeout: 4_000 });
  });

  test("Accept on the proposed diff answers the app-server with accept", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    expect(registered.commands.has(ACCEPT_DIFF_COMMAND)).toBe(true);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 104, method: "turn/start", params: { threadId: "n-ide-1", input: [{ type: "text", text: "Fix the retry with a file change to approve", text_elements: [] }] } },
    });
    await vi.waitFor(() => expect(JSON.stringify(events)).toContain("item/fileChange/requestApproval"), { timeout: 4_000 });
    const modified = await diffTargetUri();
    await registered.commands.get(ACCEPT_DIFF_COMMAND)!(modified);
    const answer = await waitForReceived(home, (line) => (line.result as { decision?: unknown } | undefined)?.decision === "accept");
    expect(String(answer.id)).toMatch(/^approve-file-/);
  });

  // The dirty-buffer guard: Accept is refused, with the panel's "Save or revert ... first", and the buffer keeps what the user typed.
  test("Accept is refused while the target has unsaved edits and the buffer keeps its text", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    expect(registered.commands.has(ACCEPT_DIFF_COMMAND)).toBe(true);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);
    const dirtyText = "# typed but not saved\n";
    const dirtyDoc: FakeTextDocument = { uri: Uri.file(path.join(workspace, "client.py")), isDirty: true, getText: () => dirtyText };
    registered.textDocuments.push(dirtyDoc);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 105, method: "turn/start", params: { threadId: "n-ide-1", input: [{ type: "text", text: "Fix the retry with a file change to approve", text_elements: [] }] } },
    });
    await vi.waitFor(() => expect(JSON.stringify(events)).toContain("item/fileChange/requestApproval"), { timeout: 4_000 });
    await registered.commands.get(ACCEPT_DIFF_COMMAND)!(await diffTargetUri());
    await vi.waitFor(() => expect(JSON.stringify(events)).toContain(STRINGS.saveOrRevertFirst("client.py")), { timeout: 4_000 });
    expect(dirtyDoc.getText()).toBe(dirtyText);
  });

  test("activation registers ragon.diff.accept and ragon.diff.decline", () => {
    startExtension(writeStandIn(home, home));
    expect(registered.commands.has(ACCEPT_DIFF_COMMAND)).toBe(true);
    expect(registered.commands.has(DECLINE_DIFF_COMMAND)).toBe(true);
  });

  // An unapproved file change that lands on a buffer with unsaved edits (spec §6): the warning
  // offers "Compare", and the buffer keeps what the user typed.
  test("a completed file change on a dirty buffer warns with Compare and keeps the buffer", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);
    const dirtyText = "# typed but not saved\n";
    const dirtyDoc: FakeTextDocument = { uri: Uri.file(path.join(workspace, "report.md")), isDirty: true, getText: () => dirtyText };
    registered.textDocuments.push(dirtyDoc);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 106, method: "thread/start", params: { cwd: workspace } },
    });
    const threadId = await vi.waitFor(
      () => {
        const frame = events.find((e) => (e as { payload?: { id?: unknown } }).payload?.id === 106) as
          | { payload: { result: { thread: { id: string } } } }
          | undefined;
        expect(frame).toBeDefined();
        return frame!.payload.result.thread.id;
      },
      { timeout: 4_000 },
    );
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 107, method: "turn/start", params: { threadId, input: [{ type: "text", text: "Write the answer with a report", text_elements: [] }] } },
    });
    await vi.waitFor(() => expect(JSON.stringify(events)).toContain("diff/dirtyWarning"), { timeout: 4_000 });
    expect(registered.warnings.some((w) => w.items.includes(STRINGS.compareAction))).toBe(true);
    expect(dirtyDoc.getText()).toBe(dirtyText);
  });

  // The panel answers approvals with the raw frame too: that frame goes through the coordinator, so
  // the dirty-buffer guard holds on this path as well, and the app-server never hears an accept.
  test("a raw panel accept on a dirty buffer is refused and the app-server hears nothing", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);
    registered.textDocuments.push({ uri: Uri.file(path.join(workspace, "client.py")), isDirty: true, getText: () => "# unsaved\n" });
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 108, method: "turn/start", params: { threadId: "n-ide-1", input: [{ type: "text", text: "Fix the retry with a file change to approve", text_elements: [] }] } },
    });
    await vi.waitFor(() => expect(JSON.stringify(events)).toContain("item/fileChange/requestApproval"), { timeout: 4_000 });
    const frame = events.find((e) => (e as { payload?: { method?: string } }).payload?.method === "item/fileChange/requestApproval") as { payload: { id: string } };
    await expect(
      bridge.sendMessageFromView({ type: "work/send", message: { id: frame.payload.id, result: { decision: "accept" } } }),
    ).rejects.toThrow(/client\.py/);
    // A later decline still gets through the same path, so the guard blocks accepts only.
    await bridge.sendMessageFromView({ type: "work/send", message: { id: frame.payload.id, result: { decision: "decline" } } });
    const answer = await waitForReceived(home, (line) => line.id === frame.payload.id);
    expect((answer.result as { decision: string }).decision).toBe("decline");
    expect(received(home).some((line) => (line.result as { decision?: unknown } | undefined)?.decision === "accept")).toBe(false);
  });

  test("the panel's approval routes refuse a wrong identity, and review and undo are not panel messages", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    const view = openSidebarView();
    const { bridge, events } = connectPreload(view.webview);
    await bridge.sendMessageFromView({ type: "work/start" });
    await bridge.sendMessageFromView({
      type: "work/send",
      message: { jsonrpc: "2.0", id: 109, method: "turn/start", params: { threadId: "n-ide-1", input: [{ type: "text", text: "Fix the retry with a file change to approve", text_elements: [] }] } },
    });
    await vi.waitFor(() => expect(JSON.stringify(events)).toContain("item/fileChange/requestApproval"), { timeout: 4_000 });
    const frame = events.find((e) => (e as { payload?: { method?: string } }).payload?.method === "item/fileChange/requestApproval") as { payload: { id: string; params: { threadId: string; turnId: string; itemId: string } } };
    const identity = { requestId: frame.payload.id, threadId: frame.payload.params.threadId, turnId: "other-turn", itemId: frame.payload.params.itemId };
    const wrong = (await bridge.sendMessageFromView({ type: "approval/answerFile", identity, decision: "accept" })) as { won: boolean; reason: string };
    expect(wrong).toMatchObject({ won: false, reason: "identityMismatch" });
    await expect(bridge.sendMessageFromView({ type: "review/changes" })).rejects.toThrow(/does not send/);
    await expect(bridge.sendMessageFromView({ type: "undo/turn" })).rejects.toThrow(/does not send/);
    // The right identity wins.
    const right = (await bridge.sendMessageFromView({ type: "approval/answerFile", identity: { ...identity, turnId: frame.payload.params.turnId }, decision: "accept" })) as { won: boolean };
    expect(right.won).toBe(true);
    await waitForReceived(home, (line) => line.id === frame.payload.id);
  });

  test("a second window has its own coordinator and never sees the first window's items", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    const first = openSidebarView();
    const a = connectPreload(first.webview);
    await a.bridge.sendMessageFromView({ type: "work/start" });
    const second = openSidebarView();
    const b = connectPreload(second.webview);
    await expect(b.bridge.sendMessageFromView({ type: "approval/openDiff", threadId: "n-ide-1", itemId: "x" })).resolves.toMatchObject({ opened: false });
  });

  describe("the e2e hook the real-editor suites use", () => {
    const require = createRequire(import.meta.url);
    const frames = require("./suite/frames.cjs") as Record<string, (...args: unknown[]) => Record<string, unknown>>;

    function startWithHook(ragonPath: string, extensionMode: number, flag: string | undefined) {
      return activate({ extensionUri: new Uri("/ext"), subscriptions, extensionMode } as never, {
        env: { CODEX_HOME: home, PATH: process.env.PATH ?? "/usr/bin", ...(flag ? { RAGON_VSCODE_E2E: flag } : {}) },
        executableSetting: () => ragonPath,
        workspaceFolder: () => workspace,
        dirExists: () => true,
        watch: () => ({ close() {} }) as never,
        authSettleMs: 0,
        requestTimeoutMs: 5_000,
        restart: null,
      });
    }

    test("is absent outside test mode and without the environment flag", () => {
      const ragonPath = writeStandIn(home, home);
      expect(startWithHook(ragonPath, ExtensionMode.Production, "1")).toBeUndefined();
      reset();
      expect(startWithHook(ragonPath, ExtensionMode.Test, undefined)).toBeUndefined();
      reset();
      expect(startWithHook(ragonPath, ExtensionMode.Test, "0")).toBeUndefined();
    });

    test("drives a turn and a diff approval through the same host code as a panel", async () => {
      const ragonPath = writeStandIn(home, home);
      const api = startWithHook(ragonPath, ExtensionMode.Test, "1");
      const surface = api!.e2e!.attach();
      expect(await surface.send({ type: "work/start" })).toMatchObject({ started: true });
      await surface.send({ type: "work/send", message: frames.turnStart(5, "n-ide-1", "Fix the retry with a file change to approve") });
      await vi.waitFor(() => expect(JSON.stringify(surface.events)).toContain("item/fileChange/requestApproval"), { timeout: 4_000 });
      const modified = await diffTargetUri();
      expect(await registered.commands.get(ACCEPT_DIFF_COMMAND)!(modified)).toMatchObject({ won: true });
      await waitForReceived(home, (line) => (line.result as { decision?: unknown } | undefined)?.decision === "accept");
      surface.dispose();
    });

    test("the audit's frames (initialize, initialized, thread/start, turn/start) pass the host's policy", async () => {
      const ragonPath = writeStandIn(home, home);
      const api = startWithHook(ragonPath, ExtensionMode.Test, "1");
      const surface = api!.e2e!.attach();
      await surface.send({ type: "work/start" });
      const send = (message: unknown) => surface.send({ type: "work/send", message });
      await send(frames.initialize(1));
      await send(frames.initialized());
      await send(frames.threadStart(2, workspace));
      await send(frames.turnStart(3, "n-ide-1", "Say hello."));
      const methods = (await waitForReceived(home, (line) => line.method === "turn/start")).method;
      expect(methods).toBe("turn/start");
      surface.dispose();
    });
  });
});

