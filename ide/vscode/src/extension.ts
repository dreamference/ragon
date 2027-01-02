/** Ragon's VS Code extension: entry point. Registers the panel view, editor tab, child router, and auth watcher. */

import fs from "node:fs";
import path from "node:path";
import * as vscode from "vscode";
import type { Run } from "../../../desktop/electron/src/account";
import { codexHome } from "../../../desktop/electron/src/bridge";
import { listNodes } from "../../../desktop/electron/src/nodes";
import { advise, advisorStatus, type AdviseRunner } from "../../../desktop/electron/src/advisor";
import { writeWorkAttachment } from "../../../desktop/electron/src/attachments";
import { webUrl } from "../../../desktop/electron/src/links";
import { command } from "../../../desktop/electron/src/platform";
import { execTimed, restartDelay, resultLost, type RestartPolicy } from "../../../desktop/shared/server";
import { AccountGate, isAccountMessage, pinFolder, watchAbove, watchFolder, type Watch } from "./account";
import {
  AppServer,
  countsAsAirgapOn,
  DEFAULT_RESTART,
  findRagon,
  notInstalled,
  readAirgapped,
  writeAirgappedDefault,
  type AirgapStatus,
  type AppServerOptions,
  type FinderInput,
  type Found,
} from "./node";
import { canonicalRoot, diffPathKey, DiffDocuments, DiffSession, diffSystem, type DiffSystem, nativeDiffsEnabled, OPEN_DIFF_COMMAND, relativeInside, UNDO_TURN_COMMAND } from "./diff";
import { ApprovalSession, registerApprovals } from "./approvals";
import { IMAGE_CAP, requirementsFault } from "../../../desktop/electron/src/ask";
import { devContainersEnabled, INSTALL_COMMAND, offerInstall, placement } from "./container";
import { FAILED, PolicyFilter, isRefusal } from "./policy";
import { applyContext, canonicalPath, collectContext, pathInside, type EditorApi, type IdeContext } from "./context";
import { startContextSocket, type IpcEditorApi } from "./ipc";
import { extensionReleaseVersion, sessionCompatibility, versionCheckEnabled } from "./session";
import { fillText, stringsFor } from "./strings";
import { MEDIA_DIR, PRELOAD_FILE, SCRIPT_FILE, STYLE_FILE, webviewHtml } from "./webview";

export const VIEW_ID = "ragon.panel";
export const OPEN_TAB_COMMAND = "ragon.openInTab";
const ADD_FILE_COMMAND = "ragon.addFileToThread";
const ADD_SELECTION_COMMAND = "ragon.addSelection";
export const TAB_VIEW_TYPE = "ragon.tab";
export const ACCOUNT_UPDATED_FRAME = {
  channel: "work://message",
  payload: { method: "account/updated", params: {} },
} as const;

/** Host dependencies injectable by tests; production defaults use the editor API and local filesystem. */
export interface ExtensionOptions {
  env?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
  /** The paths and files native diffs and the guard for unsaved edits read; those of `platform` unless said otherwise. */
  diffSystem?: DiffSystem;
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
  authWatchRetryMs?: number;
  dirExists?: (dir: string) => boolean;
  remoteName?: () => string | undefined;
  composePrompt?: AppServerOptions["composePrompt"];
  airgapped?: (ragon: string, thread: string | null, env: NodeJS.ProcessEnv, cwd: string | null) => Promise<AirgapStatus>;
  airgappedOn?: AppServerOptions["airgappedOn"];
  setAirgappedDefault?: (ragon: string, level: "off" | "on", env: NodeJS.ProcessEnv) => Promise<string>;
  compatibility?: typeof sessionCompatibility;
}

interface WebviewSurface {
  readonly webview: vscode.Webview;
  onDidDispose?(listener: () => unknown): vscode.Disposable;
}

/** How long until a sign-in watch that is not to be had is tried again. */
const AUTH_WATCH_RETRY_MS = 5000;

/** Where the editor keeps the panel's own preferences: its global state, on this machine. */
const PREFS_KEY = "ragon.prefs";

const activeSessions = new Set<vscode.Disposable>();
const waitingSessions = new Set<ApprovalSession>();

/** Shows the diff title bar's Decline while a file change waits for an answer, and Accept where the request takes it. */
function approvalsWaiting(documents: DiffDocuments): void {
  void vscode.commands.executeCommand(
    "setContext", "ragon.approvalPending", [...waitingSessions].some((session) => session.waiting));
  documents.offerAccept();
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const THREAD_ID = /^[A-Za-z0-9-]+$/;
const UNKNOWN_ADVISOR = { state: "unknown", node: null, level: null } as const;

/** This machine's own address; URL has already written every spelling of an IP address in its one short form. */
function localAddress(url: string): boolean {
  const host = new URL(url).hostname.replace(/^\[|\]$/g, "").replace(/\.$/, "");
  return host === "localhost" || host.endsWith(".localhost") || host === "::1"
    || /^127(?:\.\d+){3}$/.test(host) || /^::ffff:7f[0-9a-f]{2}:[0-9a-f]+$/.test(host);
}

const touchesGit = (file: string): boolean =>
  file.split(/[\\/]/).some((part) => /^(?:\.git|git~[0-9]+)[. ]*(?::|$)/i.test(part));

function within(root: string, file: string): boolean {
  const relative = path.relative(root, file);
  return relative !== ".." && !relative.startsWith(".." + path.sep) && !path.isAbsolute(relative);
}

/** The name of `file` below the folder `root` (a real path), whichever spelling of that folder it starts with. */
function nameBelow(root: string, file: string): string | null {
  let name: string | null = null;
  for (let at = file; ; at = path.dirname(at)) {
    try {
      if (path.relative(root, fs.realpathSync.native(at)) === "") name = path.relative(at, file);
    } catch {
      // Nothing of that name.
    }
    if (path.dirname(at) === at) return name;
  }
}

/** What `file` really is, when its name and every link on its way stay in one open workspace and outside Git's folder;
 *  with `below`, only when it is named below that folder. */
function workspaceEntry(file: unknown, folder: boolean, below?: string): string | null {
  if (typeof file !== "string" || !path.isAbsolute(file) || touchesGit(file)) return null;
  const named = path.resolve(file);
  for (const { uri } of vscode.workspace.workspaceFolders ?? []) {
    if (uri.scheme !== "file") continue;
    try {
      const root = canonicalPath(uri.fsPath);
      const name = nameBelow(root, named);
      if (name === null) continue;
      if (below !== undefined && !within(below, named)) {
        const top = nameBelow(root, below);
        if (top === null || !within(path.join(root, top), path.join(root, name))) continue;
      }
      let at = root;
      let target = fs.realpathSync.native(root);
      const stays = name.split(path.sep).every((part) => {
        at = path.join(at, part);
        target = fs.realpathSync.native(at);
        return within(root, target) && !touchesGit(target);
      });
      const info = fs.statSync(target);
      if (stays && (folder ? info.isDirectory() : info.isFile())) return target;
    } catch {
      // Nothing of that name here.
    }
  }
  return null;
}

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
function fill(webview: vscode.Webview, extensionUri: vscode.Uri, install?: { language: string | undefined; command: string }): void {
  const media = vscode.Uri.joinPath(extensionUri, MEDIA_DIR);
  webview.options = { enableScripts: true, localResourceRoots: [media] };
  const script = webview.asWebviewUri(vscode.Uri.joinPath(media, SCRIPT_FILE)).toString();
  const style = webview.asWebviewUri(vscode.Uri.joinPath(media, STYLE_FILE)).toString();
  const preload = webview.asWebviewUri(vscode.Uri.joinPath(media, PRELOAD_FILE)).toString();
  webview.html = webviewHtml(webview.cspSource, script, style, install?.language ?? vscode.env.language, preload, install?.command);
}

function activeWorkspaceFolder(): string | null {
  const active = vscode.window.activeTextEditor?.document.uri;
  const folder = active?.scheme === "file" ? vscode.workspace.getWorkspaceFolder(active)?.uri : undefined;
  return folder?.scheme === "file" && statDirectory(folder.fsPath) ? folder.fsPath : null;
}

function workspaceFolderFor(preferred: string | null = null): string | null {
  const folders = vscode.workspace?.workspaceFolders ?? [];
  if (preferred && folders.some(({ uri }) => uri.scheme === "file" && uri.fsPath === preferred && statDirectory(uri.fsPath))) return preferred;
  const first = folders[0]?.uri;
  return first?.scheme === "file" && statDirectory(first.fsPath) ? first.fsPath : null;
}

/** Attaches one panel or editor-tab window: its `AppServer`, `PolicyFilter`, `AccountGate`, and `watchAuth`. */
function attachSurface(
  surface: WebviewSurface,
  extensionUri: vscode.Uri,
  options: ExtensionOptions,
  documents: DiffDocuments,
  onDisposed?: () => void,
  ownVersion?: string,
  prefs?: vscode.Memento,
): vscode.Disposable & { addEditorContext(kind: "file" | "selection"): void } {
  fill(surface.webview, extensionUri);

  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const locale = options.locale ?? (() => vscode.env?.language || "en");
  const executableSetting =
    options.executableSetting ??
    (() => vscode.workspace?.getConfiguration("ragon").get<string>("executable"));
  const workspaceFolder = options.workspaceFolder ?? (() => activeWorkspaceFolder() ?? workspaceFolderFor());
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

  const advisorRuns = new AbortController();
  let disposed = false;
  let authWatch: {
    home: string;
    dev: bigint;
    ino: bigint;
    birthtimeNs: bigint;
    pin: ReturnType<typeof pinFolder>;
    handle: { close(): void };
  } | null = null;
  /** The watch on the folder above CODEX_HOME, which tells of it being removed or made while nobody asks. */
  let authAbove: { home: string; handle: { close(): void } } | null = null;
  /** A sign-in or sign-out may have gone unseen since the last watch. */
  let authUnseen = false;
  let authRetry: ReturnType<typeof setTimeout> | null = null;

  const post = (payload: unknown): void => {
    if (disposed || typeof surface.webview.postMessage !== "function") return;
    try {
      void Promise.resolve(surface.webview.postMessage(payload)).catch(() => undefined);
    } catch {
      // The webview is already closing.
    }
  };

  /** The version check in flight, if any: a second start joins it, a stop cancels it. */
  let starting: { cancelled: boolean; done: Promise<unknown> } | null = null;

  const resolveBinary = (): Found | null =>
    locateRagon({ setting: executableSetting(), env, platform });

  const filter = new PolicyFilter(undefined, platform);
  const cwd = workspaceFolder();
  /** The open workspace folder a turn runs in: its context is read from that folder and from no other. */
  const contextRoot = (place: unknown): string | null => {
    if (typeof place !== "string" || place === "") return null;
    const [deepest, next] = (vscode.workspace.workspaceFolders ?? [])
      .filter(({ uri }) => pathInside(place, uri.fsPath))
      .map(({ uri }) => canonicalPath(uri.fsPath))
      .sort((a, b) => b.length - a.length);
    return deepest !== next ? deepest : null;
  };
  /** The folder of the thread on screen, as the panel last named it. */
  let shownFolder = cwd;
  const editorContext = (root: string) => collectContext(vscode as unknown as EditorApi, root);
  /** The folder the attached file and selection were added for. */
  let attachedRoot: string | null = null;
  let attachedFile: { name: string; path: string } | null = null;
  let attachedSelection: { snapshot: IdeContext; path: string } | null = null;
  let contextRevision = 0;
  const changedContext = (enable = false) => post({ channel: "work://editor-context", payload: { enable } });
  const contextSubscriptions = [
    vscode.window.onDidChangeActiveTextEditor?.(() => changedContext()),
    vscode.window.onDidChangeTextEditorSelection?.(() => changedContext()),
    vscode.window.tabGroups.onDidChangeTabs(() => changedContext()),
  ];
  const pendingFile = (root: string) => attachedRoot === root && attachedFile && pathInside(attachedFile.path, root) ? attachedFile : null;
  const panelContext = (root: string) => attachedRoot === root && attachedSelection && pathInside(attachedSelection.path, root)
    ? attachedSelection.snapshot : editorContext(root);
  const system = options.diffSystem ?? diffSystem(platform);
  const diffSessions = new Map<string, DiffSession>();
  const diffRoots = () => (vscode.workspace.workspaceFolders ?? [])
    .filter(({ uri }) => uri.scheme === "file")
    .map(({ uri }) => uri.fsPath);
  const updateDiffSessions = () => {
    const roots = new Map(diffRoots().map((root) => [diffPathKey(root), root]));
    for (const [key, session] of diffSessions) {
      if (roots.has(key)) continue;
      documents.sessions.delete(session);
      session.reset();
      diffSessions.delete(key);
    }
    for (const [key, root] of roots) {
      if (diffSessions.has(key)) continue;
      const session = new DiffSession(
        root,
        () => diffRoots().some((candidate) => diffPathKey(candidate) === key),
        (thread) => {
          const place = filter.placeOf(thread);
          if (!place) return null;
          // Nested workspace folders own their own turns. The place can carry the editor's spelling of a folder or its real path.
          const owner = diffRoots().flatMap((candidate) => [candidate, canonicalRoot(system, candidate)].flatMap((spelling) => {
            const below = spelling === null ? null : relativeInside(system, spelling, place);
            return below === null ? [] : [{ candidate, depth: below.length }];
          })).sort((a, b) => a.depth - b.depth)[0];
          return owner && diffPathKey(owner.candidate) === key ? place : null;
        },
        documents,
        system,
      );
      session.approvals = approvals;
      documents.sessions.add(session);
      diffSessions.set(key, session);
    }
  };
  // The approval session checks the whole request, its progress and unsaved edits with or without native diffs.
  const approvals = new ApprovalSession(
    (thread) => filter.placeOf(thread), (message) => server.send(message), documents.nativeDiffs ? documents : null, locale,
    documents.nativeDiffs ? () => approvalsWaiting(documents) : undefined, system,
  );
  if (documents.nativeDiffs) waitingSessions.add(approvals);
  updateDiffSessions();
  const restartPolicy = options.restart === undefined ? DEFAULT_RESTART : options.restart;
  let restartTimer: ReturnType<typeof setTimeout> | null = null;
  let restartAttempts = 0;
  let startedAt: number | null = null;

  function cancelRestart(): void {
    if (restartTimer !== null) clearTimeout(restartTimer);
    restartTimer = null;
  }

  function stopServer(): void {
    cancelRestart();
    startedAt = null;
    restartAttempts = 0;
    server.stop();
  }

  const server = new AppServer(
    {
      message: (payload) => {
        ensureAuthWatch();
        updateDiffSessions();
        for (const session of diffSessions.values()) session.receive(payload);
        approvals.receive(payload);
        post({ channel: "work://message", payload });
      },
      protocolError: (line) => post({ channel: "work://protocol-error", payload: line }),
      stderr: (line) => {
        ensureAuthWatch();
        post({ channel: "work://stderr", payload: line });
      },
      replaced: () => {
        for (const session of diffSessions.values()) session.reset();
        approvals.reset();
      },
      exit: (code) => {
        for (const session of diffSessions.values()) session.reset();
        approvals.reset();
        post({ channel: "work://exit", payload: code });
        if (startedAt === null || !restartPolicy) return;
        if (Date.now() - startedAt >= (restartPolicy.stableMs ?? 30_000)) restartAttempts = 0;
        startedAt = null;
        if (restartAttempts >= restartPolicy.max) return;
        // Let the panel reconnect through work/start, which finds and checks the executable again.
        restartTimer = setTimeout(() => {
          restartTimer = null;
          post({ channel: "work://restart", payload: null });
        }, restartDelay(restartPolicy, ++restartAttempts));
      },
    },
    {
      env,
      cwd: cwd ?? undefined,
      restart: null,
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
      stopServer,
      refresh: () => post({ channel: ACCOUNT_UPDATED_FRAME.channel, payload: { method: "account/updated", params: {} } }),
      restart: () => post({ channel: "work://restart", payload: null }),
    },
    filter,
  );

  /**
   * The folder is there and no watch is: other programs can hold every one the system gives a user. Nothing else
   * would try again while nobody touches the panel, so a sign-out elsewhere would stay unseen.
   */
  function retryAuthWatch(): void {
    authUnseen = true;
    authRetry ??= setTimeout(() => {
      authRetry = null;
      ensureAuthWatch();
    }, options.authWatchRetryMs ?? AUTH_WATCH_RETRY_MS);
  }

  function closeAuthWatch(): void {
    if (!authWatch) return;
    authWatch.handle.close();
    authWatch.pin.close();
    authWatch = null;
  }

  function ensureAuthWatch(): void {
    if (disposed) return;
    const home = codexHome(env, platform);
    if (home && authAbove?.home !== home) {
      authAbove?.handle.close();
      const handle = watchAbove(home, () => ensureAuthWatch(), () => (authAbove = null));
      authAbove = handle && { home, handle };
    }
    const dir = home ? directoryIdentity(home) : null;
    if (
      authWatch &&
      dir &&
      authWatch.home === home &&
      authWatch.dev === dir.dev &&
      authWatch.ino === dir.ino &&
      authWatch.birthtimeNs === dir.birthtimeNs &&
      !authWatch.pin.gone()
    ) {
      return;
    }
    if (authWatch) {
      closeAuthWatch();
      // What was written between the old folder's end and the next watch was seen by none.
      authUnseen = true;
    }
    if (!home || !dir) return;
    let attached = false;
    let lost = false;
    const pin = pinFolder(home);
    const handle = gate.watchAuth(
      home,
      (folder, listener) => {
        const inner = watchImpl(folder, listener, () => {
          lost = true;
          if (disposed || !authWatch || authWatch.handle !== handle) return;
          closeAuthWatch();
          retryAuthWatch();
        });
        attached = true;
        return inner;
      },
      options.authSettleMs,
    );
    if (!attached || lost) {
      handle.close();
      pin.close();
      retryAuthWatch();
      return;
    }
    authWatch = { home, dev: dir.dev, ino: dir.ino, birthtimeNs: dir.birthtimeNs, pin, handle };
    if (authUnseen) {
      authUnseen = false;
      void gate.authChanged();
    }
  }

  function startServer(found: Found): ReturnType<AppServer["start"]> {
    const started = server.start(found);
    if (disposed) {
      server.stop();
      throw new Error("the panel is closed");
    }
    if (started.started) startedAt = Date.now();
    ensureAuthWatch();
    return started;
  }

  /** `work/start` with `[features] ide_version_check` on: no child until the executable's version passes (IE-5). */
  async function checkedStart(found: Found, attempt: { cancelled: boolean }): Promise<unknown> {
    const result = await (options.compatibility ?? sessionCompatibility)(found.path, env, ownVersion);
    if (disposed) throw new Error("the panel is closed");
    if (attempt.cancelled) throw new Error("The session start was cancelled.");
    if (result.level === "refuse") throw new Error(result.message);
    const started = startServer(found);
    if (result.level === "warn" && started.started) void vscode.window.showWarningMessage(result.message);
    return started;
  }

  const runAdvisor: AdviseRunner = async (ragon, args, { cwd, thread }, timeout) => {
    try {
      const invocation = command(ragon, args, platform);
      const childEnv = { ...env };
      delete childEnv.CODEX_THREAD_ID;
      if (thread !== null) childEnv.CODEX_THREAD_ID = thread;
      return await new Promise((resolve) => execTimed(invocation.file, invocation.args, {
        shell: invocation.shell, cwd: cwd ?? undefined, env: childEnv, timeout,
        signal: advisorRuns.signal, windowsHide: true, maxBuffer: 4 << 20,
        look: "The advisor may have been asked; its answer did not arrive.",
      }, (error, stdout, stderr) => resolve({
        stdout, stderr: resultLost(error, stderr) ?? stderr,
        status: !error ? 0 : typeof error.code === "number" ? error.code : null,
        timedOut: error?.killed === true,
      })));
    } catch (error) {
      return { stdout: "", stderr: error instanceof Error ? error.message : "", status: null, timedOut: false };
    }
  };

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
          cancelRestart();
          const setting = executableSetting();
          const found = locateRagon({ setting, env, platform });
          if (!found) throw new Error(notInstalled(setting, platform, locale()).message);
          if (!versionCheckEnabled(env)) return startServer(found);
          if (starting) return starting.done;
          const attempt = { cancelled: false, done: Promise.resolve<unknown>(undefined) };
          starting = attempt;
          attempt.done = checkedStart(found, attempt).finally(() => {
            if (starting === attempt) starting = null;
          });
          return attempt.done;
        }
        case "work/stop":
          if (starting) starting.cancelled = true;
          starting = null;
          stopServer();
          return null;
        case "work/target":
          ensureAuthWatch();
          return { cwd: workspaceFolder(), thread: null };
        case "prefs/read":
          return prefs?.get(PREFS_KEY) ?? {};
        case "prefs/write": {
          if (!isRecord(message.values)) throw new Error("prefs/write carries the changed values");
          const next = { ...prefs?.get<Record<string, unknown>>(PREFS_KEY), ...message.values };
          await prefs?.update(PREFS_KEY, next);
          return next;
        }
        case "work/attach": {
          const home = codexHome(env, platform);
          const strings = stringsFor(locale());
          if (!home || message.kind !== "image" || typeof message.name !== "string" || typeof message.data !== "string") {
            throw new Error(strings.attachNeedsImage);
          }
          const tooLong = message.data.length > Math.ceil(IMAGE_CAP / 3) * 4;
          const bytes = tooLong ? 0 : Buffer.from(message.data, "base64").length;
          if (tooLong || bytes > IMAGE_CAP) {
            throw new Error(fillText(strings.attachTooLarge, { limit: String(IMAGE_CAP >> 20) }));
          }
          if (bytes === 0) throw new Error(strings.attachEmpty);
          return writeWorkAttachment(home, { kind: "image", name: message.name, data: message.data });
        }
        case "work/advisor-status":
        case "work/advise": {
          const status = message.type === "work/advisor-status";
          const strings = stringsFor(locale());
          const refused = (reason: string) => (status ? UNKNOWN_ADVISOR : { ok: false, reason });
          const thread = message.thread ?? null;
          const requested = message.cwd === null ? workspaceFolder() : message.cwd;
          const question = status ? "" : message.question;
          const wrong = thread !== null && (typeof thread !== "string" || !THREAD_ID.test(thread)) ? "thread"
            : requested !== null && typeof requested !== "string" ? "cwd"
              : typeof question !== "string" ? "question" : null;
          if (wrong) return refused(fillText(strings.requestField, { field: wrong }));
          const found = resolveBinary();
          const folder = workspaceEntry(requested, true);
          if (!found || !folder) return refused(strings.advisorNeedsFolder);
          const chat = { cwd: folder, thread: thread as string | null };
          if (status) return advisorStatus(found.path, chat, runAdvisor);
          if (!(question as string).trim()) return refused(strings.advisorNeedsQuestion);
          return advise(found.path, question as string, chat, undefined, runAdvisor);
        }
        case "open/url": {
          const strings = stringsFor(locale());
          const url = webUrl(message.url);
          if (!url || ((options.remoteName ?? (() => vscode.env.remoteName))() && localAddress(url))) {
            throw new Error(strings.linkNotWeb);
          }
          const found = resolveBinary();
          const thread = message.thread ?? null;
          if (thread !== null && (typeof thread !== "string" || !THREAD_ID.test(thread))) throw new Error(strings.linkThread);
          const folder = workspaceFolder();
          if (!found || (folder && !workspaceEntry(folder, true))) throw new Error(strings.linkLevelUnread);
          const levels = await Promise.all([null, ...(folder ? [folder] : [])]
            .map((place) => checkAirgapped(found.path, thread, env, place)));
          if (levels.some(countsAsAirgapOn) || disposed) throw new Error(strings.linkAirgapped);
          if (!await vscode.env.openExternal(vscode.Uri.parse(url))) throw new Error(strings.linkNotOpened);
          return url;
        }
        case "editor/open": {
          const { root, path: requested, line } = message;
          const strings = stringsFor(locale());
          if (typeof root !== "string" || !path.isAbsolute(root) || typeof requested !== "string" || touchesGit(requested)) {
            throw new Error(strings.chooseFile);
          }
          if (line !== undefined && line !== null && typeof line !== "number") {
            throw new Error(fillText(strings.requestField, { field: "line" }));
          }
          const file = workspaceEntry(path.resolve(root, requested), false, root);
          if (!file) throw new Error(strings.chooseFile);
          const selection = typeof line === "number" && Number.isSafeInteger(line) && line >= 1
            ? new vscode.Range(line - 1, 0, line - 1, 0) : undefined;
          await vscode.commands.executeCommand("vscode.open", vscode.Uri.file(file), selection ? { selection } : undefined);
          return null;
        }
        case "open/editor": {
          const folder = workspaceEntry(message.dir, true);
          if (!folder) throw new Error(stringsFor(locale()).chooseFolder);
          await vscode.commands.executeCommand("revealInExplorer", vscode.Uri.file(folder));
          return null;
        }
        case "work/airgapped": {
          if (message.thread !== undefined && message.thread !== null && typeof message.thread !== "string") {
            throw new Error("thread must be a string or null");
          }
          ensureAuthWatch();
          const setting = executableSetting();
          const found = locateRagon({ setting, env, platform });
          if (!found) return { level: "off", source: notInstalled(setting, platform, locale()).message };
          return checkAirgapped(found.path, typeof message.thread === "string" ? message.thread : null, env, workspaceFolder());
        }
        // The clusters on the network, for "Sign in at another primary": names only, and nothing is chosen by it.
        case "node/list": {
          const setting = executableSetting();
          const found = locateRagon({ setting, env, platform });
          if (!found) throw new Error(notInstalled(setting, platform, locale()).message);
          return listNodes(found.path);
        }
        case "work/airgapped-default": {
          if (message.level !== "off" && message.level !== "on") {
            throw new Error("the level is off or on");
          }
          ensureAuthWatch();
          const setting = executableSetting();
          const found = locateRagon({ setting, env, platform });
          if (!found) throw new Error(notInstalled(setting, platform, locale()).message);
          return updateAirgappedDefault(found.path, message.level, env);
        }
        case "work/editor-context": {
          if (typeof message.used === "number") {
            if (message.used === contextRevision) {
              attachedFile = null;
              attachedSelection = null;
              attachedRoot = null;
              changedContext();
            }
            return null;
          }
          const root = contextRoot(message.cwd);
          if (root !== null) shownFolder = root;
          if (typeof message.text === "string") {
            if (message.enabled !== true || root === null) return { text: message.text, file: null, revision: null };
            return {
              text: applyContext(panelContext(root), message.text),
              file: pendingFile(root),
              revision: attachedRoot === root ? contextRevision : null,
            };
          }
          const snapshot = root === null ? null : panelContext(root);
          const active = snapshot?.activeFile;
          const file = root === null ? null : pendingFile(root);
          if (!active && !snapshot?.openTabs.length && !file) return null;
          return {
            activeFile: active?.descriptor.path ?? null,
            selectionLines: active?.activeSelectionContent ? active.activeSelectionContent.split("\n").length : 0,
            selectionRanges: active?.selections.filter(({ start, end }) => start.line !== end.line || start.character !== end.character).length ?? 0,
            openTabs: snapshot?.openTabs.length ?? 0,
            diagnostics: snapshot?.diagnostics.length ?? 0,
            file: file?.name ?? null,
          };
        }
        case "work/undo-files": {
          const { threadId, turnId } = message;
          if (!disposed && typeof threadId === "string" && typeof turnId === "string") {
            for (const session of diffSessions.values()) {
              const turn = session.undoChoice();
              if (turn?.threadId === threadId && turn.id === turnId) {
                await session.confirmUndo(turn);
                return null;
              }
            }
          }
          throw new Error(documents.strings.nativeUndoUnavailable);
        }
        case "work/send": {
          if (!Object.hasOwn(message, "message") || Object.keys(message).some((key) => key !== "type" && key !== "message")) {
            throw new Error("work/send carries only type and message");
          }
          await approvals.sendChecked(message.message);
          ensureAuthWatch();
          return null;
        }
        default: {
          const label = /^[A-Za-z0-9/_-]{1,64}$/.test(message.type) ? message.type : "that message";
          throw new Error(stringsFor(locale()).unsupportedMessage.replace("{type}", () => label));
        }
      }
    }
    await approvals.sendChecked(message);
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
  const session = {
    addEditorContext(kind: "file" | "selection") {
      const root = contextRoot(shownFolder);
      const current = root === null ? null : editorContext(root);
      const active = current?.activeFile;
      const uri = vscode.window.activeTextEditor?.document.uri;
      if (!current || !active || !uri) return;
      if (kind === "selection" && !active.activeSelectionContent) return;
      if (attachedRoot !== root) {
        attachedFile = null;
        attachedSelection = null;
        attachedRoot = root;
      }
      if (kind === "selection") {
        attachedSelection = { path: uri.fsPath, snapshot: { activeFile: active, openTabs: [], diagnostics: current.diagnostics } };
      } else {
        attachedFile = { name: active.descriptor.label, path: uri.fsPath };
      }
      contextRevision += 1;
      changedContext(true);
    },
    dispose() {
      if (disposed) return;
      disposed = true;
      advisorRuns.abort();
      activeSessions.delete(session);
      onDisposed?.();
      if (authRetry) clearTimeout(authRetry);
      authAbove?.handle.close();
      authAbove = null;
      closeAuthWatch();
      for (const diff of diffSessions.values()) {
        documents.sessions.delete(diff);
        diff.reset();
      }
      diffSessions.clear();
      approvals.reset();
      waitingSessions.delete(approvals);
      stopServer();
      for (const sub of contextSubscriptions) sub?.dispose();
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
  // A requirements file that cannot be read keeps off what it can restrict: said, so nobody wonders.
  const unread = requirementsFault(codexHome(options.env ?? process.env) ?? "", options.platform ?? process.platform);
  if (unread) void vscode.window.showWarningMessage(fillText(stringsFor(options.locale?.() ?? vscode.env?.language).requirementsUnread, unread));
  const documents = new DiffDocuments(options.locale, nativeDiffsEnabled(options.env ?? process.env));
  if (documents.nativeDiffs) {
    const setContext = (enabled: boolean) => vscode.commands.executeCommand("setContext", "ragon.nativeDiffs", enabled);
    void setContext(true);
    context.subscriptions.push(
      ...registerApprovals(documents),
      vscode.commands.registerCommand(OPEN_DIFF_COMMAND, () => documents.open(documents.sessions)),
      vscode.commands.registerCommand(UNDO_TURN_COMMAND, async () => {
        const choices = [...documents.sessions].flatMap((session) => {
          const turn = session.undoChoice();
          return turn ? [{ label: fillText(documents.strings.nativeUndoTurn, { id: turn.id }), session, turn }] : [];
        });
        if (!choices.length) {
          await vscode.window.showInformationMessage(documents.strings.nativeUndoUnavailable);
          return;
        }
        const picked = choices.length === 1 ? choices[0] : await vscode.window.showQuickPick(choices);
        if (!picked) return;
        if (documents.sessions.has(picked.session)) await picked.session.confirmUndo(picked.turn);
      }),
      { dispose() { void setContext(false); } },
    );
  }
  let viewSession: ReturnType<typeof attachSurface> | null = null;
  const tabSessions = new Set<vscode.Disposable>();

  // IE-3: a container with no `ragon` gets the install offer and no session. Looked up again for
  // every surface, so a `ragon` installed since is used without another offer.
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const remoteName = options.remoteName ? options.remoteName() : vscode.env?.remoteName;
  const offering = placement(remoteName) === "container" && devContainersEnabled(codexHome(env), platform);
  const executableSetting =
    options.executableSetting ??
    (() => vscode.workspace?.getConfiguration("ragon").get<string>("executable"));
  const missingInContainer = (): boolean =>
    offering && !(options.findRagon ?? findRagon)({ setting: executableSetting(), env, platform });
  if (missingInContainer()) {
    void offerInstall(
      {
        offer: (message, action) => vscode.window.showInformationMessage(message, action),
        copy: (text) => vscode.env.clipboard.writeText(text),
      },
      stringsFor(options.locale?.() ?? vscode.env?.language).containerNoRagon,
      stringsFor(options.locale?.() ?? vscode.env?.language).copyInstallCommand,
    );
  }
  // The packaged manifest carries the release's version (scripts/package.sh).
  const ownVersion = extensionReleaseVersion(
    context.extensionPath,
    context.extension?.packageJSON?.version as string | undefined,
  );

  function openSurface(surface: WebviewSurface, onDisposed: () => void, preferred: string | null = null): ReturnType<typeof attachSurface> {
    const workspaceFolder = options.workspaceFolder ?? (() => activeWorkspaceFolder() ?? workspaceFolderFor(preferred));
    const connect = () => attachSurface(surface, context.extensionUri, { ...options, workspaceFolder }, documents, onDisposed, ownVersion, context.globalState);
    if (!missingInContainer()) return connect();

    fill(surface.webview, context.extensionUri, { language: options.locale?.() ?? vscode.env?.language, command: INSTALL_COMMAND });
    let session: ReturnType<typeof attachSurface> | undefined;
    const waiting = {
      // The install offer has no chat to attach to; after Try again the chat it opened takes it.
      addEditorContext(kind: "file" | "selection") {
        session?.addEditorContext(kind);
      },
      dispose() {
        if (session) return session.dispose();
        detach();
        onDisposed();
      },
    };
    const close = surface.onDidDispose?.(() => waiting.dispose());
    const retry = surface.webview.onDidReceiveMessage((message: unknown) => {
      if (!isRecord(message) || message.type !== "container/retry" || missingInContainer()) return;
      detach();
      session = connect();
    });
    function detach(): void {
      close?.dispose();
      retry.dispose();
      activeSessions.delete(waiting);
    }
    activeSessions.add(waiting);
    return waiting;
  }

  const provider: vscode.WebviewViewProvider = {
    resolveWebviewView(view) {
      viewSession?.dispose();
      viewSession = openSurface(view, () => {
        viewSession = null;
      });
    },
  };

  const viewRegistration = vscode.window.registerWebviewViewProvider(VIEW_ID, provider, {
    webviewOptions: { retainContextWhenHidden: true },
  });
  const attach = async (kind: "file" | "selection") => {
    if (!viewSession) await vscode.commands.executeCommand(`${VIEW_ID}.focus`);
    viewSession?.addEditorContext(kind);
    await vscode.commands.executeCommand(`${VIEW_ID}.focus`);
  };
  context.subscriptions.push(
    vscode.commands.registerCommand(ADD_FILE_COMMAND, () => attach("file")),
    vscode.commands.registerCommand(ADD_SELECTION_COMMAND, () => attach("selection")),
  );
  const commandRegistration = vscode.commands.registerCommand(OPEN_TAB_COMMAND, () => {
    const preferred = activeWorkspaceFolder();
    const panel = vscode.window.createWebviewPanel(TAB_VIEW_TYPE, stringsFor(options.locale?.() ?? vscode.env?.language).tabTitle, vscode.ViewColumn.Beside, {
      enableScripts: true,
      retainContextWhenHidden: true,
    });
    const tabSession = openSurface(panel, () => {
      tabSessions.delete(tabSession);
    }, preferred);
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
        documents.dispose();
      },
    },
  );
  startContextSocket(context, vscode as unknown as IpcEditorApi);
}

export function deactivate(): void {
  for (const session of [...activeSessions]) session.dispose();
}
