// The window's own preferences, as the page sees them (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md
// §2.15): in the desktop app the main process keeps them (desktop/electron/src/prefs.ts) and checks
// every write against prefs.json; in a browser they live in localStorage, which may be missing or
// refuse, so every read falls back to the defaults.

import * as bridge from "./bridge";
import { folderViewKey } from "./desk";
import schemaFile from "./prefs.json";
import type { Section } from "./threads";

export interface Prefs {
  /** What Enter does in the composer: send (Shift+Enter for a new line), or a new line (Ctrl+Enter sends). */
  enterBehaviour: "enter" | "ctrlEnter" | "multiline";
  /** A message sent while a turn runs: steer the running turn, or wait in the queue for the next one. */
  followUp: "steer" | "queue";
  /** The reasoning effort last chosen in the picker; null for the model's default. */
  effort: string | null;
  /** Models picked recently, newest first (Alt+M). */
  recentModels: string[];
  /** The editor files open in (an id of desktop/electron/src/editors.ts); null for the system's choice. */
  editor: string | null;
  /** The review pane's diffs: one column, or old and new side by side. */
  diffLayout: "unified" | "split";
  /** Threads that work in a managed worktree, by thread id (worktrees.ts). */
  worktreeThreads: Record<string, WorktreeLink>;
  /** Per-folder override of Work's plain vs code view ("Show as code / Show as files", DESK_WORK §6.1). */
  folderViews: Record<string, "code" | "files">;
  /** The project context (projects.ts) each project thread was last given, by thread id: its stamp, so a thread is told again only after the project changed. */
  projectContextSent: Record<string, string>;
  /** The sidebar's projects and folders in the order the user dragged them (`project:<id>`, `folder:<path>`; projects.ts `ordered`). */
  projectOrder: string[];
  /** Whether a new Work thread may read the terminal tabs and the previews' console (windowtools.ts; the owner's decision 5, on by default). */
  agentReadsWindow: boolean;
  /** Worktrees made permanent: projects of their own, never cleaned up. */
  permanentWorktrees: string[];
  permanentWorktreeCwds: Record<string, string>;
  /** The text size, as a factor of the base (Ctrl+= / Ctrl+- / Ctrl+0). */
  fontScale: number;
  /** Keyboard shortcuts the user rebound: action id to its bindings (Settings › Keyboard shortcuts). */
  keyOverrides: Record<string, string[]>;
  /** Whether the sidebar is folded away (Ctrl+B). */
  sidebarHidden: boolean;
  /** Pinned threads and projects, first in the sidebar, in pin order. */
  pinnedThreads: string[];
  pinnedProjects: string[];
  /** The user's sections of the sidebar (threads.ts; window-side until threadSection/* is allowed). */
  sections: Section[];
  /** Threads that finished a turn while not shown, or were marked unread. */
  unreadThreads: string[];
  /** The versions of edited messages, `<thread>:<turn index>` to the threads they were sent in (versions.ts, DESKTOP §16 B39). */
  messageVersions: Record<string, string[]>;
  /** Night Shift tasks queued from a Work thread: task id to the thread's id (nightthread.ts, DESKTOP §16 B40). */
  nightThreads: Record<string, string>;
  /** Summaries of threads idle a day, by thread id, each stamped with the thread's `updatedAt` (summaries.ts, DESKTOP §16 B43). */
  threadSummaries: Record<string, { at: number; text: string }>;
  /** Summarize a thread idle a day with the served model while it has nothing else to do (Settings › Suggested prompts); on by default. */
  summarizeThreads: boolean;
  /** Whether the sidebar's Recent list is open. */
  recentsOpen: boolean;
  /** Whether the sidebar's Projects are listed under their heading. */
  projectsOpen: boolean;
  /** The First steps card of a new installation was closed. */
  firstStepsHidden: boolean;
  /** The First steps card is folded to its title and progress. */
  firstStepsCollapsed: boolean;
  /** The Skills page's card about importing skills was closed. */
  skillsNoteHidden: boolean;
  /** The spaces of the rail's More menu pinned onto the rail (APP_UI_MATCH R11). */
  pinnedSpaces: string[];
  /** The activity view's sections the Show menu turned off (R13). */
  activityHidden: string[];
  /** The workspace layout (§2.1): the thread beside its tabs, the tabs in full, or the thread alone with the tabs hidden. */
  layout: "split" | "tabs" | "chat";
  /** Keep the machine awake while a turn runs (Settings › General). */
  preventSleep: boolean;
  /** Keep this host reachable on external power while the desktop app is running. */
  keepRemoteAwake: boolean;
  /** Open a document or an image the agent created in a tab when its turn ends (the artifacts viewer, Settings › General). */
  openArtifacts: boolean;
  /** A long paste becomes an attachment (DESKTOP_PARITY_CLAUDE §4.6); on by default. */
  pasteAsFile: boolean;
  /** The preview tab's sites outside this machine and the LAN (Settings › Browser): host to allow or block; others ask. */
  previewSites: Record<string, "allow" | "block">;
  /** Developer tools for preview tabs (Settings › Browser › Developer mode); off by default. */
  previewDevTools: boolean;
  /** The pet (Settings › Pets, Super+Alt+P): shown or not, its size, and a picture of the user's own instead of Ragon's mark. */
  petShown: boolean;
  /** The agent may search earlier Ask questions (DESKTOP_PARITY_CLAUDE §4.4): copies kept and a skill in place; off by default. */
  recallQuestions: boolean;
  /** Offer Deny on a shell command approval whose server list omits it (Settings › General); on by default, off when the stored value cannot be read. */
  shellApprovalDeny: boolean;
  /** Quick Entry (DESKTOP_PARITY_CLAUDE §4.2): a question from anywhere through a system-wide shortcut; off by default. */
  quickEntry: boolean;
  /** Its shortcut, in the keymap's spelling (`Ctrl+Alt+Space`). */
  quickEntryShortcut: string;
  /** Closing the window hides it, the app staying in the tray (so Quick Entry and running turns go on); off by default. */
  keepInTray: boolean;
  /** The first-run page was seen (DESKTOP §16 B6). */
  welcomed: boolean;
  /** "Add to my cluster" was chosen on the installer's question, which comes back until this machine is paired. */
  installJoin: boolean;
  /** The first-run messages of browser use already shown, by key (browserFirstRun.ts, BU28). */
  browserFirstRunSeen: string[];
  /** Names, paths and symbols dictation should spell as written (Settings › Voice), sent to the speech-to-text service as its prompt. */
  dictationWords: string[];
  /** Work's sidebar: threads by project (the default), or every thread by date (DESKTOP §16 B10). */
  threadOrder: "projects" | "chronological";
  petSize: "small" | "medium" | "large";
  petImage: string | null;
  /** Where the pet was left: its bottom right corner on the screen (DESKTOP §16 B18). */
  petCorner: { right: number; bottom: number } | null;
  /** Suggested follow-ups when a turn ends (Settings › Suggested prompts); off: each is one more turn on the model server. */
  suggestPrompts: boolean;
  /** The pull-request tab through the user's GitHub CLI (Settings › Git); off by default, refused at airgapped on. */
  pullRequests: boolean;
  /** When a finished turn shows a desktop notification, and whether a waiting approval or question does (Settings › Notifications). */
  notifyTurns: "unfocused" | "always" | "never";
  notifyApprovals: boolean;
  /** Questions from the agent and MCP servers have their own switch; null follows `notifyApprovals`. */
  notifyQuestions: boolean | null;
  /** Colour and font overrides of the §3.6 tokens (Settings › Appearance). */
  appearance: Appearance;
  /** Settings › Git: the prefix Create branch here offers, the instruction a commit message starts from, Force ticked by default. */
  branchPrefix: string;
  commitPrompt: string | null;
  /** The instruction Create pull request's description starts from (DESKTOP §16 B32); null for Ragon's own. */
  pullRequestPrompt: string | null;
  forcePush: boolean;
  /** Create pull request starts as a draft (Settings › Git). */
  draftPullRequests: boolean;
  /** When the Scheduled view was last looked at (ISO time), for its unread count. */
  nightSeen: string | null;
  /** Night Shift's finished runs opened since the last Mark all as read (nightinbox.ts, DESKTOP §16 B41). */
  nightRead: string[];
  /** Where /review's findings go: into the thread, or a review thread of their own. */
  reviewDelivery: "inline" | "detached";
  /** Overrides for approval requests in new desktop Work tasks. */
  commandReviewer: "default" | "user";
  commandApprovalPolicy: "default" | "on-request" | "untrusted" | "never";
  /** The shell terminal tabs run, as a login shell; null for the user's `$SHELL`. */
  terminalShell: string | null;
  /** Where a new terminal opens (DESKTOP §16 B28): the bottom panel, or a tab in the tab area. */
  terminalPlace: "panel" | "tabs";
  /** Commands in the thread: output open while running, always folded, or not shown. */
  commandOutput: "running" | "collapsed" | "hidden";
  /** Whether the bottom panel is open (Ctrl+J). */
  bottomPanel: boolean;
  /** The theme (Settings › Appearance): the system's, or light or dark whatever the system's (theme.ts). */
  theme: "system" | "light" | "dark";
}

/** A thread's worktree, where its work is now, and the snapshot kept when the worktree was removed. */
export interface WorktreeLink {
  checkout: string;
  /** The thread's folder inside the worktree. */
  cwd: string;
  /** The local checkout's root, and the folder the thread was started for. */
  source: string;
  sourceCwd: string;
  location: "worktree" | "local";
  handedOff?: boolean;
  ignoredLeft?: number;
  keptFolder?: string | null;
  previousRemoved?: boolean;
  snapshot: string | null;
}

type Spec = { default: unknown; unreadable?: unknown; enum?: string[]; type?: string; nullable?: boolean };
const SCHEMA = (schemaFile as { keys: Record<string, Spec> }).keys;

export const DEFAULT_PREFS: Prefs = Object.fromEntries(Object.entries(SCHEMA).map(([key, spec]) => [key, spec.default])) as unknown as Prefs;

const unreadable = (spec: Spec): unknown => (spec.unreadable === undefined ? spec.default : spec.unreadable);

/** The preferences when the stored ones cannot be read. */
const UNREADABLE_PREFS: Prefs = Object.fromEntries(Object.entries(SCHEMA).map(([key, spec]) => [key, unreadable(spec)])) as unknown as Prefs;

/** Where a browser keeps them; theme.ts reads the theme from it before the first render. */
export const STORAGE_KEY = "ragon.prefs";

// 0.9.11 spelled the default folder on Windows with both separators (`D:\p/Documents/Ragon`), and kept it as a
// worktree's `sourceCwd`, which names the group that is pinned and ordered. Such a folder is respelled, once, as
// the app server spells it; every other folder stays as it was saved. Only separators change: it is the same folder.
const mixedSpelling = (cwd: string) => /^([A-Za-z]:\\|\\\\)/.test(cwd) && cwd.includes("/") ? folderViewKey(cwd) : cwd;

/** Where both spellings stand, the first one (the newer pin, the higher place) keeps its place. */
const respelled = (list: string[], respell: (entry: string) => string) => [...new Set(list.map(respell))];

function carryFolders(prefs: Prefs): Prefs {
  const links = Object.entries(prefs.worktreeThreads).map(([id, link]) =>
    [id, typeof link?.sourceCwd === "string" ? { ...link, sourceCwd: mixedSpelling(link.sourceCwd) } : link] as const);
  return {
    ...prefs,
    worktreeThreads: Object.fromEntries(links),
    pinnedProjects: respelled(prefs.pinnedProjects, mixedSpelling),
    projectOrder: respelled(prefs.projectOrder, (key) => key.startsWith("folder:") ? `folder:${mixedSpelling(key.slice("folder:".length))}` : key),
  };
}

/** Keeps only the keys the schema has, with values of the right kind; a wrong value falls back to its `unreadable`. */
export function sanitize(stored: unknown): Prefs {
  const result: Record<string, unknown> = { ...DEFAULT_PREFS };
  if (typeof stored !== "object" || stored === null || Array.isArray(stored)) return { ...UNREADABLE_PREFS };
  for (const [key, value] of Object.entries(stored)) {
    const spec = Object.prototype.hasOwnProperty.call(SCHEMA, key) ? SCHEMA[key] : undefined;
    if (!spec) continue;
    const ok = value === null
      ? Boolean(spec.nullable) || spec.default === null
      : spec.enum
        ? typeof value === "string" && spec.enum.includes(value)
        : spec.type === "strings"
          ? Array.isArray(value) && value.every((item) => typeof item === "string")
          : spec.type === "object"
            ? typeof value === "object" && !Array.isArray(value)
            : spec.type === "list"
              ? Array.isArray(value)
            : typeof value === spec.type;
    result[key] = ok ? value : unreadable(spec);
  }
  return carryFolders(result as unknown as Prefs);
}

/** A confirmed username, undefined for an account-free browser, or null until confirmed. */
export type WebPrefsScope = string | undefined | null;

/**
 * What a browser without an account saves. Nothing writes STORAGE_KEY in a browser any more: it holds what was saved before
 * preferences were kept by account.
 */
const BROWSER_KEY = `${STORAGE_KEY}.browser`;
/** The account that old entry went to, as this origin's pages read it; the transaction in claimOldPrefs decides. */
const OWNER_KEY = `${STORAGE_KEY}.handed-over`;

function webPrefsKey(scope: WebPrefsScope): string | null {
  if (scope === null) return null;
  return scope === undefined ? BROWSER_KEY : `${STORAGE_KEY}.account.${encodeURIComponent(scope)}`;
}

/** Where the theme of the first paint is kept (boot.tsx; ragon web's bridge.js reads the same two). */
export function themeStorageKey(): string {
  try {
    return localStorage.getItem(BROWSER_KEY) === null ? STORAGE_KEY : BROWSER_KEY;
  } catch {
    return STORAGE_KEY;
  }
}

/**
 * The old entry goes to the first account that signs in here. One IndexedDB transaction names that account for every tab and
 * process of the origin; nothing is copied, and the account reads the old entry until it saves its own. Without IndexedDB no
 * account gets it, and a sign-in does not wait for one that never answers.
 */
export function claimOldPrefs(scope: WebPrefsScope, signal?: AbortSignal): Promise<void> {
  if (typeof scope !== "string" || signal?.aborted) return Promise.resolve();
  return new Promise((resolve) => {
    let finished = false;
    let transaction: IDBTransaction | undefined;
    const finish = () => {
      finished = true;
      clearTimeout(timer);
      signal?.removeEventListener("abort", cancel);
      resolve();
    };
    const cancel = () => {
      finish();
      try {
        transaction?.abort();
      } catch {
        // The transaction may already have committed.
      }
    };
    const timer = setTimeout(cancel, 3000);
    signal?.addEventListener("abort", cancel, { once: true });
    try {
      const opening = indexedDB.open(STORAGE_KEY, 1);
      opening.onupgradeneeded = () => { opening.result.createObjectStore("claim"); };
      opening.onerror = finish;
      opening.onsuccess = () => {
        const database = opening.result;
        if (finished) {
          database.close();
          return;
        }
        try {
          transaction = database.transaction("claim", "readwrite");
          const claim = transaction.objectStore("claim");
          const held = claim.get("owner");
          let owner = scope;
          held.onsuccess = () => {
            if (typeof held.result === "string") owner = held.result;
            else claim.put(scope, "owner");
          };
          const end = () => {
            database.close();
            finish();
          };
          transaction.onabort = end;
          transaction.oncomplete = () => {
            if (!finished) {
              try {
                localStorage.setItem(OWNER_KEY, owner);
              } catch {
                // Blocked or full storage: the next sign-in notes it.
              }
            }
            end();
          };
        } catch {
          database.close();
          cancel();
        }
      };
    } catch {
      finish();
    }
  });
}

export function readWebPrefs(scope: WebPrefsScope): Prefs {
  const key = webPrefsKey(scope);
  if (key === null) return { ...DEFAULT_PREFS };
  try {
    let stored = localStorage.getItem(key);
    if (stored === null && (scope === undefined || localStorage.getItem(OWNER_KEY) === scope)) {
      stored = localStorage.getItem(STORAGE_KEY);
    }
    return sanitize(JSON.parse(stored ?? "{}"));
  } catch {
    return { ...UNREADABLE_PREFS };
  }
}

export async function loadPrefs(scope?: WebPrefsScope): Promise<Prefs> {
  if (bridge.host() === "web") return readWebPrefs(scope);
  try {
    return sanitize(await bridge.readPrefs());
  } catch {
    return { ...UNREADABLE_PREFS };
  }
}

/** Saves some preferences; resolves with all of them as stored. */
export async function savePrefs(current: Prefs, values: Partial<Prefs>, scope?: WebPrefsScope): Promise<Prefs> {
  if (bridge.host() !== "web") return sanitize(await bridge.writePrefs(values as Record<string, unknown>, values.worktreeThreads ? current.worktreeThreads : undefined));
  const key = webPrefsKey(scope);
  if (key === null) return { ...current, ...values };
  let base = current;
  try {
    const stored = localStorage.getItem(key);
    if (stored !== null) base = sanitize(JSON.parse(stored));
  } catch {
    // An unreadable store leaves the current page's preferences as the base.
  }
  const next = { ...base, ...values };
  try {
    localStorage.setItem(key, JSON.stringify(next));
  } catch {
    // A private window or blocked storage: the choice holds for this page only.
  }
  return next;
}

/** The colours Appearance may set for one theme. */
export interface AppearanceColours {
  accent?: string;
  canvas?: string;
  text?: string;
}

/**
 * The tokens Appearance may set: the accent, the canvas and the text over the light base, the same
 * three over the dark one (`dark`; its accent falls back to the light one's, as the themes share
 * Tiffany Blue), and the UI and code fonts for both.
 */
export interface Appearance extends AppearanceColours {
  fontUi?: string;
  fontCode?: string;
  dark?: AppearanceColours;
}

/** The tokens one theme's overrides set, by key of `appearanceFor`'s answer. */
export const APPEARANCE_TOKENS: Record<"accent" | "canvas" | "text" | "fontUi" | "fontCode", string> = {
  accent: "--accent",
  canvas: "--canvas",
  text: "--text",
  fontUi: "--font-ui",
  fontCode: "--font-code",
};

/** The readable font (DESKTOP §16 B23): bundled (fonts/, OFL 1.1) and made for legibility, Inter behind it for what it lacks. */
export const READABLE_FONT = '"Atkinson Hyperlegible", Inter, sans-serif';

const COLOUR = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i;

function cleanColours(entries: Record<string, unknown>): AppearanceColours {
  const result: AppearanceColours = {};
  for (const key of ["accent", "canvas", "text"] as const) {
    const colour = entries[key];
    if (typeof colour === "string" && COLOUR.test(colour)) result[key] = colour;
  }
  return result;
}

/** Only colours (#rgb, #rrggbb) and font lists of plain names reach the stylesheet. */
export function cleanAppearance(value: unknown): Appearance {
  if (typeof value !== "object" || value === null) return {};
  const entries = value as Record<string, unknown>;
  const result: Appearance = cleanColours(entries);
  for (const key of ["fontUi", "fontCode"] as const) {
    const font = entries[key];
    if (typeof font === "string" && font.length <= 200 && /^[\w\s"',.-]+$/.test(font)) result[key] = font;
  }
  if (typeof entries.dark === "object" && entries.dark !== null && !Array.isArray(entries.dark)) {
    const dark = cleanColours(entries.dark as Record<string, unknown>);
    if (Object.keys(dark).length > 0) result.dark = dark;
  }
  return result;
}

/** The overrides the shown theme takes: the light set's colours, or the dark set's (its accent falling back to the light one's); the fonts in both. */
export function appearanceFor(appearance: Appearance, theme: "light" | "dark"): Partial<Record<keyof typeof APPEARANCE_TOKENS, string>> {
  const clean = cleanAppearance(appearance);
  const colours: AppearanceColours = theme === "dark" ? { accent: clean.dark?.accent ?? clean.accent, canvas: clean.dark?.canvas, text: clean.dark?.text } : clean;
  return { accent: colours.accent, canvas: colours.canvas, text: colours.text, fontUi: clean.fontUi, fontCode: clean.fontCode };
}
