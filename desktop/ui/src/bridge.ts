// The app window's end of the main process (desktop/electron/src/main.ts): one object the
// preload exposes, `window.electronBridge.sendMessageFromView(message)`, and window `MessageEvent`s
// for what the main process sends — the Codex app's shape, so this page could also run in a
// browser against another transport. Nothing else in the UI touches Electron.

import { checkAttachmentSize } from "../../shared/attachment-limits";
import type { QueuedFile, QueuedMessage, ReturnedMessage, SendTurn, Settled } from "../../electron/src/send-queue";
import type { RemoteSessionEvent } from "../../shared/remote-sessions";
import type { SshConnection } from "../../shared/ssh-connection";
import type { PrimaryAnswer, PrimaryChoice, PrimaryLook } from "./primary";
import type { AccountState, AdminSignInAnswer, AdminState, CompanyStartAnswer, FormMode, SignInAnswer } from "./account";
import type {
  CloudCreateInput,
  CloudEnvironment,
  CloudEnvironmentsAnswer,
  CloudTaskRef,
  CloudTaskRow,
  CloudTasksAnswer,
  CloudTaskSnapshot,
  CloudTaskStatus,
} from "../../shared/cloud-tasks";
import {
  mutationPathForOwner,
  type AutomationApplyResult,
  type AutomationDiscardResult,
  type AutomationListResponse,
  type AutomationRun,
  type AutomationRunDiff,
  type AutomationRunsResponse,
  type AutomationView,
} from "./automations";
import { chatRepos, checkoutThreadForCwd, getActiveChatRepoCwd, isChatRepoCwd, type ChatRepoDiff } from "./repos";
import type { RemoteControlClientsListResponse } from "./protocol/v2/RemoteControlClientsListResponse";
import type { RemoteControlPairingStartResponse } from "./protocol/v2/RemoteControlPairingStartResponse";
import type { RemoteControlPairingStatusResponse } from "./protocol/v2/RemoteControlPairingStatusResponse";
import type { RemoteControlStatusReadResponse } from "./protocol/v2/RemoteControlStatusReadResponse";
import type { Transport } from "./rpc";
import type { TerminalSession } from "./terminal";
import type { WindowsState } from "./windows";

export type {
  CloudCreateInput,
  CloudEnvironment,
  CloudEnvironmentsAnswer,
  CloudTaskRef,
  CloudTaskRow,
  CloudTasksAnswer,
  CloudTaskSnapshot,
  CloudTaskStatus,
};

export interface Started {
  served_model: string | null;
  approve_for_me?: boolean;
  /** The node's Slower mode label (older Mac), when the launcher left one. */
  slower_mode?: string | null;
  /** A newer release reported by the selected node, when the desktop notice is enabled. */
  update_version?: string | null;
  started: boolean;
  /** The folder Ask threads' scratch folders live in (`$CODEX_HOME/ask`), when the host knows it. */
  ask_root?: string | null;
  /** The host traces turns on this machine (`[features] telemetry`): it is told how long the page held one. */
  telemetry?: boolean;
}

/**
 * Which host the page runs in: `ragon web` in a browser, the desktop app's window (`app://`), or the
 * editor extension's webview (`ide`, specs/DREAMFERENCE_RAGON_IDE_EXTENSION.md §3.3). Each place that
 * tests the host is listed with its decision in `host-inventory.json`.
 */
export type Host = "web" | "electron" | "ide";

export function host(): Host {
  if (typeof window === "undefined") return "web";
  return window.ragonWindowType === "electron" || window.ragonWindowType === "ide" ? window.ragonWindowType : "web";
}

export interface WorkTarget {
  cwd: string | null;
  thread: string | null;
}

/** What a link names (desktop/electron/src/args.ts). */
/** What the main process asks of the window in front: File's New thread, Open folder and Settings (DESKTOP §16 B20). */
export const WINDOW_COMMANDS = [
  "newChat", "temporaryChat", "openFolder", "closeTab", "settings", "logOut", "shortcuts",
  "toggleSidebar", "bottomPanel", "terminal", "fileTree", "chatTabsToggle", "findInChat", "previousChat", "nextChat",
  "back", "forward", "fontBigger", "fontSmaller", "fontReset", "fullScreen",
] as const;
export type WindowCommand = (typeof WINDOW_COMMANDS)[number];

export interface LinkTarget extends WorkTarget {
  /** `ragon://automations/<run>`: the automation run to show; null for the form of a new one (`scheduled_view`). */
  automationRun?: string | null;
  prompt?: string | null;
  page?: "new" | "settings" | "skills" | "night" | "plugins" | "pets" | "ask" | "quick";
  plugin?: string;
  /** With `page: "ask"`: send the prompt as a new question at once (Quick Entry). */
  send?: boolean;
  /** `ragon://settings/<page>` (DESKTOP §16 B19). */
  settingsPage?: string;
  connection?: { pane: "computer" | "devices" | "ssh"; addAlias?: string };
  /** `ragon://new?originUrl=…`: the remote whose project the new thread starts in. */
  origin?: string;
}

/** Whether a link's folder is an absolute folder that exists (DESKTOP §16 B19); in a browser, not checked. */
export const folderExists = (dir: string) => (host() === "electron" ? send<boolean>({ type: "folder/check", dir }) : Promise.resolve(true));
/** Which of `others` are the folder `dir` is under another name; only the desktop app can ask the disk, elsewhere none is known to be. */
export const sameFolders = (dir: string, others: string[]) => (host() === "electron" ? send<string[]>({ type: "folder/same", dir, others }) : Promise.resolve([]));
/** A project folder's `origin` remote, or null. */
export const originOf = (dir: string) => send<string | null>({ type: "git/origin", dir });

/** The Advisor line's state, and what `/advisor <question>` came to (electron/src/advisor.ts). */
/** Browser use in Work's composer (`BrowserStatus`, desktop/electron/src/api.ts): `switchable` null offers nothing; `chats` have the browser. */
export interface BrowserStatus { switchable: boolean | null; firstRun: unknown; chats: string[] }
export interface AdvisorStatus { state: "on" | "off" | "unknown"; node: string | null; level: "auto" | "verdict" | "off" | null }
export type AdvisorAnswer = { ok: true; text: string } | { ok: false; reason: string };

export interface Airgapped {
  level: "off" | "on";
  source: string;
}

/** A query deep link (`?open=repos`, `?open=repo:<org>/<repo>`, `?open=thread:<id>` with optional `&approval=1`, CHAT_REPOS §12.4 G3). */
export type OpenTarget =
  | { kind: "repos"; approval: boolean }
  | { kind: "repo"; repo: string; approval: boolean }
  | { kind: "thread"; threadId: string; approval: boolean };

function validRepoPart(part: string): boolean {
  return (
    part.length >= 1 &&
    part.length <= 64 &&
    !part.startsWith(".") &&
    !part.startsWith("-") &&
    /^[A-Za-z0-9._-]+$/.test(part)
  );
}

/** Matches `chat_repos.rs`'s `valid_repo_name`: `<org>/<repo>` with two safe components. */
export function validRepoName(name: string): boolean {
  const slash = name.indexOf("/");
  if (slash <= 0 || name.indexOf("/", slash + 1) !== -1) return false;
  return validRepoPart(name.slice(0, slash)) && validRepoPart(name.slice(slash + 1));
}

/** An 8-char lowercase hex chat-repos thread id or a uuid-like app-server thread id (<= 64 chars). */
export function validOpenThreadId(id: string): boolean {
  if (/^[0-9a-f]{8}$/.test(id)) return true;
  return (
    id.length >= 2 &&
    id.length <= 64 &&
    !id.startsWith("-") &&
    !id.endsWith("-") &&
    id.includes("-") &&
    /^[0-9a-fA-F-]+$/.test(id)
  );
}

/** Parses `?open=...` and optional `&approval=1` from a query string; returns `null` for anything else. */
export function parseOpenTarget(search: string): OpenTarget | null {
  const params = new URLSearchParams(search || "");
  const raw = params.get("open");
  if (!raw) return null;
  const approval = params.get("approval") === "1";
  if (raw === "repos") return { kind: "repos", approval };
  if (raw.startsWith("repo:")) {
    const repo = raw.slice(5);
    return validRepoName(repo) ? { kind: "repo", repo, approval } : null;
  }
  if (raw.startsWith("thread:")) {
    const threadId = raw.slice(7);
    return validOpenThreadId(threadId) ? { kind: "thread", threadId, approval } : null;
  }
  return null;
}

/** Reads `?open=...` from `loc.search` and removes `open` and `approval` with `hist.replaceState`. */
export function consumeOpenTarget(
  loc: { pathname: string; search: string; hash?: string } | null = typeof window !== "undefined" ? window.location : null,
  hist: { replaceState(data: unknown, unused: string, url?: string | URL | null): void } | null = typeof window !== "undefined" ? window.history : null,
): OpenTarget | null {
  if (!loc) return null;
  const search = loc.search || "";
  const params = new URLSearchParams(search);
  if (!params.has("open") && !params.has("approval")) return null;
  const parsed = parseOpenTarget(search);
  params.delete("open");
  params.delete("approval");
  const rest = params.toString();
  const hash = loc.hash && !loc.hash.includes("tgWebApp") ? loc.hash : "";
  const nextUrl = loc.pathname + (rest ? `?${rest}` : "") + hash;
  try {
    hist?.replaceState(null, "", nextUrl);
  } catch {
    // Ignore when history is unavailable.
  }
  return parsed;
}

let cachedOpenTarget: OpenTarget | null | undefined;

/** The deep-link target handed over by `bridge.js` after its launch check, or read from `location.search` once the session is ready. */
export function openTarget(): OpenTarget | null {
  if (cachedOpenTarget !== undefined) return cachedOpenTarget;
  if (typeof window !== "undefined" && typeof window.electronBridge?.openTarget === "function") {
    const fromBridge = window.electronBridge.openTarget();
    if (fromBridge) {
      cachedOpenTarget = fromBridge;
      return fromBridge;
    }
  }
  cachedOpenTarget = consumeOpenTarget();
  return cachedOpenTarget;
}

export interface OpenTargetActions {
  openRepos(repo: string | null): void;
  openWorkThread(threadId: string): void;
  setApprovalRequested(requested: boolean): void;
}

/** Routes a validated `OpenTarget` to the page's Repos hook, Work thread view, and G7 approval flag. */
export function applyOpenTarget(target: OpenTarget | null, actions: OpenTargetActions): void {
  if (!target) return;
  if (target.approval) actions.setApprovalRequested(true);
  if (target.kind === "repos") actions.openRepos(null);
  else if (target.kind === "repo") actions.openRepos(target.repo);
  else if (target.kind === "thread") actions.openWorkThread(target.threadId);
}

/** What the preload exposes (desktop/electron/src/preload.ts). */
interface ElectronBridge {
  sendMessageFromView(message: unknown): Promise<unknown>;
  /** Where a dropped file lives on disk; "" when it has no path (older preloads lack it). */
  pathForFile?(file: File): string;
  /** Deep-link target parsed by `bridge.js` after the launch check passed. */
  openTarget?(): OpenTarget | null;
}

declare global {
  interface Window {
    electronBridge?: ElectronBridge;
    ragonWindowType?: string;
  }
}

function send<T>(message: object): Promise<T> {
  const bridge = window.electronBridge;
  if (!bridge) return Promise.reject(new Error("this page is not inside Ragon's desktop app"));
  return bridge.sendMessageFromView(message) as Promise<T>;
}

export const remoteSessions = {
  status: () => send<RemoteControlStatusReadResponse | null>({ type: "remote-sessions", action: "status" }),
  access: (enabled: boolean) => send<RemoteControlStatusReadResponse>({ type: "remote-sessions", action: enabled ? "enable" : "disable" }),
  pair: () => send<RemoteControlPairingStartResponse>({ type: "remote-sessions", action: "pair" }),
  pairStatus: (code: string) => send<RemoteControlPairingStatusResponse>({ type: "remote-sessions", action: "pair-status", code }),
  clients: (environmentId: string, cursor: string | null) => send<RemoteControlClientsListResponse>({ type: "remote-sessions", action: "clients", environmentId, cursor }),
  revoke: (environmentId: string, clientId: string) => send<Record<string, never>>({ type: "remote-sessions", action: "revoke", environmentId, clientId }),
  controllerStatus: () => send<boolean>({ type: "remote-sessions", action: "controller-status" }),
  claim: (code: string) => send<null>({ type: "remote-sessions", action: "claim", code }),
  devices: () => send<{ id: string; name: string }[]>({ type: "remote-sessions", action: "devices" }),
  open: <T>(device: string) => send<T>({ type: "remote-sessions", action: "open", device }),
  resume: <T>(thread: string) => send<T>({ type: "remote-sessions", action: "resume", thread }),
  send: (thread: string, turn: string | null, text: string) => send<unknown>({ type: "remote-sessions", action: "send", thread, turn, text }),
  close: () => send<void>({ type: "remote-sessions", action: "close" }),
};

export function listenRemoteSession(listener: (event: RemoteSessionEvent) => void): () => void {
  const receive = (event: MessageEvent) => {
    if (event.origin === "ragon-desktop" && event.data?.channel === "remote-sessions://event") listener(event.data.payload);
  };
  window.addEventListener("message", receive);
  return () => window.removeEventListener("message", receive);
}

export const adminMessage = (message: { type: string }) =>
  send<{ status: number; body: unknown; retryAfter?: number; lost?: true }>(message);

/** Whether the host said it traces turns; until then, and while it does not, no message says how long it was held. */
let tracing = false;

export const bridgeTransport: Transport = {
  send: (message: object, waitedMs?: number) =>
    send<void>({ type: "work/send", message, ...(tracing && (message as { method?: unknown }).method === "turn/start" ? { waited_ms: waitedMs } : {}) }),
};

export const sshProject = {
  enabled: () => send<boolean>({ type: "ssh-project/enabled" }),
  open: (host: string, cwd: string) => send<string>({ type: "ssh-project/open", host, cwd }),
  close: () => send<void>({ type: "ssh-project/close" }),
  transport: { send: (message: object) => send<void>({ type: "ssh-project/send", message }) },
  listen(message: (payload: unknown) => void, exit: (reason: string) => void): () => void {
    const receive = (event: MessageEvent) => {
      if (event.origin !== "ragon-desktop") return;
      if (event.data?.channel === "ssh-project://message") message(event.data.payload);
      if (event.data?.channel === "ssh-project://exit") exit(String(event.data.payload));
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  },
};

export const startServer = async (): Promise<Started> => {
  const started = await send<Started>({ type: "work/start" });
  tracing = started?.telemetry === true;
  return started;
};
export const stopServer = () => send<void>({ type: "work/stop" });
export interface EditorContextSummary {
  activeFile: string | null;
  selectionLines: number;
  selectionRanges: number;
  openTabs: number;
  diagnostics: number;
  file: string | null;
}

export interface EditorContextInput {
  text: string;
  file: { name: string; path: string } | null;
  revision: number | null;
}

export const undoEditorFiles = (threadId: string, turnId: string) => send<null>({ type: "work/undo-files", threadId, turnId });
export const editorContextSummary = (cwd: string | null) => send<EditorContextSummary | null>({ type: "work/editor-context", cwd });
export const editorContextInput = (cwd: string, text: string) =>
  send<EditorContextInput | null>({ type: "work/editor-context", cwd, text, enabled: true });
export const editorContextUsed = (used: number) => send<null>({ type: "work/editor-context", used });

export const workTarget = () => send<LinkTarget | null>({ type: "work/target" });
export const advisorStatus = (cwd: string | null, thread: string | null) => send<AdvisorStatus>({ type: "work/advisor-status", cwd, thread });
/** Browser use on the server this window talks to: that server's own word, never another's in the same home. */
export const browserStatus = () => send<BrowserStatus>({ type: "work/browser-status" });
export const advise = (question: string, cwd: string | null, thread: string | null) => send<AdvisorAnswer>({ type: "work/advise", question, cwd, thread });
export const airgapped = (thread: string | null) => send<Airgapped>({ type: "work/airgapped", thread });
/** `ragon airgapped default <level>`: the level new threads start at; resolves with what it printed. */
/** The node monitor's chip: its state and the items that are not ok (MONITORING §5.1). */
export interface MonitorChip { state: "ok" | "degraded" | "down" | "off" | "unknown"; lines: string[]; requests?: { running?: number; queue?: number } }
export const monitorStatus = () => send<MonitorChip>({ type: "monitor/status" });

export const airgappedDefault = (level: "off" | "on") => send<string>({ type: "work/airgapped-default", level });
export const contextMenu = (x: number, y: number, editable: boolean, selection: string) =>
  send<void>({ type: "context-menu", x, y, editable, selection });
/** The application menu's names in the title row (TitleRow.tsx); the main process opens that menu there. */
export type AppMenuName = "File" | "Edit" | "View" | "Help";
/** The language of the application menu, which the main process draws; null is English with `desktop_languages` off. */
export const appLanguage = (locale: string | null) => send<void>({ type: "app/language", locale });
export const appMenu = (name: AppMenuName, x: number, y: number) => send<void>({ type: "app/menu", name, x, y });
/** One file in `git status`: index and work-tree letters ("." none, "?" untracked). */
export interface GitFile {
  path: string;
  staged: string;
  unstaged: string;
  submoduleDirty?: true;
  from: string | null;
}

export interface GitStatus {
  root: string;
  branch: string | null;
  head: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  files: GitFile[];
}

export type GitScope = "unstaged" | "staged" | "commit" | "branch" | "uncommitted";

export interface GitCommit {
  sha: string;
  subject: string;
  author: string;
  time: number;
}

export interface Editor {
  id: string;
  name: string;
  command: string;
}

function webRepoThread(folder?: string | null): string | null {
  return checkoutThreadForCwd(folder ?? getActiveChatRepoCwd());
}

/**
 * Window-side git (desktop/electron/src/git.ts) in the desktop app, and `/api/repos/diff` +
 * `/api/repos/state` for a `chat-repos` thread in `ragon web` (CHAT_REPOS §10 G6); an ordinary
 * browser thread shows only the review pane's Last turn scope from the server.
 */
export const git = {
  // Without a folder named this answers for the window: the desktop app only, as every caller that
  // gates Electron-only pieces on it expects. A `chat-repos` folder is git in the web host too.
  available: (cwd?: string | null) => host() === "electron" || isChatRepoCwd(cwd),
  repos: (cwd: string) => {
    if (host() === "electron") return send<string[]>({ type: "git/repos", cwd });
    return Promise.resolve(isChatRepoCwd(cwd) ? [cwd] : []);
  },
  /** The repository `cwd` is in and the folder's place in it ("" at its top), or null when it is in none. */
  enclosing: (cwd: string): Promise<{ root: string; inside: string } | null> => {
    if (host() === "electron") return send<{ root: string; inside: string } | null>({ type: "git/enclosing", cwd });
    return Promise.resolve(isChatRepoCwd(cwd) ? { root: cwd, inside: "" } : null);
  },
  /** Why git cannot run on this machine (a Mac without the Command Line Tools), or null. */
  missing: () => (host() === "electron" ? send<string | null>({ type: "git/missing" }) : Promise.resolve(null)),
  status: async (root: string): Promise<GitStatus> => {
    if (host() === "electron") return send<GitStatus>({ type: "git/status", root });
    const thread = webRepoThread(root);
    if (!thread) throw new Error("This folder is not a checked-out repository.");
    const state = await chatRepos().state(thread);
    return {
      root,
      branch: state.branch,
      head: null,
      upstream: state.base ? `origin/${state.base}` : null,
      ahead: state.ahead,
      behind: state.behind,
      files: (state.uncommitted ?? []).map((entry) => ({
        path: entry.path,
        staged: ".",
        unstaged: "M",
        from: null,
      })),
    };
  },
  diff: async (root: string, scope: GitScope, commit: string | null = null): Promise<ChatRepoDiff & { scope: GitScope; against: string | null; omittedUntracked?: number }> => {
    if (host() === "electron") return send<{ scope: GitScope; diff: string; against: string | null; omittedUntracked?: number }>({ type: "git/diff", root, scope, commit });
    const thread = webRepoThread(root);
    if (!thread) throw new Error("This folder is not a checked-out repository.");
    const repoScope: "uncommitted" | "branch" = scope === "branch" ? "branch" : "uncommitted";
    // The branch scope is against the checkout's own base, as the server diffs it.
    const [answer, against] = await Promise.all([
      chatRepos().diff(thread, repoScope),
      repoScope === "branch" ? chatRepos().state(thread).then((state) => state.base || null) : null,
    ]);
    return { scope, ...answer, against };
  },
  log: async (root: string): Promise<GitCommit[]> => {
    if (host() === "electron") return send<GitCommit[]>({ type: "git/log", root });
    const thread = webRepoThread(root);
    if (!thread) return [];
    const entries = await chatRepos().log(thread);
    return entries.map((entry) => ({ sha: entry.id, subject: entry.subject, author: entry.author, time: entry.time }));
  },
  /** The lines the repository's tracked files changed against HEAD (DESKTOP §16 B32). */
  changes: async (root: string): Promise<{ added: number; removed: number }> => {
    if (host() === "electron") return send<{ added: number; removed: number }>({ type: "git/changes", root });
    const thread = webRepoThread(root);
    if (!thread) return { added: 0, removed: 0 };
    const state = await chatRepos().state(thread);
    return (state.uncommitted ?? []).reduce(
      (acc, file) => ({ added: acc.added + file.added, removed: acc.removed + file.removed }),
      { added: 0, removed: 0 },
    );
  },
  stage: (root: string, paths: string[]) => send<void>({ type: "git/stage", root, paths }),
  unstage: (root: string, paths: string[]) => send<void>({ type: "git/unstage", root, paths }),
  discard: (root: string, paths: string[], expectedDiff: string) => send<void>({ type: "git/discard", root, paths, expectedDiff }),
  apply: (root: string, patch: string, options: { cached?: boolean; reverse?: boolean; index?: boolean; zeroContext?: boolean; checkIndex?: boolean; since?: number | null; expectedDiff?: string; thread?: string }) => send<void>({ type: "git/apply", root, patch, ...options }),
  commit: (root: string, message: string, all: boolean) => send<string>({ type: "git/commit", root, message, all }),
  push: (root: string, force: boolean, thread: string | null) => send<string>({ type: "git/push", root, force, thread }),
  pullRequest: (root: string, thread: string | null) => send<string>({ type: "git/pull-request", root, thread }),
};

export interface ManagedWorktree {
  root: string;
  cwd: string;
  sourceRoot: string;
  sourceCwd: string;
  headSha: string;
  branch: string | null;
  included?: string[];
  owner?: string | null;
  modified?: number;
  permanent?: boolean;
  incomplete?: boolean;
}

export type CutOffStart = import("../../electron/src/worktree-start").CutOffStart;

/** Managed worktrees and hand-off (desktop/electron/src/worktree.ts); `root` is the configured worktree root, null for the default. */
export const worktrees = {
  create: (sourceCwd: string, base: string | null, withChanges: boolean, root: string | null, permanent = false, start = false, setup?: string) => send<ManagedWorktree>({ type: "worktree/create", sourceCwd, base, withChanges, root, ...(permanent ? { permanent } : {}), ...(start ? { start, setup } : {}) }),
  bind: (checkout: string, thread: string, gone?: string) => send<void>({ type: "worktree/bind", checkout, thread, ...(gone ? { gone } : {}) }),
  /** The checkouts of new chats whose start was cut off before the link was saved (desktop/electron/src/worktree-start.ts). */
  starts: (root: string | null) => send<CutOffStart[] | null>({ type: "worktree/starts", root }),
  start: (operation: "resume" | "linked" | "left", checkout: string) => send<void>({ type: "worktree/start", operation, checkout }),
  list: (sourceCwd: string, root: string | null) => send<ManagedWorktree[]>({ type: "worktree/list", sourceCwd, root }),
  cleanup: (request: import("../../electron/src/worktree-cleanup").CleanupRequest) =>
    send<import("../../electron/src/worktree-cleanup").CleanupResult>({ type: "worktree/cleanup", ...request }),
  removalIgnored: (sourceCwd: string, checkout: string, root: string | null) =>
    send<number>({ type: "worktree/remove", sourceCwd, checkout, root, snapshot: null, preview: true }),
  remove: (sourceCwd: string, checkout: string, root: string | null, snapshot: string | null, confirmedIgnored?: number, leaving?: string) =>
    send<string | null>({ type: "worktree/remove", sourceCwd, checkout, root, snapshot,
      ...(confirmedIgnored === undefined ? {} : { confirmedIgnored }), ...(leaving === undefined ? {} : { leaving }) }),
  restore: (sourceCwd: string, snapshot: string, root: string | null) => send<ManagedWorktree>({ type: "worktree/restore", sourceCwd, snapshot, root }),
  branch: (checkout: string, name: string) => send<string>({ type: "worktree/branch", checkout, name }),
  reserve: (operation: "move" | "use", thread: string | null, roots: string[], reservation?: string) =>
    send<string | null>({ type: "worktree/reservation", operation, thread, roots, ...(reservation ? { reservation } : {}) }),
  release: (reservation: string) => send<void>({ type: "worktree/reservation", operation: "release", reservation }),
  handOff: (direction: "toLocal" | "toWorktree", worktree: string | null, local: string, root: string | null, thread: string, reservation?: string) =>
    send<{ link: import("./prefs").WorktreeLink }>({ type: "worktree/handoff", direction, worktree, local, root, thread, ...(reservation ? { reservation } : {}) }),
  branches: (root: string) => send<{ current: string | null; branches: string[] }>({ type: "git/branches", root }),
};

export interface CutOffHandoff { id: string; text: string }

export const chatHandoff = {
  enabled: () => send<boolean>({ type: "handoff/enabled" }).catch(() => false),
  /** What to say about handoffs the app did not finish because it was closed; each is told until it is dismissed. */
  interrupted: () => send<CutOffHandoff[] | null>({ type: "handoff/interrupted" }),
  dismiss: (id: string) => send<void>({ type: "handoff/dismiss", id }),
  send: (thread: string, cwd: string) => send<{ archived: boolean } | null>({ type: "handoff/send", thread, cwd }),
  receive: () => send<string | null>({ type: "handoff/receive" }),
};

export interface EnvironmentAction {
  sourceIndex?: number;
  name: string;
  icon: string;
  script: string;
}

export interface LocalEnvironment {
  file: string;
  folder: string;
  name: string;
  setup: string;
  actions: EnvironmentAction[];
}

/** A project's local environments, read from .codex/ and .ragon/; written to .ragon/ only. */
export const localEnvironments = (project: string) => send<{ found: LocalEnvironment[]; problems: string[] }>({ type: "env/list", project });
export type EnvironmentEdit = Pick<LocalEnvironment, "name" | "setup" | "actions"> & { file?: string };
export const writeEnvironment = (project: string, environment: EnvironmentEdit) =>
  send<string>({ type: "env/write", project, environment });

/**
 * Runs a project environment's setup or action in the bottom panel, in `cwd` (the project or one of
 * its worktrees); the main process reads the script from the project. Output arrives as task events.
 */
export const runTask = (project: string, file: string, action: number | "setup", cwd: string, thread: string | null, startCheckout?: string) =>
  send<string>({ type: "task/run", project, file, action, cwd, thread, ...(startCheckout ? { startCheckout } : {}) });
export const stopTask = (id: string) => send<null>({ type: "task/stop", id });
export const openTerminal = (dir: string) => send<null>({ type: "open/terminal", dir });
export const openFolder = (dir: string) => send<null>({ type: "open/folder", dir });

/**
 * Opens a document the local file index cited (`docs:documents/42`): in the app with the system's
 * handler, through the main process, which asks `ragon docs locate` for the file inside its
 * collection; in a browser from `ragon web`'s `/docs/` route, in a new tab (a PDF at its page).
 */
export function openDocument(doc: string, page: number | null): Promise<null> {
  if (!/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}\/\d{1,18}$/.test(doc)) return Promise.reject(new Error("not a document"));
  if (host() === "electron") return send<null>({ type: "docs/open", doc });
  if (host() === "ide") return Promise.reject(new Error("The local file index is not in the editor."));
  window.open(`/docs/${doc}${page === null ? "" : `#page=${page}`}`, "_blank", "noopener");
  return Promise.resolve(null);
}
/**
 * Opens a web address from an answer, once the user said so (LinkDialog.tsx): in the app in the
 * system's browser through the main process, which refuses at `/airgapped on`; in a browser on
 * `ragon web` in a new tab, with no opener and no referrer.
 */
export function openWebLink(url: string, thread: string | null): Promise<unknown> {
  if (host() !== "web") return send<string>({ type: "open/url", url, thread });
  window.open(url, "_blank", "noopener,noreferrer");
  return Promise.resolve(null);
}
export const openEditorAt = (dir: string, editor: string | null) => send<null>({ type: "open/editor", dir, editor });

export interface TaskEvent {
  id: string;
  kind: "started" | "output" | "exit";
  label?: string;
  cwd?: string;
  data?: string;
  code?: number | null;
}

export const listEditors = () => send<Editor[]>({ type: "editors/list" });
/** Opens a file of `root` in `editor` (null: the system's choice), at `line` when given. */
/** Shows a file in the system's file manager (DESKTOP §16 B14); the app only. */
export const revealFile = (path: string) => send<null>({ type: "open/reveal", path });

/** Opens the agent's config.toml in the system's editor for it (Settings › Configuration); the app only. */
export const openConfig = () => send<null>({ type: "config/open" });

export const openInEditor = (root: string, path: string, line: number | null, editor: string | null) =>
  send<null>({ type: "editor/open", root, path, line, editor });

/** A file's size in bytes, asked of the app before a file tab reads it whole; null in a browser or for no such file. */
export async function fileSize(path: string): Promise<number | null> {
  if (host() !== "electron") return null;
  return send<number | null>({ type: "file/size", path });
}

export function fileEditable(path: string): Promise<boolean> {
  return host() === "electron" ? send<boolean>({ type: "file/editable", path }) : Promise.resolve(false);
}

export const saveFileEdit = (path: string, expected: string, text: string) =>
  send<{ saved: true } | { saved: false; current: string }>({ type: "file/save-edit", path, expected, text });

/** The window's own preferences (desktop/electron/src/prefs.ts), whole. */
export const readPrefs = () => send<Record<string, unknown>>({ type: "prefs/read" });
/** Writes some preferences; resolves with all of them. */
export const writePrefs = (values: Record<string, unknown>, previousLinks?: Record<string, unknown>) =>
  send<Record<string, unknown>>({ type: "prefs/write", values, ...(previousLinks ? { previousLinks } : {}) });
/** Quick Entry's shortcut as the main process holds it (DESKTOP_PARITY_CLAUDE §4.2); the desktop app's only. */
export interface QuickStatus {
  on: boolean;
  shortcut: string;
  registered: boolean;
  problem: string | null;
  /** Which of Ragon's own reasons `problem` is; null for an error of the system's own. */
  code: "keys" | "wayland" | "taken" | null;
}
export const quickStatus = () => send<QuickStatus>({ type: "quick/status" });

/** A dropped file's path on disk, in the app; null in a browser, which never learns one. */
export function pathForFile(file: File): string | null {
  const path = window.electronBridge?.pathForFile?.(file) ?? "";
  return path ? path : null;
}

export const windowControl = (action: "minimize" | "maximize" | "close") => send<void>({ type: `window/${action}` });
/** F11: the app's window full screen; in a browser, the page. */
export async function toggleFullScreen(): Promise<void> {
  if (host() === "electron") return send<void>({ type: "window/fullscreen" });
  if (document.fullscreenElement) await document.exitFullscreen();
  else await document.documentElement.requestFullscreen();
}
/** Ctrl+Q: quits the app (a browser tab is the browser's to close). */
export const quitApp = () => (host() === "electron" ? send<void>({ type: "app/quit" }) : Promise.resolve());
/** Quits and starts the app again: its agent's server resolves the node as it starts (Settings › Node). */
export const relaunchApp = () => send<void>({ type: "app/relaunch" });
/** A thread in a window of its own (the app only); a browser opens the thread in a new tab. */
export async function popOut(thread: string): Promise<void> {
  if (host() === "electron") return send<void>({ type: "window/popout", thread });
  if (host() === "ide") return;
  window.open(`${location.pathname}#work`, "_blank");
}
/** Keeps this window above the others; resolves with whether it now is. */
export const alwaysOnTop = (on: boolean) => send<boolean>({ type: "window/always-on-top", on });

/** One snapshot of a task folder's Undo store (desktop/electron/src/desk-undo.ts, DESK_WORK §7.3). */
export interface DeskUndoRecord {
  id: number;
  created_at: number;
  task_id: string;
  kind: "before_change" | "before_undo";
  task_start?: boolean;
  /** Set on the state an "Undo this change" saved: the snapshot it went back to. */
  stepped_to?: number;
}

/** What the launcher restored, and any notes about files it could not store or restore. */
export interface DeskUndoResult {
  restored: number;
  savedPresent: number | null;
  notes?: string[];
}

/**
 * "Undo this change" and "Undo the whole task" (DESK_WORK §6.2, §6.3): the app's window runs `ragon desk undo`
 * itself, as it runs git; there is no server route, so the web page and the editor have no Undo buttons.
 */
export const deskUndo = {
  available: () => host() === "electron",
  list: (dir: string) => send<DeskUndoRecord[]>({ type: "desk/undo-list", dir }),
  change: (dir: string) => send<DeskUndoResult>({ type: "desk/undo", dir, target: "change" }),
  task: (dir: string) => send<DeskUndoResult>({ type: "desk/undo", dir, target: "task" }),
  back: (dir: string) => send<DeskUndoResult>({ type: "desk/undo", dir, target: "back" }),
};

/**
 * Several windows (the app only; DESKTOP_ELECTRON §13): a new one, what this one shows (the main
 * process gives a thread's composer to one window), taking the composer over, and
 * taking it over.
 */
export const windows = {
  available: () => host() === "electron",
  open: (view: "ask" | "work") => send<void>({ type: "window/new", view }),
  state: () => send<WindowsState>({ type: "window/state" }),
  showing: (view: "ask" | "work", thread: string | null) => send<WindowsState>({ type: "window/showing", view, thread }),
  take: (thread: string) => send<WindowsState>({ type: "window/take", thread }),
  showThread: (thread: string) => send<void>({ type: "window/show-thread", thread }),
};

/** What was sent to a chat and is not answered yet, of all windows (desktop/electron/src/send-queue.ts): the app only. */
export const sendQueue = {
  put: (message: QueuedMessage) => send<SendTurn | null>({ type: "send-queue/put", message }),
  files: (id: string, files: QueuedFile[]) => send<void>({ type: "send-queue/files", id, files }),
  join: (id: string, chat: string) => send<void>({ type: "send-queue/join", id, chat }),
  settle: (id: string, outcome: { error?: string | null }) => send<Settled | null>({ type: "send-queue/settle", id, ...outcome }),
  take: () => send<ReturnedMessage[] | null>({ type: "send-queue/take" }),
  restore: (ids: string[], page: number, done: boolean | null) => send<string[] | null>({ type: "send-queue/restore", ids, page, done }),
};

/** The terminal tabs every window sees (desktop/electron/src/terminal-mirror.ts): the app only. */
export const terminals = {
  available: () => host() === "electron",
  list: () => send<TerminalSession[]>({ type: "terminal/list" }),
  publish: (session: TerminalSession) => send<void>({ type: "terminal/publish", session }),
  forget: (processId: string) => send<void>({ type: "terminal/forget", processId }),
  /** A tab's recent output, base64, kept by the main process from the start. */
  backlog: (processId: string) => send<string>({ type: "terminal/backlog", processId }),
};
/** The user's home folder, where a thread with no project works. */
export const homeFolder = () => send<string>({ type: "app/home" });
export interface Insights {
  sessions: number;
  days: number;
  lifetimeTokens: number;
  peakDay: { day: string; tokens: number } | null;
  currentStreak: number;
  longestStreak: number;
  longestSession: { file: string; minutes: number } | null;
}

/** Settings › Notifications: one notification now. */
export const testNotification = () => send<null>({ type: "notify/test" });
/** Settings › Profile: statistics from this machine's session files (desktop/electron/src/insights.ts). */
export const insights = () => send<Insights | null>({ type: "insights" });
/** Settings › Personalization: `$CODEX_HOME/AGENTS.md`, the instructions every thread on this machine reads. */
export const readPersonal = () => send<{ path: string; text: string; version: string } | null>({ type: "personal/read" });
/** Answers "changed", with nothing saved, when the file is no longer the version that was read. */
export const writePersonal = (text: string, version: string) => send<null | "changed">({ type: "personal/write", text, version });
export interface NightTask {
  id: string;
  repo: string;
  task: string;
  status: string;
  branch: string | null;
  test: string | null;
  on: string | null;
  at: string | null;
  result: unknown;
  /** DESKTOP §16 B40: how many times the runner started it, and when `ragon night apply` brought it into a checkout. */
  attempts?: number | null;
  applied?: string | null;
}

/** A node as Settings › Node lists it (desktop/electron/src/nodes.ts): names, never an address. */
export interface NodeEntry {
  name: string;
  id: string;
  /** What choosing it sends; null when it advertises no name to choose it by. */
  choice: string | null;
  inUse: boolean;
  model: string | null;
  contextTokens: number | null;
  state: string;
  version: string;
  coding: boolean;
  /** Its cluster is another one than the primary's: it is shown, and used only by signing in there instead. */
  otherCluster?: boolean;
  /** Whether it can take a node in: a primary with accounts. */
  takesNodes?: boolean;
}

export interface NodeList {
  thisMachine: "client" | "node" | "configured";
  nodes: NodeEntry[];
  rememberedAway: { name: string; id: string } | null;
  hint: string | null;
}

export type InstallKind = "first" | "join";
/** Whether the first start of a Mac or Windows node asks the installer's question (nodes.ts). */
export interface InstallQuestion { ask: boolean; self: string | null; command: string | null; readId?: string }

/** Settings › Node: `ragon node list --json`, in the main process. */
export const nodes = {
  list: () => send<NodeList>({ type: "node/list" }),
  installQuestion: () => send<InstallQuestion>({ type: "node/install-question" }),
  saveInstallKind: (kind: InstallKind) => send<null>({ type: "node/install-kind", kind }),
};

export const remoteAwakeAvailable = () => send<boolean>({ type: "connections/awake-available" });

export type { SshConnection };
export const sshConnections = {
  list: () => send<SshConnection[] | null>({ type: "ssh/list" }),
  update: (alias: string, choice: "enabled" | "removed" | "listed") => send<void>({ type: "ssh/update", alias, choice }),
};

/** Node-backed cloud execution environments and tasks (desktop/electron/src/cloud-tasks.ts). */
export const cloud = {
  environments: () => send<CloudEnvironmentsAnswer>({ type: "cloud/environments" }),
  /** A page of earlier tasks, newest first; `cursor` is the one the page before answered with. */
  tasks: (cursor: string | null = null) => send<CloudTasksAnswer>({ type: "cloud/tasks", cursor }),
  create: (input: CloudCreateInput) => send<CloudTaskSnapshot>({ type: "cloud/create", ...input }),
  task: (task: CloudTaskRef) => send<CloudTaskSnapshot>({ type: "cloud/task", ...task }),
};

/** Settings › Notifications and Connections: the messenger bridges' or the paired devices' own status lines. */
export const statusText = (kind: "messengers" | "devices") => send<string>({ type: "status/text", kind });

/** The Scheduled view over Night Shift (desktop/electron/src/night.ts). */
/** A repeating Night Shift task (desktop/electron/src/night.ts). */
export interface RepeatingTask {
  id: string;
  repo: string;
  task: string;
  test: string | null;
  cadence: "daily" | "weekly" | "days" | "every" | "monthly";
  weekday: string | null;
  days: string[] | null;
  every: number | null;
  day: number | null;
  lastQueued: string | null;
  lastError: string | null;
}
export const night = {
  list: () => send<{ tasks: NightTask[]; reports: { name: string; modified: number }[] }>({ type: "night/list" }),
  report: (name: string, archived = false) => send<string>({ type: "night/report", name, ...(archived ? { archived } : {}) }),
  add: (repo: string, task: string, test: string | null, options: { on?: string | null; bestOf?: number | null } = {}) =>
    send<string>({ type: "night/add", repo, task, test, on: options.on ?? null, bestOf: options.bestOf ?? null }),
  /** Whether Night Shift runs by itself, and its window (DESKTOP §16 B5). */
  status: () => send<{ timer: "on" | "off" | "unsupported"; window: string | null }>({ type: "night/status" }),
  drop: (repo: string, id: string) => send<string>({ type: "night/drop", repo, id }),
  runNow: () => send<null>({ type: "night/run" }),
  /** Repeating tasks: every night, every week on one day, on chosen weekdays, every N nights or on a day of the month (ragon-admin night every); the main process checks each (cadence.ts). */
  every: (repo: string, task: string, test: string | null, cadence: RepeatingTask["cadence"], on: { weekday?: string; days?: string[]; every?: number; day?: number }) =>
    send<string>({ type: "night/every-add", repo, task, test, cadence, weekday: on.weekday ?? null, days: on.days ?? null, every: on.every ?? null, day: on.day ?? null }),
  repeating: () => send<RepeatingTask[]>({ type: "night/every-list" }),
  dropRepeating: (id: string) => send<string>({ type: "night/every-drop", id }),
  /** A finished task's last message, diff and transcript, and the session it ran as. */
  details: (id: string, archived = false) => send<{ result: string | null; diff: string | null; transcript: string | null; session: string | null }>({ type: "night/details", id, ...(archived ? { archived } : {}) }),
  /** DESKTOP §16 B40: `ragon night apply <id>` in a thread's folder, and the task's block in the newest report naming it. */
  apply: (cwd: string, id: string) => send<string>({ type: "night/apply", cwd, id }),
  note: (id: string) => send<{ report: string; text: string } | null>({ type: "night/note", id }),
  /** DESKTOP §16 B41: runs and reports in `night/archive/` holding every word (the newest with none). */
  archive: (query: string) => send<{ tasks: NightTask[]; reports: { name: string; lines: string[] }[] }>({ type: "night/archive", query }),
};
/** Ctrl+O: the system's folder chooser; resolves with the folder, or null. */
export const chooseFolder = () => send<string | null>({ type: "dialog/open-folder" });
/** Saves a thread's export where the user chooses (desktop app); the path, or null when cancelled. */
export const saveText = (name: string, text: string) => send<string | null>({ type: "dialog/save-text", name, text });

/** A project's knowledge files (desktop app only: `ragon web` has no main process to keep them). */
export interface KnowledgeFile {
  name: string;
  path: string;
  size: number;
}
export const knowledge = {
  available: () => host() === "electron",
  list: (projectId: string) => send<KnowledgeFile[]>({ type: "project/knowledge-list", projectId }),
  add: (projectId: string) => send<KnowledgeFile[]>({ type: "project/knowledge-add", projectId }),
  remove: (projectId: string, name: string) => send<KnowledgeFile[]>({ type: "project/knowledge-remove", projectId, name }),
};

/** A refusal of the project folder calls: `code` tells them apart (`taken`, `not-own`, `too-large` …), the message is the user's. */
export class ProjectFolderError extends Error {
  constructor(message: string, readonly code: string) {
    super(message);
  }
}

/** Posts a file to `ragon web`, with a readable notice if the browser cannot finish sending it. */
async function postFile(url: string, file: Blob, failure = "The upload broke off: the connection to the page was lost."): Promise<Response> {
  try {
    return await fetch(url, { method: "POST", body: file, credentials: "same-origin" });
  } catch {
    throw new Error(failure);
  }
}

async function projectAnswer<T>(response: Response): Promise<T> {
  // An upload that is cut for its slowness is answered with a sentence, not JSON.
  const plain = response.status === 408 ? (await response.text()).trim() : "";
  const body = (plain ? { message: plain } : await response.json().catch(() => ({}))) as { error?: string; message?: string };
  if (!response.ok) throw new ProjectFolderError(body.message || `The node answered ${response.status}.`, body.error || "http");
  return body as T;
}

function base64Of(bytes: ArrayBuffer): string {
  const view = new Uint8Array(bytes);
  let text = "";
  for (let index = 0; index < view.length; index += 0x8000) text += String.fromCharCode(...view.subarray(index, index + 0x8000));
  return btoa(text);
}

async function desktopProjectCall<T>(message: object): Promise<T> {
  const answer = await send<T | { refused: string; code: string }>(message);
  if (answer && typeof answer === "object" && "refused" in answer) throw new ProjectFolderError(answer.refused, answer.code);
  return answer as T;
}

/**
 * A project's own folder and the files added to it (the New project dialog, owner rulings
 * 2026-12-20): made by name on the machine the agent runs on, never by a path the user types. The
 * desktop app's main process makes it on this computer (desktop/electron/src/projectfolders.ts); in a
 * browser `ragon web` makes it on the node that serves the page (ragon-rs/web/src/project_folders.rs).
 */
export const projectFolders = {
  inDesktop: () => host() === "electron",
  /** Makes the folder for a project named `name` and answers its path, the root `project/create` takes. */
  create: async (name: string): Promise<string> => {
    if (projectFolders.inDesktop()) return desktopProjectCall<string>({ type: "project/folder-create", name });
    const response = await fetch("/api/projects/folder", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ name }), credentials: "same-origin" });
    return (await projectAnswer<{ path: string }>(response)).path;
  },
  /** Takes back a folder `create` made, while it is still empty (the project could not be made). */
  remove: async (folder: string): Promise<void> => {
    if (projectFolders.inDesktop()) return void (await desktopProjectCall<boolean>({ type: "project/folder-remove", folder }));
    await projectAnswer(await fetch(`/api/projects/folder?${new URLSearchParams({ folder })}`, { method: "DELETE", credentials: "same-origin" }));
  },
  /** Whether `folder` is a project folder Ragon made for this account (files can be added to it). */
  own: async (folder: string): Promise<boolean> => {
    if (projectFolders.inDesktop()) return desktopProjectCall<boolean>({ type: "project/folder-own", folder });
    return (await projectAnswer<{ own: boolean }>(await fetch(`/api/projects/own?${new URLSearchParams({ folder })}`, { credentials: "same-origin" }))).own;
  },
  /**
   * Writes one file into the project's folder at `path` (relative, `/`-separated); answers the path written. `mayGo` is asked
   * when the file was read and only the write is left; when it throws, nothing is written (#4288).
   */
  write: async (folder: string, path: string, file: Blob, mayGo: () => Promise<void>): Promise<string> => {
    if (projectFolders.inDesktop()) {
      const data = base64Of(await file.arrayBuffer());
      await mayGo();
      return desktopProjectCall<string>({ type: "project/file-write", folder, path, data });
    }
    await mayGo();
    const response = await postFile(`/api/projects/file?${new URLSearchParams({ folder, path })}`, file);
    return (await projectAnswer<{ path: string }>(response)).path;
  },
};

/** One collection of the local file index, as `ragon docs status --json` describes it. */
export interface DocsCollection {
  name: string;
  root: string;
  enabled: boolean;
  default: boolean;
  counts: { documents: number; indexed: number; pending: number; failed: number; duplicates: number; skipped: number; chunks: number; embedded: number; needs_ocr_pages: number; needs_ocr_documents: number };
  last_status: string | null;
  last_run: number | null;
  disk_bytes: number;
}

export interface DocsStatus {
  collections: DocsCollection[];
  runtime_missing: string | null;
}

/**
 * Whether the page offers the forge's Code view (FORGEJO §2.4): in a browser on `ragon web`, when the
 * node has a forge and this device may see it signed in (`control`). The app's window has none yet.
 */
export async function forgeAvailable(): Promise<boolean> {
  if (host() !== "web") return false;
  const response = await fetch("/api/forge", { credentials: "same-origin" });
  if (!response.ok) return false;
  const answer = (await response.json().catch(() => ({}))) as { available?: boolean; control?: boolean };
  return answer.available === true && answer.control === true;
}

async function docsCall<T>(electron: object, method: "GET" | "POST", url: string, body?: object): Promise<T> {
  if (host() === "electron") return send<T>(electron);
  if (host() === "ide") throw new Error("The local file index is not in the editor.");
  const response = await fetch(url, { method, credentials: "same-origin", headers: body ? { "Content-Type": "application/json" } : undefined, body: body ? JSON.stringify(body) : undefined });
  const answer = (await response.json().catch(() => ({}))) as T & { error?: string; said?: string };
  if (!response.ok) throw new Error(answer.error || `the local file index did not answer (${response.status})`);
  return answer;
}

/**
 * Settings › Your documents (specs/DREAMFERENCE_RAGON_LOCAL_INDEX.md §8.3): the collections and
 * their state, adding a folder, removing a collection (its index, never the files) and rebuilding
 * one, all through `ragon docs`: in the app by the main process, in a browser through `ragon web`.
 */
export const docs = {
  status: () => docsCall<DocsStatus>({ type: "docs/status" }, "GET", "/api/docs"),
  add: (folder: string) => docsCall<unknown>({ type: "docs/add", folder }, "POST", "/api/docs/add", { folder }),
  remove: (name: string) => docsCall<unknown>({ type: "docs/remove", name }, "POST", "/api/docs/remove", { name }),
  reindex: (name: string) => docsCall<unknown>({ type: "docs/reindex", name }, "POST", "/api/docs/reindex", { name }),
};

async function automationsCall<T>(method: "GET" | "POST" | "PATCH" | "DELETE", path: string, body?: unknown): Promise<T> {
  if (host() === "electron") return send<T>({ type: "automations/request", method, path, body });
  if (host() === "ide") throw new Error("Scheduled automations are not managed in the editor.");
  const response = await fetch(path, { method, credentials: "same-origin", headers: body !== undefined ? { "Content-Type": "application/json" } : undefined, body: body !== undefined ? JSON.stringify(body) : undefined });
  const answer = (await response.json().catch(() => ({}))) as T & { error?: string };
  if (!response.ok) throw new Error(answer.error || `ragon web refused (${response.status})`);
  return answer;
}

/** Scheduled automations (`automation_update`, specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.1, §5). */
export const automations = {
  request: <T = unknown>(method: "GET" | "POST" | "PATCH" | "DELETE", path: string, body?: unknown) => automationsCall<T>(method, path, body),
  list: () => automationsCall<AutomationListResponse>("GET", "/api/automations"),
  /** Why nothing on this computer would run an automation; null where something does, or where it cannot be told. */
  notRunHere: () => automations.list().then((listed) => listed.not_run_here ?? null, () => null),
  /** `at.machine` answers here; an automation `at.owner` holds is changed over that machine's own route. */
  create: (body: Record<string, unknown>, at: AutomationPlace) =>
    automationsCall<{ automation: AutomationView }>("POST", mutationPathForOwner(at.machine, at.owner), body),
  patch: (id: string, body: Record<string, unknown>, at: AutomationPlace) =>
    automationsCall<{ automation: AutomationView }>("PATCH", mutationPathForOwner(at.machine, at.owner, `/${encodeURIComponent(id)}`), body),
  remove: (id: string, at: AutomationPlace) =>
    automationsCall<{ deleted: string }>("DELETE", mutationPathForOwner(at.machine, at.owner, `/${encodeURIComponent(id)}`)),
  runNow: (id: string, at: AutomationPlace) =>
    automationsCall<{ accepted: boolean; run_id: string }>("POST", mutationPathForOwner(at.machine, at.owner, `/${encodeURIComponent(id)}/run`), {}),
  /** The runs and their actions (`[features] scheduled_view`): `ragon web`'s scheduler alone answers them. */
  runs: (kept?: "inbox") => automationsCall<AutomationRunsResponse>("GET", `/api/automations/runs${kept ? "?archived=false" : ""}`),
  diff: (run: string) => automationsCall<AutomationRunDiff>("GET", `/api/automations/runs/${encodeURIComponent(run)}/diff`),
  mark: (run: string, what: "read" | "archive" | "pin", value: boolean) =>
    automationsCall<{ run: AutomationRun }>("POST", `/api/automations/runs/${encodeURIComponent(run)}/${what}`, { value }),
  apply: (run: string, cwd: string | null) =>
    automationsCall<AutomationApplyResult>("POST", `/api/automations/runs/${encodeURIComponent(run)}/apply`, cwd ? { cwd } : {}),
  discard: (run: string) => automationsCall<AutomationDiscardResult>("POST", `/api/automations/runs/${encodeURIComponent(run)}/discard`, {}),
};

export interface AutomationPlace {
  machine: string | null;
  owner: string | null;
}
/** Settings › Pets: a picture for the pet; null when the dialog was cancelled. */
export const chooseImage = () => send<string | null>({ type: "dialog/open-image" });

export interface Uploaded {
  path: string;
  bytes: number;
}

/** A file's bytes as base64, built in pieces so a large file does not overflow the argument list. */
/**
 * A pasted image for a Work turn (DESKTOP §16 B13): the app's main process writes it under
 * `$CODEX_HOME/attachments/` and answers its path; `ragon web` has no such route, so in a browser it fails.
 */
export const browserWorkAttachmentNotice = "To use this image, open this chat in Desktop Work or attach the image in browser Ask.";

export async function workAttach(file: Blob & { name?: string }, kind: "image" | "file", name: string): Promise<string> {
  if (host() === "web") throw new Error(browserWorkAttachmentNotice);
  checkAttachmentSize(file.size, kind);
  return (await send<{ path: string }>({ type: "work/attach", name, kind, data: await base64(file) })).path;
}

export async function base64(file: Blob): Promise<string> {
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = "";
  for (let start = 0; start < bytes.length; start += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(start, start + 0x8000));
  }
  return btoa(binary);
}

/**
 * An incognito question (DESKTOP_PARITY_CLAUDE §4.3), the desktop app's only: its folder marked when
 * it starts, and deleted, with every file in it, when the question is left.
 */
export const incognito = {
  available: () => host() === "electron",
  mark: (thread: string) => send<null>({ type: "ask/incognito", thread }),
  forget: (thread: string) => send<boolean>({ type: "ask/forget", thread }),
};

/**
 * Earlier questions for the agent (DESKTOP_PARITY_CLAUDE §4.4), the desktop app's only: the copies the
 * main process keeps while Settings › Memories has it on.
 */
/** The memory files (DESKTOP §16 B17): the summary and the index the memory pipeline writes; the app only. */
export interface MemoryFile {
  name: string;
  about: string;
  text: string;
  modified: number;
  cut: boolean;
  /** Names the bytes that were read; a save sends it back. */
  version: string;
}
/**
 * The window's own account (account.ts, AccountGate.tsx): its state from `ragon login status
 * --json`, a sign-in or a first account through the agent's server, a sign-out. The app only: a
 * browser on `ragon web` signs in at the gate's own page. The password goes in the one message the
 * policy names (ragon-rs/web/policy.json `desktopAccount`) and nowhere else.
 */
export const account = {
  available: () => host() !== "web",
  state: () => send<AccountState>({ type: "account/state" }),
  signIn: (mode: FormMode, username: string, password: string) => send<SignInAnswer>({ type: "account/signIn", mode, username, password }),
  replacePassword: (username: string, password: string, newPassword: string) =>
    send<SignInAnswer>({ type: "account/replacePassword", username, password, newPassword }),
  signOut: () => send<{ ok: boolean; message: string | null }>({ type: "account/signOut" }),
  /**
   * Another primary (primary.ts): what it is, and making it this machine's one primary with or without
   * a sign-in there. The host then stops the server, which holds the old sign-in.
   */
  lookPrimary: (choice: string) => send<PrimaryLook>({ type: "account/lookPrimary", choice }),
  usePrimary: (to: PrimaryChoice) => send<PrimaryAnswer>({ type: "account/usePrimary", ...to }),
  signInAt: (to: PrimaryChoice, mode: FormMode, username: string, password: string) =>
    send<PrimaryAnswer>({ type: "account/signInAt", ...to, mode, username, password }),
  replacePasswordAt: (to: PrimaryChoice, username: string, password: string, newPassword: string) =>
    send<PrimaryAnswer>({ type: "account/replacePasswordAt", ...to, username, password, newPassword }),
  /** What Admin lacks to open (its grant is kept in memory only), and the account's password for it. */
  adminState: () => send<AdminState>({ type: "account/adminState" }),
  adminSignIn: (password: string, binding: string) => send<AdminSignInAnswer>({ type: "account/adminSignIn", password, binding }),
  /** The company-account sign-in: the code to compare, with the page already opened in the system browser. */
  companyStart: () => send<CompanyStartAnswer>({ type: "account/companyStart" }),
  companyCancel: () => send<{ ok: boolean }>({ type: "account/companyCancel" }),
};

export const memoryFiles = {
  available: () => host() === "electron",
  list: () => send<MemoryFile[]>({ type: "memories/files" }),
  save: (name: string, text: string, version: string) => send<null | "changed">({ type: "memories/save", name, text, version }),
};

/** A setting an MCP bundle asks for (desktop/electron/src/mcpb.ts `BundleSetting`). */
export interface BundleSetting {
  key: string;
  type: "string" | "number" | "boolean" | "directory" | "file";
  title: string;
  description: string;
  required: boolean;
  sensitive: boolean;
  multiple: boolean;
  default: string | number | boolean | string[] | null;
  min: number | null;
  max: number | null;
}
/** An MCP bundle's manifest as the main process read it (mcpb.ts `BundleSummary`). */
export interface BundleSummary {
  name: string;
  dir: string;
  displayName: string;
  version: string;
  description: string;
  author: string;
  serverType: string;
  command: string;
  args: string[];
  env: Record<string, string>;
  settings: BundleSetting[];
  signed: boolean;
  files: number;
  unpackedBytes: number;
  fetches: string | null;
  refusal: string | null;
  installed: boolean;
}
export interface BundleServer {
  command: string;
  args: string[];
  env?: Record<string, string>;
  cwd: string;
}
export interface InstalledBundle {
  name: string;
  displayName: string;
  version: string;
  author: string;
  dir: string;
}
/** MCP bundles installed from a file (DESKTOP §16 B45): the desktop app unpacks them; a browser cannot. */
export const mcpBundles = {
  available: () => host() === "electron",
  pick: () => send<{ token: string; file: string; summary: BundleSummary } | null>({ type: "mcpb/pick" }),
  install: (token: string, values: Record<string, unknown>, replace: boolean) => send<{ name: string; dir: string; server: BundleServer }>({ type: "mcpb/install", token, values, replace }),
  remove: (name: string) => send<null>({ type: "mcpb/remove", name }),
  list: () => send<InstalledBundle[]>({ type: "mcpb/list" }),
};

export const mcpSignin = {
  enabled: () => mcpBundles.available() ? send<boolean>({ type: "mcp/signin-available" }) : Promise.resolve(false),
  start: (name: string, thread: string | null, cwd: string | null) => send<string>({ type: "mcp/signin-start", name, thread, cwd }),
  open: (name: string, thread: string | null, cwd: string | null) => send<void>({ type: "mcp/signin-open", name, thread, cwd }),
  signOut: (name: string) => send<void>({ type: "mcp/signout", name }),
};

export const recall = {
  available: () => host() === "electron",
  index: () => send<Record<string, number>>({ type: "recall/index" }),
  write: (thread: string, updatedAt: number, markdown: string) => send<null>({ type: "recall/write", thread, updatedAt, markdown }),
  prune: (keep: string[]) => send<number>({ type: "recall/prune", keep }),
};

/**
 * Writes an attachment into an Ask thread's scratch folder, and resolves with where it landed: in
 * a browser through `ragon web`'s `/api/upload` (specs/DREAMFERENCE_RAGON_ASK.md §4.1), in the
 * app through its main process, which applies the same checks (desktop/electron/src/ask.ts).
 */
export async function upload(thread: string, file: Blob & { name?: string }, kind: "image" | "file", name?: string): Promise<Uploaded> {
  const fileName = name ?? file.name ?? "attachment";
  if (host() === "electron") {
    checkAttachmentSize(file.size, kind);
    return send<Uploaded>({ type: "ask/upload", thread, name: fileName, kind, data: await base64(file) });
  }
  if (host() === "ide") throw new Error("Uploads are not in the editor.");
  const query = new URLSearchParams({ thread, name: fileName, kind });
  const response = await postFile(
    `/api/upload?${query.toString()}`, file,
    "The upload could not finish. Check your connection. If the local file changed or could not be read, attach it again and retry.",
  );
  if (!response.ok) throw new Error((await response.text()).trim() || `the upload failed (${response.status})`);
  return (await response.json()) as Uploaded;
}

/**
 * Turns a recording from the microphone into text (specs/DREAMFERENCE_RAGON_ASK.md §7): in a
 * browser through `ragon web`'s `/api/transcribe`, in the app through its main process; both pass it
 * to the speech-to-text service on this machine. The text is for the composer, not sent anywhere.
 */
export async function transcribe(recording: Blob): Promise<string> {
  const mime = recording.type || "audio/webm";
  if (host() === "electron") {
    const answer = await send<{ text: string }>({ type: "voice/transcribe", mime, data: await base64(recording) });
    return answer.text;
  }
  if (host() === "ide") throw new Error("Voice input is not in the editor.");
  const response = await fetch("/api/transcribe", { method: "POST", body: recording, headers: { "Content-Type": mime }, credentials: "same-origin" });
  const answer = (await response.json().catch(() => ({}))) as { text?: string; error?: string };
  if (!response.ok || typeof answer.text !== "string") throw new Error(answer.error || `transcription failed (${response.status})`);
  return answer.text;
}

/** Whether this page can record: a secure context (the app, or `ragon web` on this machine) with a microphone API. Never in the editor (`transcribe`). */
export function canRecord(): boolean {
  if (host() === "ide") return false;
  return typeof window !== "undefined" && window.isSecureContext === true
    && typeof navigator !== "undefined" && typeof navigator.mediaDevices?.getUserMedia === "function"
    && typeof MediaRecorder !== "undefined";
}

export interface BridgeEvents {
  message: (message: unknown) => void;
  stderr: (line: string) => void;
  desktopUpdate?: (version: string) => void;
  protocolError: (line: string) => void;
  exit: (code: number | null) => void;
  /** The server was stopped for a sign-in made in a terminal or another window: this window starts one again. */
  restart?: () => void;
  /** The app asked for Ask or Work (its menu, a second instance, a link). */
  view?: (view: "ask" | "work") => void;
  /** A bottom-panel task's progress. */
  task?: (event: TaskEvent) => void;
  /** A `ragon://` link or a second `ragon app` asked for something (DESKTOP_PARITY §2.20). */
  link?: (target: LinkTarget) => void;
  /** Who holds which thread's composer, whenever it changes (several windows). */
  windows?: (state: WindowsState) => void;
  /** Every terminal tab of the app, whenever the list changes. */
  terminals?: (list: TerminalSession[]) => void;
  /** Another device acted on a thread here (sync, specs/DREAMFERENCE_RAGON_SYNC.md §18.2): "Approved from the phone". */
  syncNotice?: (notice: { text: string; thread: string | null }) => void;
  /** A query deep link (`?open=…`) parsed after the launch check passed (CHAT_REPOS §12.4 G3). */
  openTarget?: (target: OpenTarget) => void;
  /** File's New Thread, Open Folder… and Settings…, for this window. */
  command?: (command: WindowCommand) => void;
}

/** Subscribes to the bridge's events; resolves with a function that unsubscribes them all. */
export async function listenBridge(events: BridgeEvents): Promise<() => void> {
  const onMessage = (event: MessageEvent) => {
    const data = event.data as { channel?: string; payload?: unknown } | null;
    if (!data || typeof data !== "object" || typeof data.channel !== "string") return;
    switch (data.channel) {
      case "work://message":
        return events.message(data.payload);
      case "work://stderr":
        return events.stderr(String(data.payload));
      case "desktop/update":
        if (typeof data.payload === "string") events.desktopUpdate?.(data.payload);
        return;
      case "work://protocol-error":
        return events.protocolError(String(data.payload));
      case "work://exit":
        return events.exit(typeof data.payload === "number" ? data.payload : null);
      case "work://restart":
        return events.restart?.();
      case "view":
        return events.view?.(data.payload === "ask" ? "ask" : "work");
      case "link":
        return events.link?.(data.payload as LinkTarget);
      case "task://event":
        return events.task?.(data.payload as TaskEvent);
      case "windows":
        return events.windows?.(data.payload as WindowsState);
      case "terminals":
        return events.terminals?.(Array.isArray(data.payload) ? (data.payload as TerminalSession[]) : []);
      case "sync://notice":
        return events.syncNotice?.(data.payload as { text: string; thread: string | null });
      case "open-target":
        if (data.payload && typeof data.payload === "object") events.openTarget?.(data.payload as OpenTarget);
        return;
      case "command":
        if (typeof data.payload === "string" && (WINDOW_COMMANDS as readonly string[]).includes(data.payload)) events.command?.(data.payload as WindowCommand);
        return;
    }
  };
  window.addEventListener("message", onMessage);
  return () => window.removeEventListener("message", onMessage);
}

/** A preview tab's news from the app (desktop/electron/src/preview.ts). */
export interface PreviewEvent {
  id: string;
  kind: "state" | "ask" | "blocked" | "download" | "key";
  url?: string;
  title?: string;
  loading?: boolean;
  canGoBack?: boolean;
  canGoForward?: boolean;
  site?: string;
  reason?: string;
  error?: string | null;
  /** For `key`: a shortcut pressed while the previewed page had the focus. */
  key?: string;
}

/** What comment mode picked in a previewed page. */
export interface PickedElement {
  selector: string;
  tag: string;
  text: string;
  url: string;
  /** A dragged area instead of one element (DESKTOP §16 B29), in the page's CSS pixels. */
  area?: { x: number; y: number; width: number; height: number };
}

/** An office file as a PDF (DESKTOP §16 B31): the desktop app converts it with LibreOffice, no network; a browser cannot. */
export const office = {
  available: () => host() === "electron",
  preview: (path: string) => send<{ pdf: string } | { unavailable: string }>({ type: "office/preview", path }),
};

/** The preview tab (DESKTOP_PARITY §2.9): the desktop app's only; a browser on `ragon web` has none. */
export const preview = {
  /** The recent console of a thread's previews (or of every preview), for the agent's console tool. */
  console: (thread: string | null) => send<{ url: string; lines: string[] }[]>({ type: "preview/console", thread }),
  available: () => host() === "electron",
  open: (id: string, url: string, thread: string | null, cwd: string | null) => send<null>({ type: "preview/open", id, url, thread, cwd }),
  navigate: (id: string, url: string, thread: string | null, cwd: string | null) => send<null>({ type: "preview/navigate", id, url, thread, cwd }),
  go: (id: string, step: "back" | "forward") => send<null>({ type: "preview/go", id, step }),
  reload: (id: string, fresh = false) => send<null>({ type: "preview/reload", id, fresh }),
  place: (id: string, bounds: { x: number; y: number; width: number; height: number }, visible: boolean) => send<null>({ type: "preview/place", id, bounds, visible }),
  pick: (id: string) => send<PickedElement | null>({ type: "preview/pick", id }),
  allowOnce: (id: string, site: string) => send<null>({ type: "preview/allow-once", id, site }),
  devTools: (id: string) => send<null>({ type: "preview/devtools", id }),
  close: (id: string) => send<null>({ type: "preview/close", id }),
  clear: () => send<null>({ type: "preview/clear" }),
  /** Every preview tab's events; returns the unsubscribe. */
  listen(handler: (event: PreviewEvent) => void): () => void {
    const onMessage = (event: MessageEvent) => {
      const data = event.data as { channel?: string; payload?: PreviewEvent } | null;
      if (data && data.channel === "preview://event" && data.payload) handler(data.payload);
    };
    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  },
};

/** A pull request as `gh pr list` and `gh pr view` answer (fields the tab reads). */
export interface PullRequest {
  number: number;
  title: string;
  author: { login: string } | null;
  headRefName: string;
  baseRefName: string;
  isDraft: boolean;
  reviewDecision: string | null;
  updatedAt: string;
  url: string;
  body?: string;
  state?: string;
  additions?: number;
  deletions?: number;
  changedFiles?: number;
  statusCheckRollup?: { __typename?: string; name?: string; context?: string; status?: string; conclusion?: string; state?: string; detailsUrl?: string; targetUrl?: string; workflowName?: string }[];
}

/** The pull-request tab (DESKTOP_PARITY §2.5, Phase 3 item 9): the user's `gh` in the repository, in the app only. */
export const prs = {
  available: () => host() === "electron",
  list: (root: string, inbox: "review" | "mine" | "open", thread: string | null) => send<PullRequest[]>({ type: "pr/list", root, inbox, thread }),
  view: (root: string, number: number, thread: string | null) => send<PullRequest>({ type: "pr/view", root, number, thread }),
  diff: (root: string, number: number, thread: string | null) => send<string>({ type: "pr/diff", root, number, thread }),
  review: (root: string, number: number, verdict: "comment" | "approve" | "request-changes", body: string, thread: string | null) =>
    send<string>({ type: "pr/review", root, number, verdict, body, thread }),
  status: (root: string) => send<string>({ type: "pr/status", root }),
  /** DESKTOP §16 B32: the comments and reviews (`gh pr view --json comments,reviews`), and Create pull request (`gh pr create`). */
  activity: (root: string, number: number, thread: string | null) => send<PullRequestActivity>({ type: "pr/activity", root, number, thread }),
  create: (root: string, draft: { title: string; body: string; base: string | null; draft: boolean }, thread: string | null) => send<string>({ type: "pr/create", root, draft, thread }),
};

/** A pull request's conversation as `gh pr view --json comments,reviews` answers (the fields the tab reads). */
export interface PullRequestActivity {
  comments?: { author: { login: string } | null; body: string; createdAt: string; url?: string }[];
  reviews?: { author: { login: string } | null; body: string; state: string; submittedAt: string | null }[];
}

/** The agent message board as the app reads it (desktop/electron/src/board.ts). */
export interface BoardPost {
  id: string;
  channel: string;
  root: string;
  author: string;
  /** Seconds since the epoch. */
  at: number;
  text: string;
}
export interface Board {
  board: string;
  channels: { name: string; author: string; posts: number }[];
  posts: BoardPost[];
}
/** The boards subagents post to, read only; empty in a browser (the file is the app's to read). */
export async function readBoards(sqliteHome: string | null): Promise<Board[]> {
  if (host() !== "electron") return [];
  return send<Board[]>({ type: "board/read", sqliteHome });
}

/** The Telegram Mini App host (`ragon-rs/web/static/bridge.js`, CHAT_REPOS §10 G5): a no-op in the desktop app and in an ordinary browser tab. */
export const telegram = {
  available(): boolean {
    if (host() === "electron") return false;
    return typeof document !== "undefined" && document.documentElement?.dataset?.host === "telegram";
  },
  setBackButton(visible: boolean): void {
    if (!telegram.available()) return;
    if (typeof window === "undefined" || !window.electronBridge) return;
    void window.electronBridge.sendMessageFromView({
      type: "telegram/back-button",
      visible: Boolean(visible),
    });
  },
  onBack(listener: () => void): () => void {
    if (!telegram.available() || typeof window === "undefined" || typeof window.addEventListener !== "function") {
      return () => {};
    }
    const onMessage = (event: MessageEvent) => {
      const data = event.data as { channel?: string } | null;
      if (data && data.channel === "telegramBack") listener();
    };
    window.addEventListener("message", onMessage);
    return () => {
      if (typeof window !== "undefined" && typeof window.removeEventListener === "function") {
        window.removeEventListener("message", onMessage);
      }
    };
  },
};

