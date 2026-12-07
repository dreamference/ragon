/** Ragon's VS Code extension: entry point. Registers the panel view, editor tab, child router, and auth watcher. */

import fs from "node:fs";
import path from "node:path";
import * as vscode from "vscode";
import type { Run } from "../../../desktop/electron/src/account";
import { codexHome } from "../../../desktop/electron/src/bridge";
import type { RestartPolicy } from "../../../desktop/shared/server";
import { AUTH_FILE, AccountGate, isAccountMessage, watchFolder, type Watch } from "./account";
import {
  AppServer,
  findRagon,
  notInstalled,
  readAirgapped,
  writeAirgappedDefault,
  type AirgapStatus,
  type AppServerOptions,
  type FinderInput,
  type Found,
} from "./node";
import {
  ApprovalCoordinator,
  DiffApprovalRouter,
  isApprovalIdentity,
  isCommandApprovalDecision,
  isFileChangeDecision,
  type ApprovalHost,
  type SurfaceDiffApprovals,
  type PanelApprovalEvent,
} from "./approvals";
import { CONTEXT_HEADER, applyContext, collectContext, type EditorApi } from "./context";
import { FAILED, PolicyFilter, isRefusal } from "./policy";
import { STRINGS } from "./strings";
import { MEDIA_DIR, SCRIPT_FILE, STYLE_FILE, webviewHtml } from "./webview";

export const VIEW_ID = "ragon.panel";
export const OPEN_TAB_COMMAND = "ragon.openInTab";
export const TAB_VIEW_TYPE = "ragon.tab";
export const ACCOUNT_UPDATED_FRAME = {
  channel: "work://message",
  payload: { method: "account/updated", params: {} },
} as const;

/** Host dependencies injectable by tests; production defaults use the editor API and local filesystem. */
export interface ExtensionOptions {
  env?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
  locale?: () => string;
  executableSetting?: () => string | undefined;
  workspaceFolder?: () => string | null;
  findRagon?: (input: FinderInput) => Found | null;
  spawnServer?: AppServerOptions["spawn"];
  restart?: RestartPolicy | null;
  requestTimeoutMs?: number;
  run?: Run;
  watch?: Watch;
  authSettleMs?: number;
  dirExists?: (dir: string) => boolean;
  composePrompt?: AppServerOptions["composePrompt"];
  airgapped?: (ragon: string, thread: string | null, env: NodeJS.ProcessEnv, cwd: string | null) => Promise<AirgapStatus>;
  airgappedOn?: AppServerOptions["airgappedOn"];
  setAirgappedDefault?: (ragon: string, level: "off" | "on", env: NodeJS.ProcessEnv) => Promise<string>;
}

interface WebviewSurface {
  readonly webview: vscode.Webview;
  onDidDispose?(listener: () => unknown): vscode.Disposable;
}

const activeSessions = new Set<vscode.Disposable>();

export const APPROVAL_CHANNEL = "work://approval";

/** What `trackThread` reads: the thread a frame names, wherever the protocol puts it. */
function threadOf(payload: Record<string, unknown>): string | null {
  const params = isRecord(payload.params) ? payload.params : null;
  const result = isRecord(payload.result) ? payload.result : null;
  if (params && typeof params.threadId === "string") return params.threadId;
  if (params && isRecord(params.thread) && typeof params.thread.id === "string") return params.thread.id;
  if (result && isRecord(result.thread) && typeof result.thread.id === "string") return result.thread.id;
  return null;
}

/**
 * One surface's approvals: its own `ApprovalCoordinator` and `DiffManager`, its active thread, and a
 * queue that serialises server frames, resets and panel answers so none can race ahead of another.
 */
class SurfaceApprovals {
  activeThread: string | null = null;
  private queue: Promise<void> = Promise.resolve();
  readonly entry: SurfaceDiffApprovals;

  constructor(
    router: DiffApprovalRouter,
    private readonly server: AppServer,
    private readonly post: (payload: unknown) => void,
  ) {
    const host: ApprovalHost = {
      sendResponse: (response) => this.server.send(response),
      requestServer: (method, params) => this.server.request(method, params),
      notifyPanel: (event: PanelApprovalEvent) => this.post({ channel: APPROVAL_CHANNEL, payload: event }),
      activeThreadId: () => this.activeThread,
    };
    this.entry = router.create(host);
  }

  get approvals(): ApprovalCoordinator {
    return this.entry.approvals;
  }

  /** Serialises coordinator work so a diff never opens after the `serverRequest/resolved` that closes it. */
  private enqueue(work: () => Promise<void>): Promise<void> {
    const next = this.queue.then(work, work);
    this.queue = next.catch(() => undefined);
    return next;
  }

  /** Resolves once everything queued so far (server frames, resets) has been applied. */
  settled(): Promise<void> {
    return this.queue;
  }

  /** Remembers the thread a frame names so Review changes and Undo work before any item event. */
  trackThread(payload: unknown): void {
    if (!isRecord(payload)) return;
    const thread = threadOf(payload);
    if (thread) this.activeThread = thread;
  }

  /** Feeds one vetted server frame to the coordinator, then opens the diff a file approval asks for. */
  onServerMessage(payload: Record<string, unknown>): void {
    this.trackThread(payload);
    void this.enqueue(async () => {
      const params = isRecord(payload.params) ? payload.params : null;
      try {
        await this.approvals.handleServerMessage(payload);
        if (
          payload.method === "item/fileChange/requestApproval" &&
          params &&
          typeof params.threadId === "string" &&
          typeof params.itemId === "string"
        ) {
          await this.approvals.openFileDiff(params.threadId, params.itemId);
        }
      } catch {
        // A frame the coordinator cannot use never stops the panel; the raw frame was already delivered.
      }
    });
  }

  /** Clears the active thread now and every approval and diff record in queue order. */
  reset(): Promise<void> {
    this.activeThread = null;
    return this.enqueue(async () => {
      await this.approvals.reset();
    });
  }

  /** Resets, then releases the coordinator and its documents. */
  dispose(): void {
    const release = (): void => this.entry.dispose();
    this.reset().then(release, release);
  }
}

/** Where the panel's raw answer to a server request goes when this surface's coordinator holds that request. */
async function routePanelAnswer(surface: SurfaceApprovals, message: unknown): Promise<{ handled: boolean }> {
  await surface.settled();
  if (!isRecord(message) || "method" in message || !("id" in message)) return { handled: false };
  const approvals = surface.approvals;
  const file = approvals.pendingFileApprovals().find((view) => view.requestId === message.id);
  const command = file ? undefined : approvals.pendingCommandApprovals().find((view) => view.requestId === message.id);
  if (!file && !command) return { handled: false };
  // The coordinator holds this request: only a well-formed decision may answer it.
  const decision = isRecord(message.result) ? message.result.decision : undefined;
  if (file) {
    if ("error" in message || !isFileChangeDecision(decision)) throw new Error("the decision is invalid");
    const answer = await approvals.answerFileChange(file, decision, "panel");
    if (!answer.won) throw new Error("message" in answer && answer.message ? answer.message : `the approval was not answered (${answer.reason})`);
    return { handled: true };
  }
  if ("error" in message || !isCommandApprovalDecision(decision)) throw new Error("the decision is invalid");
  const answer = await approvals.answerCommandExecution(command!, decision);
  if (!answer.won) throw new Error(`the approval was not answered (${answer.reason})`);
  return { handled: true };
}

/** The thread an outgoing `turn/start` or `thread/resume` names. */
function outgoingThread(message: unknown): unknown {
  if (!isRecord(message) || (message.method !== "turn/start" && message.method !== "thread/resume")) return null;
  return isRecord(message.params) && typeof message.params.threadId === "string"
    ? { params: { threadId: message.params.threadId } }
    : null;
}

const utf8 = (text: string): number => Buffer.byteLength(text, "utf8");

/** Shifts the byte ranges of the text elements by the context block put in front of the text. */
function shiftElements(elements: unknown, by: number): unknown {
  if (!Array.isArray(elements)) return elements;
  return elements.map((element) => {
    if (!isRecord(element)) return element;
    for (const key of ["byteRange", "byte_range"]) {
      const range = element[key];
      if (isRecord(range) && typeof range.start === "number" && typeof range.end === "number") {
        return { ...element, [key]: { ...range, start: range.start + by, end: range.end + by } };
      }
    }
    return element;
  });
}

/** Puts the §4.1 editor context block ahead of the user's text in an outgoing `turn/start`. */
function withEditorContext(message: unknown): unknown {
  if (!isRecord(message) || message.method !== "turn/start" || !isRecord(message.params)) return message;
  const input = message.params.input;
  if (!Array.isArray(input)) return message;
  const index = input.findIndex((item) => isRecord(item) && item.type === "text" && typeof item.text === "string");
  if (index < 0) return message;
  const item = input[index] as Record<string, unknown>;
  const original = item.text as string;
  if (original.startsWith(CONTEXT_HEADER)) return message;
  let text: string;
  try {
    text = applyContext(collectContext(vscode as unknown as EditorApi), original);
  } catch {
    return message;
  }
  if (text === original) return message;
  const by = utf8(text) - utf8(original);
  const next = { ...item, text } as Record<string, unknown>;
  if ("text_elements" in item) next.text_elements = shiftElements(item.text_elements, by);
  const nextInput = [...input];
  nextInput[index] = next;
  return { ...message, params: { ...message.params, input: nextInput } };
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

interface DirectoryIdentity {
  dev: bigint;
  ino: bigint;
  birthtimeNs: bigint;
}

function statDirectory(dir: string): DirectoryIdentity | null {
  try {
    const stat = fs.statSync(dir, { bigint: true });
    return stat.isDirectory()
      ? { dev: stat.dev, ino: stat.ino, birthtimeNs: stat.birthtimeNs }
      : null;
  } catch {
    return null;
  }
}

/** Points a webview at the extension's `media/` folder and fills it with the bundle's page. */
function fill(webview: vscode.Webview, extensionUri: vscode.Uri): void {
  const media = vscode.Uri.joinPath(extensionUri, MEDIA_DIR);
  webview.options = { enableScripts: true, localResourceRoots: [media] };
  const script = webview.asWebviewUri(vscode.Uri.joinPath(media, SCRIPT_FILE)).toString();
  const style = webview.asWebviewUri(vscode.Uri.joinPath(media, STYLE_FILE)).toString();
  webview.html = webviewHtml(webview.cspSource, script, style);
}

/** Attaches one panel or editor-tab window: its `AppServer`, `PolicyFilter`, `AccountGate`, and `watchAuth`. */
function attachSurface(
  surface: WebviewSurface,
  extensionUri: vscode.Uri,
  options: ExtensionOptions,
  router: DiffApprovalRouter,
  onDisposed?: () => void,
): vscode.Disposable {
  fill(surface.webview, extensionUri);

  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const locale = options.locale ?? (() => vscode.env?.language || "en");
  const executableSetting =
    options.executableSetting ??
    (() => vscode.workspace?.getConfiguration("ragon").get<string>("executable"));
  const workspaceFolder =
    options.workspaceFolder ??
    (() => {
      const first = vscode.workspace?.workspaceFolders?.[0]?.uri;
      return first ? (first.fsPath ?? first.path) : null;
    });
  const locateRagon = options.findRagon ?? findRagon;
  const directoryIdentity = (dir: string): DirectoryIdentity | null => {
    if (options.dirExists) {
      if (!options.dirExists(dir)) return null;
      return statDirectory(dir) ?? { dev: 0n, ino: 0n, birthtimeNs: 0n };
    }
    return statDirectory(dir);
  };
  const watchImpl = options.watch ?? watchFolder;
  const checkAirgapped = options.airgapped ?? readAirgapped;
  const updateAirgappedDefault = options.setAirgappedDefault ?? writeAirgappedDefault;

  let disposed = false;
  let authWatch: {
    home: string;
    dev: bigint;
    ino: bigint;
    birthtimeNs: bigint;
    handle: { close(): void };
  } | null = null;

  const post = (payload: unknown): void => {
    if (disposed || typeof surface.webview.postMessage !== "function") return;
    try {
      void Promise.resolve(surface.webview.postMessage(payload)).catch(() => undefined);
    } catch {
      // The webview is already closing.
    }
  };

  const resolveBinary = (): Found | null =>
    locateRagon({ setting: executableSetting(), env, platform });

  const filter = new PolicyFilter();
  const server = new AppServer(
    {
      message: (payload) => {
        ensureAuthWatch();
        // Record first (queued), then deliver: a panel answer awaits the queue, so it cannot beat the record.
        // Trailing stdout after the child exited never feeds the coordinator (the filter drops its requests).
        if (isRecord(payload) && server.running) surface_.onServerMessage(payload);
        post({ channel: "work://message", payload });
      },
      protocolError: (line) => post({ channel: "work://protocol-error", payload: line }),
      stderr: (line) => {
        ensureAuthWatch();
        post({ channel: "work://stderr", payload: line });
      },
      exit: (code) => {
        void surface_.reset().catch(() => undefined);
        post({ channel: "work://exit", payload: code });
      },
    },
    {
      env,
      cwd: workspaceFolder() ?? undefined,
      restart: options.restart,
      filter,
      spawn: options.spawnServer,
      composePrompt: options.composePrompt,
      airgappedOn: options.airgappedOn,
      requestTimeoutMs: options.requestTimeoutMs,
    },
  );

  const surface_ = new SurfaceApprovals(router, server, post);

  const gate = new AccountGate(
    {
      server,
      ragon: () => server.ragonPath ?? resolveBinary()?.path ?? null,
      locale,
      run: options.run,
      env,
      refresh: () => post({ channel: ACCOUNT_UPDATED_FRAME.channel, payload: { method: "account/updated", params: {} } }),
    },
    filter,
  );

  function ensureAuthWatch(): void {
    if (disposed) return;
    const home = codexHome(env);
    const dir = home ? directoryIdentity(home) : null;
    if (!home || !dir) {
      if (authWatch) {
        authWatch.handle.close();
        authWatch = null;
      }
      return;
    }
    if (
      authWatch &&
      authWatch.home === home &&
      authWatch.dev === dir.dev &&
      authWatch.ino === dir.ino &&
      authWatch.birthtimeNs === dir.birthtimeNs
    ) {
      return;
    }
    if (authWatch) {
      authWatch.handle.close();
      authWatch = null;
    }
    let attached = false;
    const selfName = path.basename(home);
    const handle = gate.watchAuth(
      home,
      (folder, listener) => {
        const inner = watchImpl(folder, (name) => {
          listener(name);
          if (name !== null && name !== AUTH_FILE && path.basename(name) === selfName) {
            ensureAuthWatch();
          }
        });
        attached = true;
        return inner;
      },
      options.authSettleMs,
    );
    if (attached) {
      authWatch = { home, dev: dir.dev, ino: dir.ino, birthtimeNs: dir.birthtimeNs, handle };
    }
  }

  /** A panel frame: an answer to an approval the coordinator holds goes through it, anything else is vetted and sent. */
  async function sendFromPanel(message: unknown): Promise<void> {
    if ((await routePanelAnswer(surface_, message)).handled) return;
    await server.send(withEditorContext(message));
    surface_.trackThread(outgoingThread(message));
  }

  async function dispatchMessage(message: unknown): Promise<unknown> {
    if (isAccountMessage(message)) {
      const answer = await gate.handle(message);
      ensureAuthWatch();
      if (isRefusal(answer)) throw new Error(answer[FAILED]);
      return answer;
    }
    if (isRecord(message) && typeof message.type === "string") {
      switch (message.type) {
        case "work/start": {
          if (disposed) throw new Error("the panel is closed");
          const setting = executableSetting();
          const found = locateRagon({ setting, env, platform });
          if (!found) throw new Error(notInstalled(setting, platform).message);
          const started = server.start(found);
          // A fresh child (first start, restart, binary switch) never inherits the old one's state.
          if (started.started) await surface_.reset();
          if (disposed) {
            server.stop();
            throw new Error("the panel is closed");
          }
          ensureAuthWatch();
          return started;
        }
        case "work/stop":
          server.stop();
          void surface_.reset().catch(() => undefined);
          return null;
        case "approval/answerFile":
        case "approval/answerCommand": {
          if (!isApprovalIdentity(message.identity)) throw new Error("the approval identity is invalid");
          const coordinator = surface_.approvals;
          if (message.type === "approval/answerFile") {
            if (!isFileChangeDecision(message.decision)) throw new Error("the decision is invalid");
            return coordinator.answerFileChange(message.identity, message.decision, "panel");
          }
          if (!isCommandApprovalDecision(message.decision)) throw new Error("the decision is invalid");
          return coordinator.answerCommandExecution(message.identity, message.decision);
        }
        case "approval/openDiff": {
          if (typeof message.threadId !== "string" || typeof message.itemId !== "string") {
            throw new Error("threadId and itemId must be strings");
          }
          return surface_.approvals.openFileDiff(message.threadId, message.itemId);
        }
        case "work/target":
          ensureAuthWatch();
          return { cwd: workspaceFolder(), thread: null };
        case "work/airgapped": {
          if (message.thread !== undefined && message.thread !== null && typeof message.thread !== "string") {
            throw new Error("thread must be a string or null");
          }
          ensureAuthWatch();
          const setting = executableSetting();
          const found = locateRagon({ setting, env, platform });
          if (!found) return { level: "off", source: notInstalled(setting, platform).message };
          return checkAirgapped(found.path, typeof message.thread === "string" ? message.thread : null, env, workspaceFolder());
        }
        case "work/airgapped-default": {
          if (message.level !== "off" && message.level !== "on") {
            throw new Error("the level is off or on");
          }
          ensureAuthWatch();
          const setting = executableSetting();
          const found = locateRagon({ setting, env, platform });
          if (!found) throw new Error(notInstalled(setting, platform).message);
          return updateAirgappedDefault(found.path, message.level, env);
        }
        case "work/send": {
          if (!Object.hasOwn(message, "message") || Object.keys(message).some((key) => key !== "type" && key !== "message")) {
            throw new Error("work/send carries only type and message");
          }
          await sendFromPanel(message.message);
          ensureAuthWatch();
          return null;
        }
        default: {
          const label = /^[A-Za-z0-9/_-]{1,64}$/.test(message.type) ? message.type : "that message";
          throw new Error(`the Ragon panel does not send ${label}`);
        }
      }
    }
    await sendFromPanel(message);
    ensureAuthWatch();
    return null;
  }

  async function onRawMessage(raw: unknown): Promise<void> {
    if (disposed || !isRecord(raw)) return;
    const id = raw.ragonRequest;
    if (typeof id !== "number" || !Number.isFinite(id) || !Object.hasOwn(raw, "message")) return;
    try {
      const result = await dispatchMessage(raw.message);
      post({ ragonReply: id, result });
    } catch (error) {
      post({ ragonReply: id, error: error instanceof Error ? error.message : String(error) });
    }
  }

  ensureAuthWatch();

  const messageSub =
    typeof surface.webview.onDidReceiveMessage === "function"
      ? surface.webview.onDidReceiveMessage((raw: unknown) => {
          void onRawMessage(raw);
        })
      : undefined;

  let disposeSub: vscode.Disposable | undefined;
  const session: vscode.Disposable = {
    dispose() {
      if (disposed) return;
      disposed = true;
      activeSessions.delete(session);
      surface_.dispose();
      onDisposed?.();
      if (authWatch) {
        authWatch.handle.close();
        authWatch = null;
      }
      server.stop();
      messageSub?.dispose();
      disposeSub?.dispose();
    },
  };

  disposeSub = surface.onDidDispose?.(() => session.dispose());
  activeSessions.add(session);
  return session;
}

/** A headless panel for the real-editor runs: what the webview would post, and one request/answer call. */
export interface E2eSurface {
  readonly events: unknown[];
  send(message: unknown): Promise<unknown>;
  dispose(): void;
}

/** The only thing `activate` returns, and only when `RAGON_VSCODE_E2E=1` is in the editor's environment. */
export interface ExtensionApi {
  e2e?: { attach(): E2eSurface };
}

/** Builds a webview stand-in whose messages the real host code handles exactly as a panel's. */
function headlessSurface(): { surface: WebviewSurface; surfaceApi: Omit<E2eSurface, "dispose"> } {
  const listeners = new Set<(raw: unknown) => unknown>();
  const events: unknown[] = [];
  const waiting = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>();
  let next = 0;
  const webview = {
    options: {},
    html: "",
    cspSource: "",
    asWebviewUri: (uri: vscode.Uri) => uri,
    postMessage: (payload: unknown) => {
      events.push(payload);
      if (isRecord(payload) && typeof payload.ragonReply === "number") {
        const pending = waiting.get(payload.ragonReply);
        waiting.delete(payload.ragonReply);
        if (typeof payload.error === "string") pending?.reject(new Error(payload.error));
        else pending?.resolve(payload.result);
      }
      return Promise.resolve(true);
    },
    onDidReceiveMessage: (listener: (raw: unknown) => unknown) => {
      listeners.add(listener);
      return { dispose: () => listeners.delete(listener) } as vscode.Disposable;
    },
  };
  return {
    surface: { webview: webview as unknown as vscode.Webview },
    surfaceApi: {
      events,
      send: (message) =>
        new Promise((resolve, reject) => {
          const id = ++next;
          waiting.set(id, { resolve, reject });
          for (const listener of listeners) listener({ ragonRequest: id, message });
        }),
    },
  };
}

/** Activates the extension: the side-bar view and the command that opens the same page as an editor tab. */
export function activate(context: vscode.ExtensionContext, options: ExtensionOptions = {}): ExtensionApi | undefined {
  let viewSession: vscode.Disposable | null = null;
  const workspaceRoots = options.workspaceFolder
    ? () => {
        const folder = options.workspaceFolder?.();
        return folder ? [folder] : [];
      }
    : undefined;
  const router = new DiffApprovalRouter({ workspaceRoots });
  router.register(context);
  const tabSessions = new Set<vscode.Disposable>();

  const provider: vscode.WebviewViewProvider = {
    resolveWebviewView(view) {
      viewSession?.dispose();
      viewSession = attachSurface(view, context.extensionUri, options, router, () => {
        viewSession = null;
      });
    },
  };

  const viewRegistration = vscode.window.registerWebviewViewProvider(VIEW_ID, provider, {
    webviewOptions: { retainContextWhenHidden: true },
  });
  const commandRegistration = vscode.commands.registerCommand(OPEN_TAB_COMMAND, () => {
    const panel = vscode.window.createWebviewPanel(TAB_VIEW_TYPE, STRINGS.tabTitle, vscode.ViewColumn.Beside, {
      enableScripts: true,
      retainContextWhenHidden: true,
    });
    const tabSession = attachSurface(panel, context.extensionUri, options, router, () => {
      tabSessions.delete(tabSession);
    });
    tabSessions.add(tabSession);
  });

  context.subscriptions.push(
    {
      dispose() {
        viewSession?.dispose();
        viewRegistration.dispose();
      },
    },
    {
      dispose() {
        for (const tabSession of [...tabSessions]) tabSession.dispose();
        commandRegistration.dispose();
      },
    },
  );

  // Only an editor started for a test (extension tests mode) and told so by its environment gets the hook.
  const testing = context.extensionMode === vscode.ExtensionMode?.Test;
  if (!testing || (options.env ?? process.env).RAGON_VSCODE_E2E !== "1") return undefined;
  return {
    e2e: {
      attach() {
        const { surface, surfaceApi } = headlessSurface();
        const session = attachSurface(surface, context.extensionUri, options, router);
        tabSessions.add(session);
        return { ...surfaceApi, dispose: () => session.dispose() };
      },
    },
  };
}

export function deactivate(): void {
  for (const session of [...activeSessions]) session.dispose();
}
