// What crosses between Work's page and the main process, over the one channel the Codex app
// uses: `window.electronBridge.sendMessageFromView(message)` out, window `MessageEvent`s in
// (specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md §3). `desktop/ui/src/bridge.ts` holds the page's
// copy of these shapes.

import type { RemoteSessionEvent, RemoteSessionMessage } from "../../shared/remote-sessions";
import type { WorkTarget } from "./args";
import type { TerminalSession } from "./terminal-mirror";
import type { WindowsState } from "./windows";

/** The channel names, as the Codex app names them: `<app>_desktop:message-from-view` and `-for-view`. */
export const CHANNEL_FROM_VIEW = "ragon_desktop:message-from-view";
export const CHANNEL_FOR_VIEW = "ragon_desktop:message-for-view";
export const CHANNEL_CHUNK_ACK = "ragon_desktop:chunk-ack";

/**
 * A refusal crosses back as `{ [FAILED]: message }`, and the preload throws it in the page: a handler
 * that threw would also reach the page, but Electron logs every such throw in the main process as
 * "Error occurred in handler", which a refusal (a stopped server, a path outside a repository) is not.
 */
export const FAILED = "__ragonFailed";

/** The refusal in an answer, or null for an answer. */
export function failure(answer: unknown): string | null {
  return answer !== null && typeof answer === "object" && typeof (answer as Record<string, unknown>)[FAILED] === "string" ? ((answer as Record<string, string>)[FAILED]) : null;
}

/** Payloads bigger than this cross in pieces, each acknowledged before the next (the Codex app does the same). */
export const CHUNK_BYTES = 1 << 20;

/** What the page sends. `work/send` carries one protocol message for `ragon app-server`. */
export type FromView =
  | { type: "ssh-project/enabled" }
  | { type: "ssh-project/open"; host: string; cwd: string }
  | { type: "ssh-project/send"; message: unknown }
  | { type: "ssh-project/close" }
  | RemoteSessionMessage
  | { type: "work/start" }
  /** `waited_ms`: how long the page held a turn before it sent it; only while `Started.telemetry` is true. */
  | { type: "work/send"; message: unknown; waited_ms?: number }
  | { type: "work/stop" }
  /**
   * The window's own account (account.ts, login.ts), every field named by policy.json's
   * `desktopAccount`: the state from `ragon login status --json`, the sign-in or first account
   * through account/ragon/signIn, the sign-out through account/logout.
   */
  | { type: "account/state" }
  | { type: "account/signIn"; mode: "signIn" | "create"; username: string; password: string }
  | { type: "account/replacePassword"; username: string; password: string; newPassword: string }
  | { type: "account/signOut" }
  /** Another primary (primary.ts): what it is, and the one sign-in moved to it. `certificate` is the fingerprint the user was shown, `replace` whether they were told that their sign-in is replaced. */
  | { type: "account/lookPrimary"; choice: string }
  | { type: "account/usePrimary"; choice: string; certificate: string; replace: string }
  | { type: "account/signInAt"; choice: string; certificate: string; replace: string; mode: "signIn" | "create"; username: string; password: string }
  | { type: "account/replacePasswordAt"; choice: string; certificate: string; replace: string; username: string; password: string; newPassword: string }
  /** Admin's own grant (admin-connection.ts): what it wants of the person, and the account's password with the `binding` it was asked under. */
  | { type: "account/adminState" }
  | { type: "account/adminSignIn"; password: string; binding: string }
  /** The company-account sign-in (company-login.ts): the server's device-code login, then its cancel. */
  | { type: "account/companyStart" }
  | { type: "account/companyCancel" }
  | { type: "work/target" }
  | { type: "work/airgapped"; thread: string | null }
  /** The session's Advisor line (`ragon advise --status`) and `/advisor <question>` (`ragon advise "<question>"`), advisor.ts. */
  | { type: "work/advisor-status"; cwd: string | null; thread: string | null }
  | { type: "work/browser-status" }
  | { type: "work/advise"; question: string; cwd: string | null; thread: string | null }
  /** `/airgapped default <level>` from the composer: the level new threads start at. */
  | { type: "work/airgapped-default"; level: "off" | "on" }
  /** An attachment for an Ask thread, written into its folder (ask.ts); the bytes base64. */
  | { type: "ask/upload"; thread: string; name: string; kind: "image" | "file"; data: string }
  /** An incognito question (DESKTOP_PARITY_CLAUDE §4.3): its folder marked when it starts, deleted with its files when it is left. */
  | { type: "ask/incognito"; thread: string }
  | { type: "ask/forget"; thread: string }
  /** Earlier questions for the agent (recall.ts): what is kept, keeping one, dropping the rest. */
  | { type: "recall/index" }
  | { type: "recall/write"; thread: string; updatedAt: number; markdown: string }
  | { type: "recall/prune"; keep: string[] }
  /** The microphone's recording, for text (voice.ts); the bytes base64. */
  | { type: "voice/transcribe"; mime: string; data: string }
  /** The node monitor's chip (monitor.ts): `ragon web`'s /api/monitor/status, read by the main process. */
  | { type: "monitor/status" }
  /** The language the page shows (`desktop_languages`), for the application menu; null is English. */
  | { type: "app/language"; locale: string | null }
  /** One of the application menu's menus, opened under its name in the title row. */
  | { type: "app/menu"; name: string; x: number; y: number }
  | { type: "context-menu"; x: number; y: number; editable: boolean; selection: string }
  /** Window-side git (git.ts): the review pane, commit, push and the pull-request page. */
  | { type: "git/repos"; cwd: string }
  | { type: "git/enclosing"; cwd: string }
  | { type: "git/missing" }
  | { type: "git/status"; root: string }
  | { type: "git/diff"; root: string; scope: "unstaged" | "staged" | "commit" | "branch"; commit?: string | null }
  | { type: "git/log"; root: string }
  /** The lines a repository's tracked files changed against HEAD, for the review pane's selector (repolines.ts, DESKTOP §16 B32). */
  | { type: "git/changes"; root: string }
  | { type: "git/stage" | "git/unstage"; root: string; paths: string[] }
  | { type: "git/discard"; root: string; paths: string[]; expectedDiff: string }
  | { type: "git/apply"; root: string; patch: string; cached?: boolean; reverse?: boolean; index?: boolean; zeroContext?: boolean; checkIndex?: boolean; since?: number | null; expectedDiff?: string; thread?: string }
  | { type: "git/commit"; root: string; message: string; all: boolean }
  | { type: "git/push"; root: string; force: boolean; thread: string | null }
  | { type: "git/pull-request"; root: string; thread: string | null }
  /** Managed worktrees and hand-off (worktree.ts); `root` is the worktree root from the agent's config. */
  | { type: "worktree/create"; sourceCwd: string; base: string | null; withChanges: boolean; root: string | null; permanent?: boolean; start?: boolean }
  | { type: "worktree/bind"; checkout: string; thread: string; gone?: string }
  /** New chats in new worktrees (worktree-start.ts): the ones that were cut off, and the one a window takes up or ends. */
  | { type: "worktree/starts"; root: string | null }
  | { type: "worktree/start"; operation: "resume" | "linked" | "left"; checkout: string }
  | { type: "worktree/list"; sourceCwd: string; root: string | null }
  | ({ type: "worktree/cleanup" } & import("./worktree-cleanup").CleanupRequest)
  | ({ type: "worktree/remove" } & import("./worktree-cleanup").RemoveRequest)
  | { type: "worktree/restore"; sourceCwd: string; snapshot: string; root: string | null }
  | { type: "worktree/branch"; checkout: string; name: string }
  | { type: "worktree/reservation"; operation: "move" | "use"; thread: string | null; roots: string[]; reservation?: string }
  | { type: "worktree/reservation"; operation: "release"; reservation: string }
  /** What was sent to a chat and is not answered yet (send-queue.ts). */
  | import("./send-queue").SendQueueMessage
  | { type: "worktree/handoff"; direction: "toLocal" | "toWorktree"; worktree: string | null; local: string; root: string | null; thread: string; reservation?: string }
  | { type: "handoff/enabled" }
  | { type: "handoff/interrupted" }
  | { type: "handoff/dismiss"; id: string }
  | { type: "handoff/send"; thread: string; cwd: string }
  | { type: "handoff/receive" }
  | { type: "git/branches"; root: string }
  /** Local environments (environments.ts): read from .codex/ and .ragon/, written to .ragon/ only. */
  | { type: "env/list"; project: string }
  | { type: "office/preview"; path: string }
  | { type: "env/write"; project: string; environment: unknown }
  /**
   * The bottom panel's tasks (tasks.ts): a project environment's setup or one of its actions, named
   * by the environment's file and the action's index; the script is read from the project here,
   * never taken from the page. Refused at /airgapped on.
   */
  | { type: "task/run"; project: string; file: string; action: number | "setup"; cwd: string; thread: string | null }
  | { type: "task/stop"; id: string }
  /** The chat header's Open: a terminal or the file manager in the thread's folder. */
  | { type: "open/terminal"; dir: string }
  | { type: "open/folder"; dir: string }
  /** A citation of the user's documents (`documents/42`), opened with the system's handler (docs.ts). */
  | { type: "docs/open"; doc: string }
  /** Settings › Your documents: the collections' state, and adding, removing or rebuilding one (docs.ts). */
  | { type: "docs/status" }
  | { type: "docs/add"; folder: string }
  | { type: "docs/remove"; name: string }
  | { type: "docs/reindex"; name: string }
  | { type: "open/editor"; dir: string; editor: string | null }
  /** The editors found on this machine (editors.ts), and opening a file in one at a line. */
  | { type: "editors/list" }
  | { type: "editor/open"; root: string; path: string; line: number | null; editor: string | null }
  /** A file's size before a file tab asks the server for it whole (DESKTOP_PARITY §2.8); null when there is no such file. */
  | { type: "file/size"; path: string }
  | { type: "connections/awake-available" }
  | { type: "file/editable"; path: string }
  | { type: "file/save-edit"; path: string; expected: string; text: string }
  /** The window's own preferences (prefs.ts): read whole, or some keys written. */
  | { type: "prefs/read" }
  | { type: "prefs/write"; values: Record<string, unknown>; previousLinks?: Record<string, unknown> }
  /** Quick Entry's shortcut: on or off, registered or why not (quick.ts), for Settings › General. */
  | { type: "quick/status" }
  /** A link in an answer, opened in the system's browser after the page asked (links.ts); refused at /airgapped on. */
  | { type: "mcp/signin-available" }
  | { type: "mcp/signin-start" | "mcp/signin-open"; name: string; thread: string | null; cwd: string | null }
  | { type: "mcp/signout"; name: string }
  | { type: "open/url"; url: string; thread: string | null }
  | { type: "window/minimize" }
  | { type: "window/maximize" }
  | { type: "window/close" }
  /** Shortcuts the page handles for the window (DESKTOP_PARITY §2.19): F11, Ctrl+Q, Ctrl+O. */
  | { type: "window/fullscreen" }
  | { type: "app/quit" }
  /** A thread in a window of its own, and a window kept above the others (DESKTOP_PARITY §2.1). */
  | { type: "window/popout"; thread: string }
  | { type: "window/always-on-top"; on: boolean }
  /** Several windows (windows.ts, DESKTOP_ELECTRON §13): New Window, on a view or the sender's. */
  | { type: "window/new"; view?: "ask" | "work" }
  /** Who owns which thread's composer, for this window. */
  | { type: "window/state" }
  /** The page shows a thread (or none) on a view: the composer's owner and the session follow. */
  | { type: "window/showing"; view: "ask" | "work"; thread: string | null }
  /** "Use the composer here": the thread this window shows takes its composer from the other window. */
  | { type: "window/take"; thread: string }
  /** Bring the window whose composer a thread is forward. */
  | { type: "window/show-thread"; thread: string }
  /** The terminal tabs every window sees (terminal-mirror.ts): the list, a tab started or ended, one closed, a tab's recent output. */
  | { type: "terminal/list" }
  | { type: "terminal/publish"; session: unknown }
  | { type: "terminal/forget"; processId: string }
  | { type: "terminal/backlog"; processId: string }
  /** The user's home folder: where a thread with no project works (Ctrl+Alt+O). */
  | { type: "app/home" }
  /** Settings › Profile and Personalization (insights.ts): statistics from the session files; `$CODEX_HOME/AGENTS.md`. */
  | { type: "insights" }
  /** Settings › Notifications: one notification now, to see that they arrive. */
  | { type: "notify/test" }
  /** Settings › Node (nodes.ts): the nodes on the network, by name, and the choice of one. */
  | { type: "node/list" }
  /** The installer's question at the first start of a Mac or Windows node (nodes.ts), and its answer. */
  | { type: "node/install-question" }
  | { type: "node/install-kind"; kind: "first" | "join" }
  /** Settings › Connections › SSH: local discovery and desktop-only choices. */
  | { type: "ssh/list" }
  | { type: "ssh/update"; alias: string; choice: "enabled" | "removed" | "listed" }
  /** Settings › Notifications, Connections: read-only status of the messenger bridges or the paired devices (nodes.ts). */
  | { type: "status/text"; kind: "messengers" | "devices" }
  /** Quit and start again, so the agent's server resolves the node chosen (Settings › Node). */
  | { type: "app/relaunch" }
  /** The Scheduled view over Night Shift (night.ts). */
  /** A pasted image for a Work turn, written under $CODEX_HOME (attachments.ts, DESKTOP §16 B13). */
  | { type: "work/attach"; name: string; kind: "image" | "file"; data: string }
  /** A file shown in the system's file manager (DESKTOP §16 B14). */
  | { type: "open/reveal"; path: string }
  | { type: "config/open" }
  /** The memory files, and an edit of one (memoryfiles.ts, DESKTOP §16 B17). */
  | { type: "memories/files" }
  | { type: "memories/save"; name: string; text: string; version: string }
  /** MCP bundles from a file (mcpb.ts, DESKTOP §16 B45): a file dialog and the manifest read; the bundle unpacked by the token pick gave; one removed; those installed. */
  | { type: "mcpb/pick" }
  | { type: "mcpb/install"; token: string; values: Record<string, unknown>; replace: boolean }
  | { type: "mcpb/remove"; name: string }
  | { type: "mcpb/list" }
  /** A link's folder checked, and a project's origin remote (DESKTOP §16 B19). */
  | { type: "folder/check"; dir: string }
  | { type: "folder/same"; dir: string; others: string[] }
  | { type: "git/origin"; dir: string }
  /** Undo in the plain Work view (desk-undo.ts, DESK_WORK §6.3): `ragon desk undo` run by the window, never through the server. */
  | { type: "desk/undo-list"; dir: string }
  | { type: "desk/undo"; dir: string; target: "change" | "task" | "back" }
  | { type: "night/list" }
  | { type: "night/report"; name: string; archived?: boolean }
  | { type: "night/add"; repo: string; task: string; test: string | null; on?: string | null; bestOf?: number | null }
  /** Whether the timer is on and its window (DESKTOP §16 B5), read from its unit file. */
  | { type: "night/status" }
  | { type: "night/drop"; repo: string; id: string }
  | { type: "night/run" }
  /** Repeating tasks (night.ts): through ragon-admin, which runs where Night Shift does. */
  | { type: "night/every-add"; repo: string; task: string; test: string | null; cadence: "daily" | "weekly" | "days" | "every" | "monthly"; weekday: string | null; days?: string[] | null; every?: number | null; day?: number | null }
  | { type: "night/every-list" }
  | { type: "night/every-drop"; id: string }
  /** A finished task's last message, diff and transcript (night.ts `taskDetails`). */
  | { type: "night/details"; id: string; archived?: boolean }
  /** DESKTOP §16 B40: a thread's task applied in the thread's folder (`ragon night apply`), and its block in the newest report naming it. */
  | { type: "night/apply"; cwd: string; id: string }
  | { type: "night/note"; id: string }
  /** DESKTOP §16 B41: Scheduled's search of `night/archive/` (nightinbox.ts `searchArchive`); `archived` above reads a run or report there. */
  | { type: "night/archive"; query: string }
  /** Scheduled automations (`automation_update`, automations.ts): through local `ragon web` or `$CODEX_HOME`. */
  | { type: "automations/request"; method: "GET" | "POST" | "PATCH" | "DELETE"; path: string; body?: unknown }
  | { type: "personal/read" }
  | { type: "personal/write"; text: string; version: string }
  | { type: "dialog/open-folder" }
  /** A thread's export (desktop/ui/src/exportthread.ts): a save dialog, then the text written there. */
  | { type: "dialog/save-text"; name: string; text: string }
  /** A project's knowledge files (knowledge.ts), by the project's server id; add opens a file dialog. */
  | { type: "project/knowledge-list"; projectId: string }
  | { type: "project/knowledge-add"; projectId: string }
  | { type: "project/knowledge-remove"; projectId: string; name: string }
  | { type: "project/folder-create"; name: string }
  | { type: "project/folder-remove"; folder: string }
  | { type: "project/folder-own"; folder: string }
  | { type: "project/file-write"; folder: string; path: string; data: string }
  /** Settings › Pets: a picture of the user's own for the pet. */
  | { type: "dialog/open-image" }
  /** The pull-request tab (prs.ts): `gh` in the repository, when Settings › Git turns it on; refused at airgapped on. */
  | { type: "pr/list"; root: string; inbox: "review" | "mine" | "open"; thread: string | null }
  | { type: "pr/view"; root: string; number: number; thread: string | null }
  | { type: "pr/diff"; root: string; number: number; thread: string | null }
  | { type: "pr/review"; root: string; number: number; verdict: "comment" | "approve" | "request-changes"; body: string; thread: string | null }
  | { type: "pr/status"; root: string }
  /** DESKTOP §16 B32: a pull request's comments and reviews, and Create pull request (`gh pr create`); refused at airgapped on. */
  | { type: "pr/activity"; root: string; number: number; thread: string | null }
  | { type: "pr/create"; root: string; draft: { title: string; body: string; base: string | null; draft: boolean }; thread: string | null }
  /** The agent message board (board.ts): its SQLite file, read only; `sqliteHome` is config.toml's `sqlite_home`, if set. */
  | { type: "board/read"; sqliteHome: string | null }
  /** The preview tab (preview.ts): a page in a view laid over the tab's body, under the rules of preview-rules.ts. */
  | { type: "preview/open"; id: string; url: string; thread: string | null; cwd: string | null }
  | { type: "preview/navigate"; id: string; url: string; thread: string | null; cwd: string | null }
  | { type: "preview/go"; id: string; step: "back" | "forward" }
  /** The agent's console tool (windowtools.ts): the recent console of the thread's previews. */
  | { type: "preview/console"; thread: string | null }
  | { type: "preview/reload"; id: string; fresh?: boolean }
  | { type: "preview/place"; id: string; bounds: { x: number; y: number; width: number; height: number }; visible: boolean }
  | { type: "preview/pick"; id: string }
  | { type: "preview/allow-once"; id: string; site: string }
  | { type: "preview/devtools"; id: string }
  | { type: "preview/close"; id: string }
  | { type: "preview/clear" }
  /** Node-backed cloud tasks (cloud-tasks.ts), gated behind `[features] remote_sessions`. */
  | { type: "cloud/environments" }
  | { type: "cloud/tasks"; cursor: string | null }
  | { type: "cloud/create"; environmentId: string; environmentLabel: string; branch: string; prompt: string }
  | { type: "cloud/task"; id: string; environmentId: string; environmentLabel: string; branch: string; prompt: string };

/** What the page hears, re-dispatched by the preload as `MessageEvent`s whose `data` is one of these. */
export type ForView =
  | { channel: "ssh-project://message"; payload: unknown }
  | { channel: "ssh-project://exit"; payload: string }
  | { channel: "remote-sessions://event"; payload: RemoteSessionEvent }
  | { channel: "work://message"; payload: unknown }
  | { channel: "work://stderr"; payload: string }
  | { channel: "desktop/update"; payload: string }
  | { channel: "work://protocol-error"; payload: string }
  | { channel: "work://exit"; payload: number | null }
  /** The server was stopped for a sign-in made elsewhere: the window starts one again. */
  | { channel: "work://restart"; payload: null }
  /** A link (`ragon://…`) or a second `ragon app` asked for something: the app window shows it. */
  | { channel: "link"; payload: WorkTarget }
  /** Quick Entry's box was asked for (quick.ts): it clears and takes the focus. */
  | { channel: "quick://open"; payload: null }
  /** A bottom-panel task started, wrote output, or ended (tasks.ts). */
  | { channel: "task://event"; payload: { id: string; kind: "started" | "output" | "exit"; label?: string; cwd?: string; data?: string; code?: number | null } }
  /** A preview tab's page moved, loaded, or asked for a site the rules hold back (preview.ts). */
  | { channel: "preview://event"; payload: { id: string; kind: "state" | "ask" | "blocked" | "download" | "key"; key?: string; url?: string; title?: string; loading?: boolean; canGoBack?: boolean; canGoForward?: boolean; site?: string; reason?: string; error?: string | null } }
  /** The pet's state (pet.ts), for the pet's own window. */
  /** The theme the window shows now (theme.ts): the preference, or for System the system's. */
  | { channel: "theme"; payload: "light" | "dark" }
  | { channel: "pet://state"; payload: { working: number; waiting: number; finished: number; size: "small" | "medium" | "large"; image: string | null } }
  /** Show Ask or Work: the menu, a second instance or a link asked for one. */
  | { channel: "view"; payload: "ask" | "work" }
  /** Who owns which thread's composer (windows.ts), sent to each window whenever it changes. */
  | { channel: "windows"; payload: WindowsState }
  | { channel: "handoff/dismissed"; payload: string }
  /** Every terminal tab (terminal-mirror.ts), whenever the list changes. */
  | { channel: "terminals"; payload: TerminalSession[] }
  /** The menu bar's commands for the page in front (shell.ts MenuCommand): File's New Thread, Open Folder… and Settings… (DESKTOP §16 B20), View, Go. */
  | { channel: "command"; payload: import("./shell").MenuCommand }
  /** Another device acted on a thread here through the sync host (sync-host.ts): "Approved from the phone". */
  | { channel: "sync://notice"; payload: { text: string; thread: string | null } };

export interface Started {
  served_model: string | null;
  approve_for_me?: boolean;
  /** The node's Slower mode label (older Mac), when the launcher left one. */
  slower_mode?: string | null;
  /** A newer release reported by the selected node, when the desktop notice is enabled. */
  update_version?: string | null;
  started: boolean;
  /** The folder Ask threads' scratch folders live in, canonical, as `ragon web` answers it too. */
  ask_root: string | null;
  /** Turns are traced on this machine (`[features] telemetry`): the page says how long it held one. */
  telemetry?: true;
}

/** The Advisor line: on (a node resolves and the level is not off), off, or unknown (the launcher did not answer). */
/** Browser use in Work's composer, as the running server's own record (ask.ts) and this app's sends have it. */
export interface BrowserStatus {
  /** `@Browser` may turn browser use on for one new chat; false where it is on already or held off; null: the composer offers nothing. */
  switchable: boolean | null;
  /** The first-run message, as the launcher wrote it, where browser use is on. */
  firstRun: unknown;
  /** The chats that were started with browser use switched on, on this server. */
  chats: string[];
}

export interface AdvisorStatus { state: "on" | "off" | "unknown"; node: string | null; level: "auto" | "verdict" | "off" | null }
/** What `/advisor <question>` came to: the advice, or the one line that says why there is none. */
export type AdvisorAnswer = { ok: true; text: string } | { ok: false; reason: string };

export interface Airgapped {
  level: "off" | "on";
  source: string;
}

/** A piece of a payload too big for one message. */
export interface Chunk {
  __chunk: { id: string; index: number; total: number; part: string };
}

export const isChunk = (value: unknown): value is Chunk =>
  typeof value === "object" && value !== null && "__chunk" in value;

/** Splits a message into chunks when it is larger than `CHUNK_BYTES`; otherwise returns it alone. */
export function chunked(message: unknown, limit = CHUNK_BYTES): unknown[] {
  const text = JSON.stringify(message);
  if (text.length <= limit) return [message];
  const id = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
  const total = Math.ceil(text.length / limit);
  return Array.from({ length: total }, (_, index) => ({ __chunk: { id, index, total, part: text.slice(index * limit, (index + 1) * limit) } }));
}

/** Reassembles chunks; returns the whole message once the last piece is in, else `undefined`. */
export class Reassembler {
  private readonly parts = new Map<string, string[]>();

  take(chunk: Chunk): unknown {
    const { id, index, total, part } = chunk.__chunk;
    const parts = this.parts.get(id) ?? new Array<string>(total);
    parts[index] = part;
    this.parts.set(id, parts);
    for (let i = 0; i < total; i++) if (parts[i] === undefined) return undefined;
    this.parts.delete(id);
    return JSON.parse(parts.join(""));
  }
}
