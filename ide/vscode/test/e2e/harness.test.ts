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
import { type FakeTextDocument, FakeWebviewView, registered, reset, Uri } from "../mocks/vscode";
import { ACCEPT_DIFF_COMMAND, DECLINE_DIFF_COMMAND } from "../../src/approvals";
import { activate } from "../../src/extension";
import { CONTEXT_HEADER } from "../../src/context";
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

function startExtension(ragonPath: string) {
  activate({ extensionUri: new Uri("/ext"), subscriptions } as never, {
    env: { CODEX_HOME: home, PATH: process.env.PATH ?? "/usr/bin" },
    executableSetting: () => ragonPath,
    workspaceFolder: () => workspace,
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

  // Scenario 1 of T7 (editor selection → context at the stand-in) needs the panel to attach the
  // §4.1 block to outgoing turns. No row on this base does that yet (context.ts has no caller in
  // the panel path). Expected to fail until that wiring lands; it flips to red when it does, so
  // the next author removes `.fails` here.
  test.fails("sends the editor selection as the §4.1 context block ahead of the user's text", async () => {
    const ragonPath = writeStandIn(home, home);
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
    expect(text).toContain(CONTEXT_HEADER);
    expect(text).toContain("fetcher/client.py");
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

  // Accept on the proposed diff needs the approval's `ragon-proposed:` diff to open. Nothing in
  // ide/vscode opens it: `ApprovalManager.openFileDiff` has no caller, and no command or panel message
  // reaches it. Expected to fail until that wiring lands; then the next author removes `.fails`.
  test.fails("Accept on the proposed diff answers the app-server with accept", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    expect(registered.commands.has(ACCEPT_DIFF_COMMAND)).toBe(true); // I7: activation never calls registerDiffAndApprovals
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

  // The same wiring gap, for the dirty-buffer guard: Accept must be refused, with the panel's
  // "Save or revert ... first", and the buffer keeps what the user typed.
  test.fails("Accept is refused while the target has unsaved edits and the buffer keeps its text", async () => {
    const ragonPath = writeStandIn(home, home);
    startExtension(ragonPath);
    expect(registered.commands.has(ACCEPT_DIFF_COMMAND)).toBe(true); // I7: activation never calls registerDiffAndApprovals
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

  // The root cause of the two gaps above: `ragon.diff.accept` is in the manifest, but activation never
  // registers it (`registerDiffAndApprovals` in approvals.ts has no caller in extension.ts).
  test.fails("activation registers ragon.diff.accept and ragon.diff.decline (I7 wiring)", () => {
    startExtension(writeStandIn(home, home));
    expect(registered.commands.has(ACCEPT_DIFF_COMMAND)).toBe(true);
    expect(registered.commands.has(DECLINE_DIFF_COMMAND)).toBe(true);
  });
});
