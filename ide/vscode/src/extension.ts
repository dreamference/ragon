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
import { offerInstall, placement } from "./container";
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
  webview.html = webviewHtml(webview.cspSource, script, style, webview.asWebviewUri(vscode.Uri.joinPath(media, "preload.js")).toString());
}

/** Attaches one panel or editor-tab window: its `AppServer`, `PolicyFilter`, `AccountGate`, and `watchAuth`. */
function attachSurface(
  surface: WebviewSurface,
  extensionUri: vscode.Uri,
  options: ExtensionOptions,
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

  let outstandingPosts = 0;
  const post = (payload: unknown): void => {
    if (disposed || typeof surface.webview.postMessage !== "function") return;
    if (outstandingPosts >= 256) {
      session.dispose();
      return;
    }
    outstandingPosts++;
    try {
      void Promise.resolve(surface.webview.postMessage(payload)).catch(() => undefined).finally(() => { outstandingPosts--; });
    } catch {
      outstandingPosts--;
    }
  };

  const resolveBinary = (): Found | null =>
    locateRagon({ setting: executableSetting(), env, platform });

  const filter = new PolicyFilter();
  const server = new AppServer(
    {
      message: (payload) => {
        ensureAuthWatch();
        post({ channel: "work://message", payload });
      },
      protocolError: (line) => post({ channel: "work://protocol-error", payload: line }),
      stderr: (line) => {
        ensureAuthWatch();
        post({ channel: "work://stderr", payload: line });
      },
      exit: (code) => post({ channel: "work://exit", payload: code }),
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
          if (disposed) {
            server.stop();
            throw new Error("the panel is closed");
          }
          ensureAuthWatch();
          return started;
        }
        case "work/stop":
          server.stop();
          return null;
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
          if (!found) return { level: "on", source: notInstalled(setting, platform).message };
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
          await server.send(message.message);
          ensureAuthWatch();
          return null;
        }
        default: {
          const label = /^[A-Za-z0-9/_-]{1,64}$/.test(message.type) ? message.type : "that message";
          throw new Error(`the Ragon panel does not send ${label}`);
        }
      }
    }
    await server.send(message);
    ensureAuthWatch();
    return null;
  }

  let inFlight = 0;
  async function onRawMessage(raw: unknown): Promise<void> {
    if (disposed || !isRecord(raw)) return;
    const id = raw.ragonRequest;
    if (typeof id !== "number" || !Number.isFinite(id) || !Object.hasOwn(raw, "message")) return;
    if (inFlight >= 256) { post({ ragonReply: id, error: "too many pending requests" }); return; }
    inFlight++;
    try {
      if (Buffer.byteLength(JSON.stringify(raw)) > 1024 * 1024) throw new Error("panel request exceeds size limit");
      const result = await dispatchMessage(raw.message);
      post({ ragonReply: id, result });
    } catch (error) {
      post({ ragonReply: id, error: error instanceof Error ? error.message : String(error) });
    } finally {
      inFlight--;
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

/** Activates the extension: the side-bar view and the command that opens the same page as an editor tab. */
export function activate(context: vscode.ExtensionContext, options: ExtensionOptions = {}): void {
  let viewSession: vscode.Disposable | null = null;
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const setting = (options.executableSetting ?? (() => vscode.workspace?.getConfiguration("ragon").get<string>("executable")))();
  const found = (options.findRagon ?? findRagon)({ env, platform, setting });
  const missingContainer = !found && placement(vscode.env.remoteName) === "container";
  if (missingContainer) {
    void offerInstall({
      offer: (message, action) => vscode.window.showInformationMessage(message, action),
      copy: (text) => vscode.env.clipboard.writeText(text),
    }, STRINGS.containerNoRagon, STRINGS.copyInstallCommand);
  }
  const sessionOptions = { ...options, findRagon: () => found };
  const tabSessions = new Set<vscode.Disposable>();

  const provider: vscode.WebviewViewProvider = {
    resolveWebviewView(view) {
      viewSession?.dispose();
      if (missingContainer) { fill(view.webview, context.extensionUri); return; }
      viewSession = attachSurface(view, context.extensionUri, sessionOptions, () => {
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
    if (missingContainer) { fill(panel.webview, context.extensionUri); return; }
    const tabSession = attachSurface(panel, context.extensionUri, sessionOptions, () => {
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
}

export function deactivate(): void {
  for (const session of [...activeSessions]) session.dispose();
}
