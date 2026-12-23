// The settings (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.15; Ctrl+,) as a page of the main window
// (app-UI spec R17): a navigation with a search field and groups where the sidebar is, one page in the main
// area. Window settings are in the window's preferences and agent settings in config.toml through the server.
// General (with the notification, file and terminal settings), Appearance, Voice, Configuration,
// Personalization (memory, then custom instructions), Mini & Pets, Keyboard shortcuts (§2.19), Your documents,
// Profile, Suggested prompts, Browser, Git, Worktrees, Agents, Archived chats, Notifications, Connections (the nodes), Hooks and Import.

import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";

import { commandText, noteText } from "./i18n/commandText";
import { DesktopLanguageSetting, desktopLabel, useDesktopText } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";
import type { AdminLocale } from "./i18n";
import * as bridge from "./bridge";
import { Icon, RagonMark, type IconName } from "./icons";
import { chordOf, conflicts, keyLabel, KEYMAP, shortcutLabel, type KeyAction } from "./keymap";
import { boardOn } from "./board";
import { cleanAppearance, READABLE_FONT, type Appearance, type AppearanceColours, type Prefs } from "./prefs";
import { useShownTheme, type ThemeChoice } from "./theme";
import { PetPreview } from "./PetView";
import type { Project } from "./protocol/v2/Project";
import type { Thread } from "./protocol/v2/Thread";
import { ExtensionsView } from "./ExtensionsView";
import { RemoteSessions } from "./RemoteSessions";
import { SettingCard, SettingRow, SwitchRow } from "./SettingRow";
import type { RpcClient } from "./rpc";
import type { Listen } from "./turns";
import { ACROSS_REPOS_KEY, cleanupPool, type WorktreeSettings } from "./worktrees";

export type SettingsPage = "general" | "documents" | "profile" | "shortcuts" | "appearance" | "configuration" | "approvals" | "personalization" | "archived" | "git" | "worktrees" | "browser" | "pets" | "suggestions" | "agents" | "node" | "voice" | "notifications" | "connections" | "hooks" | "import";

/** Pages that moved into another (R29, R33): an old link or saved choice still lands somewhere. */
export function settingsPageOf(id: string | null | undefined, reviewSettings = false): SettingsPage | null {
  if (id === "project") return "general";
  if (id === "node") return "connections";
  if (id === "memories") return "personalization";
  return id && PAGES.some((page) => page.id === id && (!page.reviewSettings || reviewSettings)) ? (id as SettingsPage) : null;
}

/** What Hooks and Import need of the agent's server (they are the Customize panes, now in Settings). */
export interface CustomizeHost {
  client: RpcClient;
  listen: Listen;
  cwd: string | null;
  airgapped: boolean;
}

export interface SettingsProps {
  language?: { locale: AdminLocale | null; choice: AdminLocale | null };
  customize?: CustomizeHost | null;
  reviewSettings?: boolean;
  page: SettingsPage;
  setPage: (page: SettingsPage) => void;
  connection?: bridge.LinkTarget["connection"];
  setConnection?: (target: bridge.LinkTarget["connection"]) => void;
  prefs: Prefs;
  onChange: (values: Partial<Prefs>) => void;
  onClose: () => void;
  worktrees: WorktreeSettings;
  /** The folders of the projects in the sidebar, whose worktrees the Worktrees page lists. */
  projectFolders?: string[];
  onWorktree: (key: "git-worktree-root" | "worktree-keep-count" | "worktree-auto-cleanup-enabled" | typeof ACROSS_REPOS_KEY, value: string | number | boolean | null) => void;
  /** Archived threads (`thread/list` with `archived`), and bringing one back (`thread/unarchive`). */
  listArchived: () => Promise<Thread[]>;
  /** Who is signed in, for the Profile page; null when nobody is. */
  profile?: { name: string; line: string } | null;
  /** Projects removed from the sidebar (projects.ts), and bringing one back. */
  removedProjects?: Project[];
  restoreProject?: (project: Project) => void;
  unarchive: (threadId: string) => Promise<void>;
  notice: (error: unknown) => void;
  /** The agent's settings as `config/read` answers them, and a write of one key (`config/value/write`). */
  readConfig: () => Promise<Record<string, unknown>>;
  writeConfig: (keyPath: string, value: unknown) => Promise<void>;
  /** What the memories hold (`memory/status`), and deleting them (`memory/reset`). */
  memoryStatus: () => Promise<{ v2ConsolidatedThreads: number; v2Ready: boolean } | null>;
  resetMemories: () => Promise<void>;
}

/** Each page's icon in the navigation. */
const PAGE_ICONS: Record<SettingsPage, IconName> = {
  general: "settings", appearance: "sun", voice: "mic", configuration: "code", personalization: "pencil", pets: "smile", shortcuts: "keyboard",
  notifications: "bell", documents: "file", profile: "user", suggestions: "lightbulb", connections: "monitor", node: "monitor", import: "arrowDown", browser: "globe",
  approvals: "shield", git: "gitPullRequest", worktrees: "gitFork", hooks: "plug", agents: "users", archived: "archive",
};

// The groups and their order (R17, spec §4.5): Codex's groups for the pages both have, ours at the end.
const GROUPS = ["Personal", "Integrations", "Coding", "Archived", "Ragon"] as const;
type Group = (typeof GROUPS)[number];

const PAGES: { id: SettingsPage; label: string; group: Group; desktopOnly?: boolean; reviewSettings?: boolean; words?: string }[] = [
  { id: "general", label: "General", group: "Personal", words: "notifications approval deny terminal enter behaviour follow-up queue steer sleep prevent file open command output text size paste attachment quick entry tray shell editor" },
  { id: "appearance", label: "Appearance", group: "Personal", words: "theme accent font colour mode" },
  { id: "voice", label: "Voice", group: "Personal", desktopOnly: true, words: "microphone dictation language" },
  { id: "configuration", label: "Configuration", group: "Personal", desktopOnly: true, words: "approval policy sandbox settings config.toml web search open" },
  { id: "personalization", label: "Personalization", group: "Personal", words: "memory custom instructions" },
  { id: "pets", label: "Mini & Pets", group: "Personal", desktopOnly: true, words: "pet" },
  { id: "shortcuts", label: "Keyboard shortcuts", group: "Personal", words: "keys keymap" },
  { id: "notifications", label: "Notifications", group: "Personal", words: "notices turn finished permission questions messenger telegram signal discord phone bridge" },
  { id: "documents", label: "Your documents", group: "Personal" },
  { id: "profile", label: "Profile", group: "Personal", desktopOnly: true, words: "statistics" },
  { id: "suggestions", label: "Suggested prompts", group: "Personal" },
  { id: "connections", label: "Connections", group: "Integrations", desktopOnly: true, words: "node nodes pairing pair device remote access phone web air-gapped" },
  { id: "import", label: "Import", group: "Integrations", desktopOnly: true, words: "bring over another agent setup instructions skills sessions" },
  { id: "browser", label: "Browser", group: "Integrations", desktopOnly: true },
  { id: "approvals", label: "Command review", group: "Coding", desktopOnly: true, reviewSettings: true, words: "approval policy reviewer permissions" },
  { id: "git", label: "Git", group: "Coding", desktopOnly: true, words: "branch prefix commit pull request draft force push review delivery instructions" },
  { id: "worktrees", label: "Worktrees", group: "Coding", desktopOnly: true, words: "worktree root auto-delete limit old" },
  { id: "hooks", label: "Hooks", group: "Coding", words: "trust review run before after turn" },
  { id: "agents", label: "Agents", group: "Coding" },
  { id: "archived", label: "Archived chats", group: "Archived" },
];

/** The shortcuts page's name; the English message is the Help menu's, with a capital S. */
const shortcutsTitle = (locale: AdminLocale | null): string => (locale && locale !== "en" ? desktopLabel("keyboardShortcuts", locale) : "Keyboard shortcuts");

/** The pages a search leaves (R17): the label or a word of the page contains the query; groups with none are dropped. */
export function settingsNavigation(query: string, desktop: boolean, locale: AdminLocale | null = null, reviewSettings = false): { group: Group; pages: typeof PAGES }[] {
  const q = query.trim().toLowerCase();
  const pages = PAGES.map(page => page.id === "appearance" && locale
    ? { ...page, label: desktopLabel("appearance", locale) } : page.id === "shortcuts" ? { ...page, label: shortcutsTitle(locale) } : page).filter((page) => (!page.desktopOnly || desktop) && (!page.reviewSettings || reviewSettings) && (!q || `${page.label} ${page.words ?? ""}`.toLowerCase().includes(q)));
  return GROUPS.map((group) => ({ group, pages: pages.filter((page) => page.group === group) })).filter((entry) => entry.pages.length);
}

/** Settings as a page in the main window (R17): its navigation takes the sidebar's place, the page the main area. */
export function SettingsDialog(props: SettingsProps) {
  const [query, setQuery] = useState("");
  const { text, shared } = useDesktopText();
  const groups = settingsNavigation(query, bridge.git.available(), props.language?.locale, props.reviewSettings);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => { if (event.key === "Escape" && !event.defaultPrevented) props.onClose(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [props.onClose]);
  return (
    <section className="settings-view" aria-label={shared("admin.shell.areas.settings")}>
      <aside className="sidebar settings-sidebar">
        <button className="nav-row settings-home" onClick={props.onClose} title={text("backToApp")}><Icon name="x" size={14} />{text("backToApp")}</button>
        <h2>{shared("admin.shell.areas.settings")}</h2>
        <label className="settings-search"><Icon name="search" size={16} /><input type="search" value={query} placeholder={shared("admin.settings.settingsEn.search")} aria-label={shared("admin.settings.settingsEn.search")} onChange={(event) => setQuery(event.target.value)} /></label>
        <nav className="settings-nav" aria-label="Settings pages">
          {groups.map(({ group, pages }) => (
            <div key={group} className="settings-group">
              <h3 className="settings-group-name">{group}</h3>
              {pages.map((page) => (
                <button key={page.id} className={props.page === page.id ? "selected" : ""} aria-current={props.page === page.id ? "page" : undefined} onClick={() => props.setPage(page.id)}><Icon name={PAGE_ICONS[page.id]} size={16} />{page.label}</button>
              ))}
            </div>
          ))}
        </nav>
      </aside>
      <main className={`settings-page${props.page === "profile" ? " profile-page" : ""}`}>
        {props.page === "general" ? <General {...props} /> : null}
        {props.page === "documents" ? <Documents notice={props.notice} /> : null}
        {props.page === "profile" ? <Profile who={props.profile ?? null} /> : null}
        {props.page === "shortcuts" ? <Shortcuts {...props} /> : null}
        {props.page === "appearance" ? <AppearancePage {...props} /> : null}
        {props.page === "approvals" && props.reviewSettings ? <CommandReview {...props} /> : null}
        {props.page === "configuration" ? <Configuration {...props} /> : null}
        {props.page === "personalization" ? <Personalization {...props} /> : null}
        {props.page === "archived" ? <Archived {...props} /> : null}
        {props.page === "git" ? <Git {...props} /> : null}
        {props.page === "worktrees" && bridge.git.available() ? <Worktrees {...props} /> : null}
        {props.page === "browser" && bridge.preview.available() ? <Browser {...props} /> : null}
        {props.page === "pets" && bridge.git.available() ? <Pets {...props} /> : null}
        {props.page === "voice" && bridge.git.available() ? <Voice {...props} /> : null}
        {props.page === "suggestions" ? <Suggestions {...props} /> : null}
        {props.page === "agents" ? <Agents {...props} /> : null}
        {props.page === "notifications" ? <NotificationsPage {...props} /> : null}
        {props.page === "connections" && bridge.git.available() ? <ConnectionsPage {...props} /> : null}
        {props.page === "hooks" || props.page === "import" ? <CustomizePane {...props} /> : null}
      </main>
    </section>
  );
}

function General({ prefs, onChange }: SettingsProps) {
  return (
    <>
      <h3>General</h3>
      <ProjectBlock prefs={prefs} onChange={onChange} />
      <CommandOutput prefs={prefs} onChange={onChange} />
      <SettingCard title="Composer">
        <SettingRow title="Enter behaviour" note={`Enter sends; or Enter starts a new line and ${keyLabel("Ctrl+Enter", "composer")} sends; or Enter sends a one-line prompt and ${keyLabel("Ctrl+Enter", "composer")} sends a longer one.`}>
          <select value={prefs.enterBehaviour} aria-label="Enter behaviour" onChange={(event) => onChange({ enterBehaviour: event.target.value as Prefs["enterBehaviour"] })}>
            <option value="enter">Enter sends</option>
            <option value="ctrlEnter">{keyLabel("Ctrl+Enter", "composer")} sends</option>
            <option value="multiline">Enter sends one line, {keyLabel("Ctrl+Enter", "composer")} several</option>
          </select>
        </SettingRow>
        <SettingRow title="Follow-up behaviour" note="A message sent while the agent is working: steer takes it into the running turn now, queue starts the next turn with it.">
          <select value={prefs.followUp} aria-label="Follow-up behaviour" onChange={(event) => onChange({ followUp: event.target.value as Prefs["followUp"] })}>
            <option value="steer">Steer</option>
            <option value="queue">Queue</option>
          </select>
        </SettingRow>
        <SwitchRow title="Prevent sleep while running" note="Keeps the machine from sleeping while a turn runs." checked={prefs.preventSleep} onChange={(value) => onChange({ preventSleep: value })} />
        <SwitchRow title="Open documents beside the chat" note="A document, PDF or image the agent creates opens in a tab beside the chat." checked={prefs.openArtifacts} onChange={(value) => onChange({ openArtifacts: value })} />
        <SwitchRow title="Long pastes become attachments" note="2,000 characters or 40 lines: a file in Ask, a block after your words in Work." checked={prefs.pasteAsFile} onChange={(value) => onChange({ pasteAsFile: value })} />
        <SwitchRow title="Offer Deny on command approvals" note="Refuse one command and let the turn go on, where only Allow once and Stop the turn were offered." checked={prefs.shellApprovalDeny} onChange={(value) => onChange({ shellApprovalDeny: value })} />
        <SettingRow title="Text size" note={`${shortcutLabel("fontBigger")} bigger, ${shortcutLabel("fontSmaller")} smaller, ${shortcutLabel("fontReset")} back to 100%.`}>
          <span className="setting-value">{Math.round(prefs.fontScale * 100)}%</span>
          <input type="range" min={0.75} max={2} step={0.05} value={prefs.fontScale} aria-label="Text size" onChange={(event) => onChange({ fontScale: Number(event.target.value) })} />
        </SettingRow>
      </SettingCard>
      {bridge.git.available() ? <QuickEntry prefs={prefs} onChange={onChange} /> : null}
    </>
  );
}

/**
 * Settings › General › Quick Entry (DESKTOP_PARITY_CLAUDE §4.2), the desktop app's only: a question from
 * anywhere through a system-wide shortcut, and the app kept in the tray when its window closes. Both off
 * by default. The main process says whether the shortcut was taken, and why not.
 */
function QuickEntry({ prefs, onChange }: Pick<SettingsProps, "prefs" | "onChange">) {
  const [status, setStatus] = useState<bridge.QuickStatus | null>(null);
  const [capturing, setCapturing] = useState(false);
  useEffect(() => {
    let current = true;
    // After the main process has taken the new values in (prefs/write, then the shortcut registered).
    const timer = setTimeout(() => bridge.quickStatus().then((answer) => current && setStatus(answer)).catch(() => {}), 250);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [prefs.quickEntry, prefs.quickEntryShortcut]);
  return (
    <SettingCard title="Quick Entry" className="quick-entry">
      <SwitchRow title={`Ask a quick question from any app with ${keyLabel(prefs.quickEntryShortcut)}`} note="A small box opens above your windows; Enter asks it in Ask."
        checked={prefs.quickEntry} onChange={(value) => onChange({ quickEntry: value })} />
      <SettingRow title="Quick Entry shortcut" note="Press the keys to change it.">
        <input readOnly value={capturing ? "Press the keys…" : prefs.quickEntryShortcut} aria-label="Quick Entry's shortcut"
          onFocus={() => setCapturing(true)} onBlur={() => setCapturing(false)}
          onKeyDown={(event: ReactKeyboardEvent<HTMLInputElement>) => {
            if (event.key === "Tab") return;
            event.preventDefault();
            const chord = chordOf(event.nativeEvent);
            if (!chord) return;
            onChange({ quickEntryShortcut: chord });
            setCapturing(false);
            event.currentTarget.blur();
          }} />
      </SettingRow>
      {prefs.quickEntry && status?.problem ? <p className="dialog-note warning" role="status">{status.problem}</p> : null}
      {prefs.quickEntry && status?.registered ? <p className="dialog-note" role="status">{status.shortcut} opens the box from any app while Ragon runs. The tray's New question… opens it too.</p> : null}
      <SwitchRow title="Keep Ragon in the tray when its window closes" note="Quick Entry and running turns go on; Quit ends it." checked={prefs.keepInTray} onChange={(value) => onChange({ keepInTray: value })} />
    </SettingCard>
  );
}

/** A size in bytes, for people. */
export function humanBytes(n: number): string {
  if (n >= 1 << 30) return `${(n / (1 << 30)).toFixed(1)} GB`;
  if (n >= 1 << 20) return `${(n / (1 << 20)).toFixed(1)} MB`;
  return `${Math.round(n / 1024)} KB`;
}

/** How long ago a Unix time was, roughly. */
export function ago(seconds: number | null, now: number = Date.now() / 1000): string {
  if (seconds === null) return "never";
  const minutes = Math.max(0, Math.round((now - seconds) / 60));
  if (minutes < 1) return "just now";
  if (minutes < 120) return `${minutes} min ago`;
  const hours = Math.round(minutes / 60);
  return hours < 48 ? `${hours} h ago` : `${Math.round(hours / 24)} days ago`;
}

/** One collection's line of state: documents, chunks, what failed or waits for OCR, the last run, disk. */
export function collectionSummary(c: bridge.DocsCollection): string {
  const n = c.counts;
  const parts = [`${n.indexed} documents`, `${n.chunks} passages${n.embedded < n.chunks ? ` (${n.chunks - n.embedded} not yet searchable by meaning)` : ""}`];
  if (n.pending) parts.push(`${n.pending} waiting`);
  if (n.failed) parts.push(`${n.failed} could not be read`);
  if (n.needs_ocr_pages) parts.push(`${n.needs_ocr_pages} scanned pages without text`);
  parts.push(`last indexed ${ago(c.last_run)}${c.last_status && c.last_status !== "ok" ? ` (${c.last_status})` : ""}`);
  parts.push(humanBytes(c.disk_bytes));
  return parts.join(" · ");
}

/** Settings › Your documents (LOCAL_INDEX §8.3): the folders the agent can search, their state, and changing them. */
function Documents({ notice }: { notice: (error: unknown) => void }) {
  const [status, setStatus] = useState<bridge.DocsStatus | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [folder, setFolder] = useState("");
  const [busy, setBusy] = useState(false);
  const load = () => bridge.docs.status().then((answer) => { setStatus(answer); setFailed(null); }).catch((error: unknown) => setFailed(error instanceof Error ? error.message : String(error)));
  useEffect(() => {
    void load();
    // the state changes while indexing runs
    const timer = window.setInterval(() => void load(), 10_000);
    return () => window.clearInterval(timer);
  }, []);
  const act = (work: Promise<unknown>) => {
    setBusy(true);
    work.then(load).catch(notice).finally(() => setBusy(false));
  };
  const add = (path: string) => {
    if (!path.trim()) return;
    act(bridge.docs.add(path.trim()).then(() => setFolder("")));
  };
  return (
    <>
      <h3>Your documents</h3>
      <p className="dialog-note">Folders the agent can search, in every chat, with citations that open the file. They are indexed on this machine and nothing leaves it; hidden files, ~/.ssh, ~/.config and files named like secrets are never read.</p>
      {failed ? <p className="dialog-note">{failed}</p> : null}
      {status?.runtime_missing ? <p className="dialog-note">Indexing waits: {status.runtime_missing}.</p> : null}
      {status === null && !failed ? <p className="empty small">…</p> : null}
      {status && status.collections.length === 0 ? <p className="empty small">No folders yet.</p> : null}
      <ul className="settings-list documents">
        {status?.collections.map((c) => (
          <li key={c.name}>
            <div><strong>{c.name}</strong> <code>{c.root}</code>{c.enabled ? null : " (off)"}</div>
            <div className="small">{collectionSummary(c)}</div>
            <div className="buttons">
              <button disabled={busy} onClick={() => act(bridge.docs.reindex(c.name))}>Rebuild</button>
              <button className="danger-button" disabled={busy} onClick={() => window.confirm(`Stop searching ${c.root}? Its index (the documents' text) is deleted; the files are not touched.${c.default ? " It is a default folder: it will not be added back." : ""}`) && act(bridge.docs.remove(c.name))}>Remove</button>
            </div>
          </li>
        ))}
      </ul>
      <SettingCard legend="Add a folder">
        <SettingRow title="Full path" stacked>
          <input value={folder} placeholder="/home/you/Documents/contracts" aria-label="Folder to add" onChange={(event) => setFolder(event.target.value)} onKeyDown={(event) => { if (event.key === "Enter") add(folder); }} />
          {bridge.host() === "electron" ? <button disabled={busy} onClick={() => bridge.chooseFolder().then((chosen) => { if (chosen) add(chosen); }).catch(notice)}>Choose…</button> : null}
          <button disabled={busy || !folder.trim()} onClick={() => add(folder)}>Add</button>
        </SettingRow>
      </SettingCard>
    </>
  );
}

/** Where a shortcut works when not everywhere, as its row names it. */
const KEY_PLACE = { terminal: "keyPlaceTerminal", composer: "keyPlaceComposer", approval: "keyPlaceApproval", file: "keyPlaceFile", preview: "keyPlacePreview" } as const satisfies Record<Exclude<KeyAction["context"], "global">, DesktopMessage>;

/** Keyboard shortcuts: the table of §2.19, each binding changeable, a change refused when it clashes in its context. */
/** The keys of `action` after one chip changes: `index` null adds one, a chord replaces the chip at `index`, null removes it (R34). */
export function changedKeys(keys: string[], index: number | null, chord: string | null): string[] {
  if (index === null) return chord ? [...keys, chord] : keys;
  if (chord === null) return keys.filter((_, at) => at !== index);
  return keys.map((key, at) => (at === index ? chord : key));
}

function Shortcuts({ prefs, onChange }: SettingsProps) {
  const { locale, text } = useDesktopText();
  const [query, setQuery] = useState("");
  const [byKeys, setByKeys] = useState(false);
  const [recordingSearch, setRecordingSearch] = useState(false);
  const [recording, setRecording] = useState<{ id: string; index: number | null } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const actions = useMemo(() => KEYMAP.map((action) => ({ ...action, keys: (prefs.keyOverrides[action.id] as string[] | undefined) ?? action.keys, words: commandText(action, locale) })), [prefs.keyOverrides, locale]);
  const shown = actions.filter((action) => {
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return byKeys ? action.keys.some((key) => key.toLowerCase() === q) : `${action.words.label} ${action.words.group}`.toLowerCase().includes(q);
  });

  const store = (action: KeyAction, keys: string[]) => {
    const next = { ...prefs.keyOverrides, [action.id]: keys };
    const trial = KEYMAP.map((entry) => ({ ...entry, keys: (next[entry.id] as string[] | undefined) ?? entry.keys }));
    const clash = conflicts(trial);
    if (clash.length) {
      const chord = keys[keys.length - 1];
      // English names the clash as the keymap's rule does, by the ids; another language names the other action.
      const other = locale && locale !== "en" ? trial.find((entry) => entry.id !== action.id && entry.context === action.context && entry.keys.some((key) => key.toLowerCase() === chord?.toLowerCase())) : undefined;
      setProblem(text("keyTaken").replace("{key}", () => chord).replace("{action}", () => (other ? commandText(other, locale).label : clash[0])));
      return false;
    }
    setProblem(null);
    onChange({ keyOverrides: next });
    return true;
  };

  const record = (action: KeyAction & { keys: string[] }, index: number | null, event: ReactKeyboardEvent<HTMLButtonElement>) => {
    event.preventDefault();
    event.stopPropagation();
    if (event.key === "Escape" && !event.ctrlKey && !event.altKey && !event.shiftKey) return setRecording(null);
    const chord = chordOf(event);
    if (!chord) return;
    if (store(action, changedKeys(action.keys, index, chord))) setRecording(null);
  };

  const reset = (id: string) => {
    const next = { ...prefs.keyOverrides };
    delete next[id];
    onChange({ keyOverrides: next });
  };

  return (
    <>
      <h3>{shortcutsTitle(locale)}</h3>
      <div className="shortcut-search">
        <div className="settings-search shortcut-find">
          <Icon name="search" size={16} />
          <input type="search" value={query} placeholder={text("searchShortcuts")} aria-label={text("searchShortcuts")}
            onChange={(event) => { setQuery(event.target.value); setByKeys(false); }} />
        {recordingSearch
          ? <button className="recording" autoFocus aria-label={text("recordKeys")} aria-pressed="true" onBlur={() => setRecordingSearch(false)} onKeyDown={(event) => {
            event.preventDefault();
            event.stopPropagation();
            if (event.key === "Escape" && !event.ctrlKey && !event.altKey && !event.shiftKey) return setRecordingSearch(false);
            const chord = chordOf(event);
            if (!chord) return;
            setQuery(chord);
            setByKeys(true);
            setRecordingSearch(false);
          }}>{text("pressKeys")}</button>
          : <button className="icon" aria-label={text("recordKeys")} title={text("searchByKeys")} aria-pressed="false" onClick={() => setRecordingSearch(true)}><Icon name="keyboard" size={16} /></button>}
        </div>
        {Object.keys(prefs.keyOverrides).length ? <button className="link-button" onClick={() => onChange({ keyOverrides: {} })}>{text("resetAllKeys")}</button> : null}
      </div>
      {problem ? <div className="notice">{problem}</div> : null}
      {shown.length ? null : <p className="empty small">{text("noShortcutMatches")}</p>}
      {[...new Set(shown.map((action) => action.words.group))].map((group) => (
        <fieldset key={group} className="setting-card" aria-label={group}>
          <h4 className="setting-card-title">{group}</h4>
          <div className="setting-rows table-card">
            <table className="shortcut-table">
              <tbody>
                {shown.filter((action) => action.words.group === group).map((action) => {
                  const start = (index: number | null) => { setProblem(null); setRecording({ id: action.id, index }); };
                  const recorder = (index: number | null) => (
                    <button key="recorder" className="recording" autoFocus onKeyDown={(event) => record(action, index, event)} onBlur={() => setRecording(null)}>{text("pressNewKeys")}</button>
                  );
                  const adding = recording?.id === action.id && recording.index === null;
                  // The row's own buttons stand on its first line, before the bin of that line's key.
                  const own = (
                    <>
                      {prefs.keyOverrides[action.id] ? <button className="icon" aria-label={text("resetKeys")} title={text("resetKeysHint")} onClick={() => reset(action.id)}><Icon name="undo" size={16} /></button> : null}
                      <button className="icon" aria-label={text(action.keys.length ? "addKey" : "setKey")} title={text(action.keys.length ? "addKey" : "setKey")} onClick={() => start(null)}><Icon name="plus" size={16} /></button>
                    </>
                  );
                  return (
                    <tr key={action.id} className={action.status === "planned" ? "planned" : ""}>
                      <td>
                        <span className="setting-title">{action.words.label}{action.status === "planned" ? <span className="planned-note"> (not yet in this build)</span> : null}{action.context !== "global" ? <span className="planned-note"> — {text(KEY_PLACE[action.context])}</span> : null}</span>
                        <span className="setting-note">{noteText(action, locale)}</span>
                      </td>
                      <td className="shortcut-keys">
                        {action.keys.map((key, index) => (
                          <div key={key} className="key-line">
                            {recording?.id === action.id && recording.index === index ? recorder(index) : (
                              <>
                                <span className="key-chip"><kbd>{keyLabel(key, action.context)}</kbd></span>
                                <button className="icon" aria-label={text("editKey")} title={text("editThisKey").replace("{key}", () => keyLabel(key, action.context))} onClick={() => start(index)}><Icon name="pencil" size={16} /></button>
                              </>
                            )}
                            <span className="key-tools">
                              {index === 0 ? own : null}
                              <button className="icon" aria-label={text("deleteKey")} title={text("deleteThisKey").replace("{key}", () => keyLabel(key, action.context))} onClick={() => store(action, changedKeys(action.keys, index, null))}><Icon name="trash" size={16} /></button>
                            </span>
                          </div>
                        ))}
                        {adding ? <div className="key-line">{recorder(null)}</div>
                          : action.keys.length ? null : <div className="key-line"><span className="key-chip planned-note">{text("noKey")}</span><span className="key-tools">{own}</span></div>}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </fieldset>
      ))}
    </>
  );
}

/** A path as text with a Change button, which opens the field: Enter or leaving it saves, Escape does not. */
function PathControl({ value, unset, placeholder, label, change, onSave }: { value: string | null; unset: string; placeholder: string; label: string; change: string; onSave: (path: string | null) => void }) {
  const [draft, setDraft] = useState<string | null>(null);
  const save = () => {
    if (draft !== null && draft.trim() !== (value ?? "")) onSave(draft.trim() || null);
    setDraft(null);
  };
  if (draft === null) return <><code className="setting-path">{value || unset}</code><button aria-label={change} onClick={() => setDraft(value ?? "")}>Change</button></>;
  return (
    <input autoFocus value={draft} placeholder={placeholder} aria-label={label} onChange={(event) => setDraft(event.target.value)} onBlur={save}
      onKeyDown={(event) => {
        if (event.key === "Enter") save();
        if (event.key === "Escape") { event.preventDefault(); setDraft(null); }
      }} />
  );
}

function Worktrees(props: SettingsProps) {
  return (
    <>
      <h3>Worktrees</h3>
      <SettingCard title="General">
        <SettingRow title="Worktree root" note="Where new worktrees go; kept in config.toml, shared with ragon's /worktree.">
          <PathControl value={props.worktrees.root} unset="~/.ragon/worktrees" placeholder="~/.ragon/worktrees" label="Worktree root" change="Change the worktree root" onSave={(path) => props.onWorktree("git-worktree-root", path)} />
        </SettingRow>
        <SwitchRow title="Automatically delete old worktrees" note="Never a pinned, running or permanent one; a snapshot is kept."
          checked={props.worktrees.autoCleanup} onChange={(value) => props.onWorktree("worktree-auto-cleanup-enabled", value)} />
        <SettingRow title="Auto-delete limit" note="The most recent worktrees kept.">
          <input type="number" min={1} max={200} value={props.worktrees.keep} aria-label="Auto-delete limit" onChange={(event) => Number(event.target.value) > 0 && props.onWorktree("worktree-keep-count", Math.floor(Number(event.target.value)))} />
        </SettingRow>
        <SwitchRow title="Count across all repositories" note="Keep the most recent worktrees over every repository, not per repository."
          checked={props.worktrees.acrossRepos} onChange={(value) => props.onWorktree(ACROSS_REPOS_KEY, value)} />
      </SettingCard>
      {bridge.git.available() ? <WorktreeList folders={props.projectFolders ?? NO_FOLDERS} root={props.worktrees.root} /> : null}
    </>
  );
}

const NO_FOLDERS: string[] = [];

/** The worktrees Ragon made for the projects in the sidebar, the newest first; names only, no paths. */
function WorktreeList({ folders, root }: { folders: string[]; root: string | null }) {
  const [list, setList] = useState<bridge.ManagedWorktree[] | null>(null);
  // The folders by what they are, not by the array that holds them, which is new at every render.
  const key = folders.join("\n");
  const load = useCallback(() => {
    // A folder that is gone or is no repository has none.
    void Promise.all(key.split("\n").filter(Boolean).map((folder) => bridge.worktrees.list(folder, root).catch(() => [])))
      .then((lists) => setList(cleanupPool(lists).sort((a, b) => (b.modified ?? 0) - (a.modified ?? 0))));
  }, [key, root]);
  useEffect(load, [load]);
  if (!list) return null;
  return (
    <SettingCard title="Your worktrees" action={<button className="icon" aria-label="Refresh" title="Refresh" onClick={load}><Icon name="refresh" size={16} /></button>}>
      {list.length ? list.map((entry) => <SettingRow key={entry.root} title={entry.branch ?? `At ${entry.headSha.slice(0, 8)}`} note={`From ${entry.sourceRoot.split(/[\\/]/).filter(Boolean).pop() ?? "a project"}`} />)
        : <p className="empty small">No worktrees yet.</p>}
    </SettingCard>
  );
}

function Profile({ who }: { who: { name: string; line: string } | null }) {
  const [data, setData] = useState<bridge.Insights | null | "loading">("loading");
  useEffect(() => {
    bridge.insights().then(setData).catch(() => setData(null));
  }, []);
  // The person first, whatever the session files hold.
  const head = (
    <header className="profile-head">
      <span className="profile-avatar" aria-hidden="true">{(who?.name ?? "R").slice(0, 1).toUpperCase()}</span>
      <h3>{who?.name ?? "Profile"}</h3>
      {who ? <p className="profile-handle">{who.line}</p> : null}
    </header>
  );
  if (data === "loading") return <>{head}<p className="empty small">Reading the session files…</p></>;
  if (!data?.sessions) {
    return <>{head}<div className="profile-empty"><RagonMark size={72} /><p>No session files were found.</p><p>Your numbers show here after the first session on this machine.</p></div></>;
  }
  const days = (n: number) => `${n.toLocaleString()} day${n === 1 ? "" : "s"}`;
  const rows: [string, string][] = [
    [data.sessions.toLocaleString(), `Sessions, on ${days(data.days)}`],
    [data.lifetimeTokens.toLocaleString(), "Tokens, all time"],
    data.peakDay ? [data.peakDay.day, `Busiest day, ${data.peakDay.tokens.toLocaleString()} tokens`] : ["–", "Busiest day"],
    [data.currentStreak ? days(data.currentStreak) : "–", `Streak now, ${days(data.longestStreak)} at the longest`],
    [data.longestSession ? `${data.longestSession.minutes.toLocaleString()} minutes` : "–", "Longest session"],
  ];
  return (
    <>
      {head}
      <dl className="stat-strip">{rows.map(([value, label]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
      <p className="dialog-note">Read from the sessions kept on this machine; nothing is sent anywhere.</p>
    </>
  );
}

/** The notification settings, a block of General (R29). The desktop decides whether notifications show at all; the button shows one now. */
function NotificationsBlock({ prefs, onChange }: Pick<SettingsProps, "prefs" | "onChange">) {
  return (
    <SettingCard title="On this computer">
      <SettingRow title="Turn completion notifications" note="When a chat's turn ends: never, only while the window is not in front, or always.">
        <select value={prefs.notifyTurns} aria-label="Turn completion notifications" onChange={(event) => onChange({ notifyTurns: event.target.value as Prefs["notifyTurns"] })}>
          <option value="never">Never</option>
          <option value="unfocused">Only when unfocused</option>
          <option value="always">Always</option>
        </select>
      </SettingRow>
      <SwitchRow title="Permission notifications" note="When it waits for an approval and the window is not in front."
        checked={prefs.notifyApprovals} onChange={(value) => onChange({ notifyApprovals: value })} />
      <SwitchRow title="Question notifications" note="When it asks a question and the window is not in front."
        checked={prefs.notifyQuestions ?? prefs.notifyApprovals} onChange={(value) => onChange({ notifyQuestions: value })} />
      <SettingRow title="Send a test notification" note="Titled with the chat's name; silent, Ragon has no sounds of its own. A click shows its chat.">
        <button onClick={() => void bridge.testNotification()}>Send a test notification</button>
      </SettingRow>
    </SettingCard>
  );
}

const THEME_LABELS: Record<ThemeChoice, string> = { system: "System", light: "Light", dark: "Dark" };

/** One colour of the theme: a round swatch and its value in a pill; the whole pill opens the picker. */
function ColourRow({ title, name, note, value, onChange }: { title: string; name: string; note: string; value: string; onChange: (value: string) => void }) {
  return (
    <SettingRow title={title} note={note}>
      <label className="colour-pill"><input type="color" value={value} aria-label={name} onChange={(event) => onChange(event.target.value)} />{value}</label>
    </SettingRow>
  );
}

/** One font of the theme: the system's own, one that comes with Ragon, or another by its name. */
function FontRow({ title, value, fonts, onChange }: { title: string; value: string | undefined; fonts: [string, string][]; onChange: (value: string | undefined) => void }) {
  const [naming, setNaming] = useState(false);
  const other = naming || Boolean(value && !fonts.some(([font]) => font === value));
  return (
    <SettingRow title={title}>
      {other ? <input key={value ?? ""} autoFocus={naming} defaultValue={value ?? ""} placeholder="The font's name" aria-label={`${title}, by name`}
        onBlur={(event) => { setNaming(false); onChange(event.target.value.trim() || undefined); }} /> : null}
      <select value={other ? "other" : value ?? ""} aria-label={title} onChange={(event) => {
        if (event.target.value === "other") return setNaming(true);
        setNaming(false);
        onChange(event.target.value || undefined);
      }}>
        <option value="">System</option>
        {fonts.map(([font, name]) => <option key={font} value={font}>{name}</option>)}
        <option value="other">Other…</option>
      </select>
    </SettingRow>
  );
}

/**
 * Appearance: the theme (System follows the system's, live), then the accent, canvas and text
 * colours of the theme shown and the fonts of both; a theme is a small JSON file.
 */
function AppearancePage({ prefs, onChange, notice, language }: SettingsProps) {
  const { text } = useDesktopText();
  const themeFile = useRef<HTMLInputElement>(null);
  // Open at first when what it hides is in use; then the reader's to open and close.
  const [moreOpen] = useState(prefs.appearance.fontUi === READABLE_FONT);
  const shown = useShownTheme();
  const set = (values: Appearance) => onChange({ appearance: cleanAppearance({ ...prefs.appearance, ...values }) });
  // The colours belong to the theme shown: the light set at the top level, the dark one under `dark`.
  const own: AppearanceColours = shown === "dark" ? { accent: prefs.appearance.dark?.accent ?? prefs.appearance.accent, ...prefs.appearance.dark } : prefs.appearance;
  const setColour = (values: AppearanceColours) => (shown === "dark" ? set({ dark: { ...prefs.appearance.dark, ...values } }) : set(values));
  const current = getComputedStyle(document.documentElement);
  const colour = (key: "accent" | "canvas" | "text", token: string) => own[key] ?? (current.getPropertyValue(token).trim() || "#000000");
  const exportTheme = () => {
    const blob = new Blob([JSON.stringify({ ragonTheme: 1, ...prefs.appearance }, null, 2)], { type: "application/json" });
    const link = document.createElement("a");
    link.href = URL.createObjectURL(blob);
    link.download = "ragon-theme.json";
    link.click();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  };
  const importTheme = async (file: File | undefined) => {
    if (!file) return;
    try {
      onChange({ appearance: cleanAppearance(JSON.parse(await file.text())) });
    } catch (error) {
      notice(error);
    }
  };
  return (
    <>
      <h3>{text("appearance")}</h3>
      {language ? <DesktopLanguageSetting choice={language.choice} /> : null}
      <SettingCard legend="Mode">
        <SettingRow title="Light or dark" note={prefs.theme === "system" ? `System follows this computer's theme; it is ${shown} now.` : `${THEME_LABELS[prefs.theme]} whatever this computer's theme is.`}>
          <span className="segmented theme-choice" role="radiogroup" aria-label="Mode">
            {(Object.keys(THEME_LABELS) as ThemeChoice[]).map((choice) => (
              <button key={choice} role="radio" aria-checked={prefs.theme === choice} aria-label={THEME_LABELS[choice]} title={THEME_LABELS[choice]} className={`mode-thumbnail ${choice}${prefs.theme === choice ? " selected" : ""}`} onClick={() => onChange({ theme: choice })}>
                <span className={`theme-tile ${choice}`} aria-hidden="true" />
                <span className="thumbnail-name">{THEME_LABELS[choice]}</span>
              </button>
            ))}
          </span>
        </SettingRow>
      </SettingCard>
      <SettingCard legend="Theme">
        <SettingRow title="Theme file" note={`The colours below belong to the ${shown} theme; the ${shown === "dark" ? "light" : "dark"} theme keeps colours of its own${shown === "dark" ? "; the accent is the light theme's unless set here" : ""}.`}>
          <span className="theme-tools">
            <button className="icon" aria-label="Import" title="Import a theme file" onClick={() => themeFile.current?.click()}><Icon name="arrowDown" size={16} /></button>
            <input ref={themeFile} type="file" accept="application/json,.json" hidden aria-label="Import a theme file" onChange={(event) => {
              // Cleared, so the same file picked again after an edit is read again.
              const file = event.target.files?.[0];
              event.target.value = "";
              void importTheme(file);
            }} />
            <button className="icon" aria-label="Copy to a file" title="Copy to a file" onClick={exportTheme}><Icon name="copy" size={16} /></button>
            <button className="icon" aria-label="Back to Ragon's own" title="Back to Ragon's own" onClick={() => onChange({ appearance: {} })}><Icon name="undo" size={16} /></button>
          </span>
        </SettingRow>
        <ColourRow title="Accent" name="Accent colour" note="Links, focus and selection." value={colour("accent", "--accent")} onChange={(accent) => setColour({ accent })} />
        <ColourRow title="Background" name="Background colour" note="The page behind the chat." value={colour("canvas", "--canvas")} onChange={(canvas) => setColour({ canvas })} />
        <ColourRow title="Foreground" name="Foreground colour" note="The text." value={colour("text", "--text")} onChange={(text) => setColour({ text })} />
        <FontRow title="Interface font" value={prefs.appearance.fontUi} fonts={[["Inter, sans-serif", "Inter"], [READABLE_FONT, "Atkinson Hyperlegible"]]} onChange={(fontUi) => set({ fontUi })} />
        <FontRow title="Code font" value={prefs.appearance.fontCode} fonts={[['"JetBrains Mono", monospace', "JetBrains Mono"]]} onChange={(fontCode) => set({ fontCode })} />
      </SettingCard>
      <details className="setting-more" open={moreOpen}>
        <summary>Advanced<Icon name="chevronRight" size={14} /></summary>
        <SettingCard>
          <SwitchRow title="A font made for reading" note="Atkinson Hyperlegible, its letters hard to mistake for each other."
            checked={prefs.appearance.fontUi === READABLE_FONT} onChange={(value) => set({ fontUi: value ? READABLE_FONT : undefined })} />
        </SettingCard>
      </details>
    </>
  );
}

export const APPROVAL_POLICIES: { value: string; label: string }[] = [
  { value: "on-request", label: "On request" },
  { value: "never", label: "Never ask" },
];
export const SANDBOX_MODES: { value: string; label: string }[] = [
  { value: "read-only", label: "Read only" },
  { value: "workspace-write", label: "Workspace write" },
  { value: "danger-full-access", label: "Full access" },
];
export const WEB_SEARCH_MODES: { value: string; label: string }[] = [
  { value: "disabled", label: "Disabled" },
  { value: "cached", label: "Cached" },
  { value: "live", label: "Live" },
];

/** The value config.toml holds for `key`, when it is one of the choices; else the default. */
export function configChoice(config: Record<string, unknown>, key: string, choices: { value: string }[], fallback: string): string {
  const value = config[key];
  return typeof value === "string" && choices.some((choice) => choice.value === value) ? value : fallback;
}

/** Settings › Configuration (R32): the agent's defaults in config.toml, shared with ragon; only keys our engine reads. */
function Configuration({ readConfig, writeConfig, notice }: SettingsProps) {
  const [config, setConfig] = useState<Record<string, unknown> | null>(null);
  const load = useCallback(() => readConfig().then(setConfig).catch((error) => { setConfig(null); notice(error); }), [readConfig, notice]);
  useEffect(() => { void load(); }, [load]);
  const write = (key: string, value: string) => writeConfig(key, value).then(load).catch(notice);
  const select = (label: string, note: string, key: string, choices: { value: string; label: string }[], fallback: string) => (
    <SettingRow title={label} note={note}>
      <select aria-label={label} value={config ? configChoice(config, key, choices, fallback) : fallback} disabled={!config} onChange={(event) => void write(key, event.target.value)}>
        {choices.map((choice) => <option key={choice.value} value={choice.value}>{choice.label}</option>)}
      </select>
    </SettingRow>
  );
  return (
    <>
      <h3>Configuration</h3>
      <div className="page-subtitle">
        <p>What a new chat starts from, shared with ragon.</p>
        <button className="quiet-link" onClick={() => bridge.openConfig().catch(notice)}>Open config.toml<Icon name="externalLink" size={14} /></button>
      </div>
      <SettingCard>
        {select("Approval policy", "When the agent asks before it acts.", "approval_policy", APPROVAL_POLICIES, "on-request")}
        {select("Sandbox settings", "What a command may touch. With airgapped on, Full access is refused.", "sandbox_mode", SANDBOX_MODES, "workspace-write")}
        {select("Web search", "With airgapped on, web search stays off whatever is chosen here.", "web_search", WEB_SEARCH_MODES, "cached")}
      </SettingCard>
    </>
  );
}

function CommandReview({ prefs, onChange }: SettingsProps) {
  return (
    <>
      <h3>Command review</h3>
      <p>These choices apply when you start a new Work task.</p>
      <SettingCard>
        <SettingRow title="Reviewer" note="Who receives approval requests.">
          <select aria-label="Reviewer" value={prefs.commandReviewer} onChange={(event) => onChange({ commandReviewer: event.target.value as Prefs["commandReviewer"] })}>
            <option value="default">Use agent default</option>
            <option value="user">Ask me</option>
          </select>
        </SettingRow>
        <SettingRow title="When to ask" note="When to request approval under the task’s permissions.">
          <select aria-label="When to ask" value={prefs.commandApprovalPolicy} onChange={(event) => onChange({ commandApprovalPolicy: event.target.value as Prefs["commandApprovalPolicy"] })}>
            <option value="default">Use agent default</option>
            <option value="on-request">On request</option>
            <option value="untrusted">For untrusted commands</option>
            <option value="never">Never ask</option>
          </select>
        </SettingRow>
      </SettingCard>
    </>
  );
}

function Personalization(props: SettingsProps) {
  const { notice } = props;
  const [text, setText] = useState("");
  const [saved, setSaved] = useState(false);
  const [editing, setEditing] = useState(false);
  // Edit waits for the file: before it is read (or when reading failed) the box would be empty, and saving it would erase the file.
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    bridge.readPersonal().then((answer) => {
      setText(answer?.text ?? "");
      setLoaded(true);
    }).catch(notice);
  }, [notice]);
  return (
    <>
      <h3>Personalization</h3>
      <MemoryBlock {...props} />
      <SettingCard title="Custom instructions">
        <SettingRow title="Personal instructions" note={saved ? "Saved. New chats read it." : "What every chat on this machine reads, before a project's own instructions."}>
          <button aria-label="Edit the personal instructions" disabled={!loaded} onClick={() => setEditing(true)}>{text ? "Edit" : "Write"}</button>
        </SettingRow>
      </SettingCard>
      {editing ? <TextDialog title="Personal instructions" note="Every chat on this machine reads these, before a project's own." value={text} placeholder="For example: answer in British English; prefer small commits."
        onSave={(next) => void bridge.writePersonal(next).then(() => { setText(next); setSaved(true); setEditing(false); }).catch(notice)} onClose={() => setEditing(false)} /> : null}
    </>
  );
}

/** How a node is called on the page: its name, else the start of its id (never its address). */
function nodeLabel(node: { name: string; id: string }): string {
  return node.name || (node.id ? `node ${node.id.slice(0, 8)}` : "a node with no name");
}

/**
 * Settings › Node: the Ragon nodes on the network (`ragon node list`), the one in use marked,
 * and Use for another (`ragon node use <name>`). Names only: nothing here takes or shows an address.
 * The list is browsed when the page opens and on Refresh, never at start-up.
 */
/** What is set up in a terminal, folded away: the page itself stays in plain words. */
function SetUp({ commands }: { commands: string[] }) {
  return (
    <details className="setting-more in-card">
      <summary>How to set up<Icon name="chevronRight" size={14} /></summary>
      <p className="setting-note">In a terminal on this machine:</p>
      <ul>{commands.map((command) => <li key={command}><code>{command}</code></li>)}</ul>
    </details>
  );
}

/** A longer text of a setting, written in a dialog of its own; what is typed is asked about before it is dropped. */
function TextDialog({ title, note, value, placeholder, onSave, onClose }: { title: string; note: string; value: string; placeholder: string; onSave: (text: string) => void; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [text, setText] = useState(value);
  useEffect(() => { dialog.current?.showModal?.(); }, []);
  const leave = () => { if (text === value || window.confirm("Close without saving what you wrote?")) onClose(); };
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || !dialog.current?.open) return;
      // Focus can be on the document body after a click on the dialog note.
      event.stopPropagation();
      if (event.isComposing) return;
      // Chromium can make consecutive native cancel events non-cancelable.
      event.preventDefault();
      leave();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [leave]);
  return (
    <dialog ref={dialog} className="dialog ssh-add-dialog text-dialog" aria-label={title}
      onCancel={(event) => { event.preventDefault(); leave(); }}
      onClose={onClose}>
      <h2>{title}</h2>
      <p className="dialog-note">{note}</p>
      <textarea rows={12} aria-label={title} value={text} placeholder={placeholder} onChange={(event) => setText(event.target.value)} />
      <div className="buttons dialog-buttons">
        <button type="button" onClick={leave}>Cancel</button>
        <button type="button" onClick={() => onSave(text)}>Save</button>
      </div>
    </dialog>
  );
}

/** A read-only status of the messenger bridges or the paired devices, from the launcher's own commands. */
function StatusBlock({ kind, title, note, commands, notice }: { kind: "messengers" | "devices"; title: string; note: string; commands: string[]; notice: (error: unknown) => void }) {
  const [text, setText] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const load = useCallback(() => {
    setBusy(true);
    bridge.statusText(kind).then(setText).catch((error) => { setText(null); notice(error); }).finally(() => setBusy(false));
  }, [kind, notice]);
  useEffect(load, [load]);
  return (
    <SettingCard title={title} className="settings-block">
      <SettingRow title="Status" note={note}>
        {bridge.git.available() && !busy ? <button onClick={load}>Refresh</button> : null}
      </SettingRow>
      {bridge.git.available() && (text !== null || !busy) ? <pre className="status-text" aria-label={`${title} status`}>{text ?? "No status."}</pre> : null}
      <SetUp commands={commands} />
    </SettingCard>
  );
}

/** Settings › Notifications (owner answer 12): this window's notices, and the messenger bridges that reach a phone. */
function NotificationsPage(props: SettingsProps) {
  return (
    <>
      <h3>Notifications</h3>
      <NotificationsBlock prefs={props.prefs} onChange={props.onChange} />
      <StatusBlock kind="messengers" title="Messenger bridges" notice={props.notice}
        note="Signal, Telegram and Discord reach the agent from a phone and get its answers and questions back. Each pairs with one account; strangers are ignored."
        commands={["ragon signal setup", "ragon chat pair telegram", "ragon chat discord setup", "ragon chat status"]} />
    </>
  );
}

const CONNECTION_PANES = [
  ["computer", "Computer"],
  ["devices", "Devices"],
  ["ssh", "SSH"],
] as const;

/** Settings › Connections (owner answer 12): the nodes, the paired devices and remote access. */
function ConnectionsPage({ notice, prefs, onChange, onClose, connection, setConnection }: SettingsProps) {
  const pane = connection?.pane;
  const [awakeAvailable, setAwakeAvailable] = useState(false);
  useEffect(() => {
    let open = true;
    bridge.remoteAwakeAvailable().then((available) => {
      if (open) setAwakeAvailable(available);
    }).catch(() => {
      if (open) setAwakeAvailable(false);
    });
    return () => { open = false; };
  }, []);
  return (
    <>
      <h3>Connections</h3>
      {pane ? (
        <nav className="settings-nav" aria-label="Connection panes">
          {CONNECTION_PANES.map(([id, label]) => (
            <button key={id} type="button" aria-current={pane === id ? "page" : undefined} onClick={() => setConnection?.({ pane: id })}>{label}</button>
          ))}
        </nav>
      ) : null}
      {(!pane || pane === "computer") && awakeAvailable ? <SwitchRow title="Keep computer awake"
        note="Keeps this computer available for remote connections while Ragon is running and plugged in."
        checked={prefs.keepRemoteAwake} onChange={(value) => onChange({ keepRemoteAwake: value })} /> : null}
      {!pane || pane === "computer" ? <NodePage notice={notice} /> : null}
      {!pane || pane === "ssh" ? <SshConnectionsPane notice={notice} /> : null}
      {connection?.addAlias !== undefined ? (
        <AddSshDialog alias={connection.addAlias} onClose={() => setConnection?.({ pane: "ssh" })} />
      ) : null}
      {!pane || pane === "devices" ? <RemoteSessions notice={notice} onClose={onClose} /> : null}
      {!pane || pane === "devices" ? (
        <StatusBlock kind="devices" title="Pairing and remote access" notice={notice}
          note="A phone or another computer signs in to this machine's web page by a pairing code you can revoke. A node elsewhere on the internet joins with a remote code."
          commands={["ragon web pair", "ragon web devices", "ragon web revoke <device>", "ragon node remote join --code <code>"]} />
      ) : null}
    </>
  );
}

function SshConnectionsPane({ notice }: { notice: (error: unknown) => void }) {
  const [connections, setConnections] = useState<bridge.SshConnection[] | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let current = true;
    bridge.sshConnections.list().then((rows) => {
      if (current) setConnections(rows);
    }).catch((error) => {
      if (current) notice(error);
    });
    return () => { current = false; };
  }, [notice]);

  const update = async (alias: string, choice: "enabled" | "removed" | "listed") => {
    setBusy(true);
    try {
      await bridge.sshConnections.update(alias, choice);
      // A host shown again needs what OpenSSH says about it, so the list is read afresh.
      if (choice === "listed") return setConnections(await bridge.sshConnections.list());
      setConnections((rows) => rows?.map((row) => row.alias !== alias ? row
        : choice === "removed" ? { ...row, enabled: false, removed: true } : { ...row, enabled: true }) ?? null);
    } catch (error) {
      notice(error);
    } finally {
      setBusy(false);
    }
  };

  if (!connections) return null;
  const listed = connections.filter((row) => !row.removed);
  const removed = connections.filter((row) => row.removed);
  return (
    <SettingCard legend="SSH">
      {listed.length === 0 ? <p className="empty small">No OpenSSH aliases.</p> : (
        <table className="shortcut-table" aria-label="SSH connections">
          <thead><tr><th>Alias</th><th>OpenSSH settings</th><th>Actions</th></tr></thead>
          <tbody>{listed.map(({ alias, enabled, endpoint }) => (
            <tr key={alias}>
              <th scope="row">{alias}</th>
              <td>{endpoint
                ? <>{endpoint.user}@{endpoint.hostname} · Port {endpoint.port}{endpoint.proxyJump && ` · Jump host ${endpoint.proxyJump}`}</>
                : "OpenSSH could not resolve this alias."}</td>
              <td>
                <button type="button" disabled={busy || enabled || !endpoint} onClick={() => void update(alias, "enabled")}>{enabled ? "Enabled" : "Enable"}</button>
                <button type="button" disabled={busy} onClick={() => void update(alias, "removed")} title="Remove from Ragon">Remove</button>
              </td>
            </tr>
          ))}</tbody>
        </table>
      )}
      {removed.length ? (
        <ul className="ssh-removed" aria-label="Removed hosts">{removed.map(({ alias }) => (
          <li key={alias}>
            <span>{alias}</span>
            <button type="button" disabled={busy} aria-label={`Show ${alias} again`} title="Put it back in the list, not enabled" onClick={() => void update(alias, "listed")}>Show again</button>
          </li>
        ))}</ul>
      ) : null}
    </SettingCard>
  );
}

function AddSshDialog({ alias, onClose }: { alias: string; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
  }, []);
  return (
    <dialog
      ref={dialog}
      className="dialog ssh-add-dialog"
      aria-label="Add SSH connection"
      onKeyDown={(event) => { if (event.key === "Escape") event.stopPropagation(); }}
      onCancel={(event) => { event.preventDefault(); onClose(); }}
    >
      <h2>Add SSH connection</h2>
      <label className="field">SSH alias<input readOnly value={alias} /></label>
      <p className="dialog-note">The link only names this host. Enable the host in the SSH list to use it; one you removed is under the list, with Show again.</p>
      <button type="button" onClick={onClose}>Close</button>
    </dialog>
  );
}

/** Hooks and Import, which moved here from Customize (owner answer 8): the same panes. */
function CustomizePane(props: SettingsProps) {
  const { page, notice } = props;
  const host = props.customize;
  if (!host) return <p className="empty small">Hooks and Import need the agent's server.</p>;
  return (
    <>
      <h3>{page === "hooks" ? "Hooks" : "Import"}</h3>
      <ExtensionsView embedded client={host.client} listen={host.listen} cwd={host.cwd} tab={page === "hooks" ? "hooks" : "import"} setTab={() => {}} onClose={() => {}} notice={notice} airgapped={host.airgapped} />
    </>
  );
}

function NodePage({ notice }: { notice: (error: unknown) => void }) {
  const [list, setList] = useState<bridge.NodeList | null>(null);
  const [busy, setBusy] = useState(false);
  const [chosen, setChosen] = useState<{ label: string; waiting: boolean } | null>(null);
  const load = useCallback(() => {
    setBusy(true);
    bridge.nodes.list().then(setList).catch(notice).finally(() => setBusy(false));
  }, [notice]);
  useEffect(load, [load]);
  const use = (node: bridge.NodeEntry) => {
    if (!node.choice) return;
    setBusy(true);
    bridge.nodes.use(node.choice)
      .then((said) => {
        setChosen({ label: nodeLabel(node), waiting: /does not answer/.test(said) });
        load();
      })
      .catch((error) => {
        setBusy(false);
        notice(error);
      });
  };
  const client = list?.thisMachine === "client";
  return (
    <>
      <h4>Nodes</h4>
      <p className="dialog-note">The Ragon nodes on this network: the machine whose model server this one&apos;s agent uses. A node is chosen by its name; the one chosen is remembered, and found again by name when it moves.</p>
      {list?.thisMachine === "node" ? <p className="dialog-note node-note">This machine is a node: its agent uses the cluster's primary, or its own model server when it has none, so none is chosen here.</p> : null}
      {list?.thisMachine === "configured" ? <p className="dialog-note node-note">This machine is set to use one model server (DREAMFERENCE_VLLM_HOST or vllm_host), so no node is chosen here.</p> : null}
      {list === null ? <p className="empty small">{busy ? "Looking for nodes…" : "No list."}</p> : list.nodes.length === 0 && !list.rememberedAway ? (
        <p className="empty small">No Ragon node answered on this network.</p>
      ) : (
        <table className="shortcut-table nodes" aria-label="Nodes">
          <tbody>
            {list.nodes.map((node) => (
              <tr key={node.id || node.name} className={node.inUse ? "node in-use" : "node"}>
                <td>{nodeLabel(node)}{node.inUse ? <span className="node-current"> · in use</span> : null}</td>
                <td className="planned-note">
                  {node.model ? `${node.model}${node.contextTokens ? ` (${node.contextTokens.toLocaleString()} tokens)` : ""}` : node.state || "not answering"}
                  {node.coding ? "" : " · not a coding model"}
                  {node.version ? ` · Ragon ${node.version}` : ""}
                </td>
                <td className="shortcut-actions">
                  {client && !node.inUse && node.choice ? <button className="link-button" disabled={busy} onClick={() => use(node)}>Use</button> : null}
                </td>
              </tr>
            ))}
            {list.rememberedAway ? (
              <tr className="node in-use away">
                <td>{nodeLabel(list.rememberedAway)}<span className="node-current"> · in use</span></td>
                <td className="planned-note">remembered; did not answer this time</td>
                <td />
              </tr>
            ) : null}
          </tbody>
        </table>
      )}
      {list?.hint ? <p className="dialog-note">{list.hint}</p> : null}
      {chosen ? (
        <p className="dialog-note">
          {`Using ${chosen.label}.`}{chosen.waiting ? " Its model server does not answer right now; Ragon waits for it." : ""} The agent&apos;s server keeps the node it started with until Ragon starts again.{" "}
          <button className="link-button" onClick={() => void bridge.relaunchApp().catch(notice)}>Restart Ragon</button>
        </p>
      ) : null}
      <div className="buttons dialog-buttons">
        <button disabled={busy} onClick={load}>{busy ? "Looking…" : "Refresh"}</button>
      </div>
    </>
  );
}

function Archived({ listArchived, unarchive, notice, removedProjects, restoreProject }: SettingsProps) {
  const [threads, setThreads] = useState<Thread[] | null>(null);
  useEffect(() => {
    listArchived().then(setThreads).catch((error) => { setThreads([]); notice(error); });
  }, [listArchived, notice]);
  return (
    <>
      {removedProjects && removedProjects.length > 0 ? (
        <>
          <h3>Removed projects</h3>
          <div className="setting-rows table-card"><table className="shortcut-table archived">
            <tbody>
              {removedProjects.map((project) => (
                <tr key={project.id}>
                  <td>{project.name}</td>
                  <td className="planned-note">{project.roots.map((root) => root.path.split(/[\\/]/).filter(Boolean).pop()).join(", ") || "no folder"}</td>
                  <td className="shortcut-actions"><button className="link-button" onClick={() => restoreProject?.(project)}>Restore</button></td>
                </tr>
              ))}
            </tbody>
          </table></div>
        </>
      ) : null}
      <h3>Archived chats</h3>
      {threads === null ? <p className="empty small">…</p> : threads.length === 0 ? <div className="setting-rows table-card"><p className="empty small">No archived chats.</p></div> : (
        <div className="setting-rows table-card"><table className="shortcut-table archived">
          <tbody>
            {threads.map((thread) => (
              <tr key={thread.id}>
                <td>{thread.name || thread.preview || "(new chat)"}</td>
                <td className="planned-note">{thread.cwd.split(/[\\/]/).filter(Boolean).pop()} · {new Date(thread.updatedAt * 1000).toLocaleDateString()}</td>
                <td className="shortcut-actions"><button className="link-button" onClick={() => unarchive(thread.id).then(() => setThreads((list) => list?.filter((entry) => entry.id !== thread.id) ?? null)).catch(notice)}>Unarchive</button></td>
              </tr>
            ))}
          </tbody>
        </table></div>
      )}
    </>
  );
}

function Git({ prefs, onChange }: SettingsProps) {
  return (
    <>
      <h3>Git</h3>
      <SettingCard>
        <SettingRow title="Branch prefix" note="Create branch here starts the name with it.">
          <input defaultValue={prefs.branchPrefix} aria-label="Branch prefix" onBlur={(event) => onChange({ branchPrefix: event.target.value.trim() })} />
        </SettingRow>
        <SwitchRow title="Always force push" note="Pushes use --force-with-lease, which refuses to overwrite work you have not seen."
          checked={prefs.forcePush} onChange={(value) => onChange({ forcePush: value })} />
        <SwitchRow title="Create draft pull requests" note="Create pull request starts with the draft box ticked."
          checked={prefs.draftPullRequests} onChange={(value) => onChange({ draftPullRequests: value })} />
        <SettingRow title="Review delivery" note="Where /review puts its findings.">
          <select value={prefs.reviewDelivery} aria-label="Review delivery" onChange={(event) => onChange({ reviewDelivery: event.target.value as Prefs["reviewDelivery"] })}>
            <option value="inline">Inline, in the chat</option>
            <option value="detached">Detached, in a review chat of their own</option>
          </select>
        </SettingRow>
        <SwitchRow title="A pull-request tab" note="Through your GitHub CLI (gh) and its sign-in. Off by default; refused while airgapped is on."
          checked={prefs.pullRequests} onChange={(value) => onChange({ pullRequests: value })} />
        <SettingRow title="Commit instructions" note="Empty: Ragon's own (a summary line in the imperative, then why)." stacked>
          <textarea rows={4} defaultValue={prefs.commitPrompt ?? ""} aria-label="Commit instructions" placeholder="Empty: Ragon's own"
            onBlur={(event) => onChange({ commitPrompt: event.target.value.trim() || null })} />
        </SettingRow>
        <SettingRow title="Pull request instructions" note="Empty: Ragon's own (what changes and why, then how it was tested)." stacked>
          <textarea rows={4} defaultValue={prefs.pullRequestPrompt ?? ""} aria-label="Pull request instructions" placeholder="Empty: Ragon's own"
            onBlur={(event) => onChange({ pullRequestPrompt: event.target.value.trim() || null })} />
        </SettingRow>
      </SettingCard>
    </>
  );
}

/** Where files open and where terminals open (R29), moved here from the page "Project and terminal". */
function ProjectBlock({ prefs, onChange }: Pick<SettingsProps, "prefs" | "onChange">) {
  const [editors, setEditors] = useState<bridge.Editor[]>([]);
  useEffect(() => {
    bridge.listEditors().then(setEditors).catch(() => setEditors([]));
  }, []);
  return (
    <SettingCard title="Files and terminals">
      <SettingRow title="Default file open destination" note="From the review pane and the header's Open.">
        <select value={prefs.editor ?? ""} aria-label="Default file open destination" onChange={(event) => onChange({ editor: event.target.value || null })}>
          <option value="">The system's choice</option>
          {editors.map((editor) => <option key={editor.id} value={editor.id}>{editor.name}</option>)}
        </select>
      </SettingRow>
      <SettingRow title="Default terminal location" note={`Opens with ${shortcutLabel("terminal")} or New tab › Terminal, in the chat's folder, under the composer's permissions.`}>
        <select value={prefs.terminalPlace} aria-label="Default terminal location" onChange={(event) => onChange({ terminalPlace: event.target.value as Prefs["terminalPlace"] })}>
          <option value="panel">Bottom panel</option>
          <option value="tabs">Side panel</option>
        </select>
      </SettingRow>
      <SettingRow title="Terminal shell" note="Empty for your login shell ($SHELL).">
        <PathControl value={prefs.terminalShell} unset="$SHELL" placeholder="/bin/bash" label="Terminal shell" change="Change the terminal shell" onSave={(path) => onChange({ terminalShell: path })} />
      </SettingRow>
      <SwitchRow title="Let the agent read terminal tabs" note="The latest lines of the chat's terminals and the preview's console, passwords and tokens masked; nothing leaves this machine."
        checked={prefs.agentReadsWindow} onChange={(value) => onChange({ agentReadsWindow: value })} />
    </SettingCard>
  );
}

/** How the thread shows a command's output (once the project page's, now General's). */
function CommandOutput({ prefs, onChange }: Pick<SettingsProps, "prefs" | "onChange">) {
  return (
    <SettingCard>
      <SettingRow title="Command output" note="How a command the agent runs shows in the chat.">
        <select value={prefs.commandOutput} aria-label="Command output" onChange={(event) => onChange({ commandOutput: event.target.value as Prefs["commandOutput"] })}>
          <option value="running">Show the output while it runs</option>
          <option value="collapsed">Fold every command</option>
          <option value="hidden">Hide commands</option>
        </select>
      </SettingRow>
    </SettingCard>
  );
}

/** The memory switches in config.toml (Codex's `features.memories` and `[memories]`), and what they mean here. */
export function memorySwitches(config: Record<string, unknown>): { enabled: boolean; use: boolean; generate: boolean; external: boolean } {
  const features = (config.features ?? {}) as Record<string, unknown>;
  const memories = (config.memories ?? {}) as Record<string, unknown>;
  return {
    enabled: features.memories === true,
    use: memories.use_memories !== false,
    generate: memories.generate_memories !== false,
    external: memories.disable_on_external_context !== true,
  };
}

function MemoryBlock({ readConfig, writeConfig, notice, memoryStatus, resetMemories, prefs, onChange }: SettingsProps) {
  const [switches, setSwitches] = useState<ReturnType<typeof memorySwitches> | null>(null);
  const [status, setStatus] = useState<{ v2ConsolidatedThreads: number; v2Ready: boolean } | null>(null);
  useEffect(() => {
    memoryStatus().then(setStatus).catch(() => setStatus(null));
  }, [memoryStatus]);
  const load = () => readConfig().then((config) => setSwitches(memorySwitches(config))).catch((error) => { setSwitches(null); notice(error); });
  useEffect(() => {
    void load();
    // load once when the page opens
  }, []);
  const write = (keyPath: string, value: boolean) => writeConfig(keyPath, value).then(load).catch(notice);
  if (!switches) return <p className="empty small">…</p>;
  return (
    <>
      <h4 className="setting-card-title">Memory</h4>
      <SettingCard>
        <SwitchRow title="Memories" note="Notes the agent keeps between chats, made by this machine's model; nothing leaves it."
          checked={switches.enabled} onChange={(value) => void write("features.memories", value)} />
        <SwitchRow title="New chats use what is remembered" note="Kept in config.toml, shared with ragon."
          checked={switches.use} disabled={!switches.enabled} onChange={(value) => void write("memories.use_memories", value)} />
        <SwitchRow title="Chats add to the memories" note="/memories in a chat turns them off or on for that chat."
          checked={switches.generate} disabled={!switches.enabled} onChange={(value) => void write("memories.generate_memories", value)} />
        <SwitchRow title="Include chats that used the web or an MCP server" note="Off: what came from outside is never remembered."
          checked={switches.external} disabled={!switches.enabled} onChange={(value) => void write("memories.disable_on_external_context", !value)} />
      </SettingCard>
      {bridge.recall.available() ? (
        <SettingCard legend="Earlier questions" className="recall">
          <SwitchRow title="Let the agent search your earlier Ask questions" note="Off by default. Copies stay on this machine, never incognito or archived ones; turning this off deletes them."
            checked={prefs.recallQuestions} onChange={(value) => onChange({ recallQuestions: value })} />
        </SettingCard>
      ) : null}
      {bridge.memoryFiles.available() ? <MemoryFiles notice={notice} /> : null}
      <SettingCard>
        <SettingRow title="Delete the memories" note={status ? `${status.v2ConsolidatedThreads} chat${status.v2ConsolidatedThreads === 1 ? "" : "s"} remembered${status.v2Ready ? "" : "; the memories are still being made"}.` : undefined}>
          <button className="danger-button" aria-label="Delete the memories" onClick={() => window.confirm("Delete everything the agent remembers? This cannot be undone.") && resetMemories().then(() => memoryStatus().then(setStatus)).catch(notice)}><Icon name="trash" size={14} />Delete</button>
        </SettingRow>
      </SettingCard>
    </>
  );
}

/** What the agent remembers, one file at a time (DESKTOP §16 B17): shown, edited, saved. */
function MemoryFiles({ notice }: { notice: (error: unknown) => void }) {
  const [files, setFiles] = useState<bridge.MemoryFile[] | null>(null);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const load = useCallback(() => bridge.memoryFiles.list().then((list) => { setFiles(list); setDrafts({}); }).catch((error) => { setFiles([]); notice(error); }), [notice]);
  useEffect(() => { void load(); }, [load]);
  if (files === null) return null;
  return (
    <SettingCard legend="What the agent remembers" className="memory-files">
      {files.length === 0 ? <SettingRow title="Nothing yet" note="The memories are made from finished chats, a while after they end." /> : files.map((file) => {
        const text = drafts[file.name] ?? file.text;
        const changed = drafts[file.name] !== undefined && drafts[file.name] !== file.text;
        return (
          <div key={file.name} className="setting-row stacked memory-file">
            <label className="field">
              <span><code>{file.name}</code>: {file.about}</span>
              <textarea rows={8} aria-label={file.name} value={text} readOnly={file.cut} spellCheck={false} onChange={(event) => { const value = event.target.value; setDrafts((now) => ({ ...now, [file.name]: value })); }} />
            </label>
            {file.cut ? <p className="dialog-note">Too long to edit here; open it from ~/.ragon/memories/.</p> : (
              <div className="buttons">
                <button disabled={!changed} onClick={() => void bridge.memoryFiles.save(file.name, text).then(() => bridge.memoryFiles.list()).then((list) => {
                  // Only the saved file's draft goes: what is being written in the others stays.
                  setFiles(list);
                  setDrafts(({ [file.name]: _saved, ...rest }) => rest);
                }).catch(notice)}>Save</button>
                <button disabled={!changed} onClick={() => setDrafts(({ [file.name]: _gone, ...rest }) => rest)}>Undo</button>
              </div>
            )}
          </div>
        );
      })}
      {files.length ? <SettingRow title="Correct or forget" note="Edit a line to correct it, or delete it so the agent forgets it. Your edits are read at the next update." /> : null}
    </SettingCard>
  );
}

/** Settings › Browser (DESKTOP_PARITY §2.9, §2.15): the preview tab's sites, developer mode, its data. */
function Browser({ prefs, onChange, notice }: SettingsProps) {
  const [site, setSite] = useState("");
  const sites = Object.entries(prefs.previewSites).sort(([a], [b]) => a.localeCompare(b));
  const set = (host: string, choice: "allow" | "block" | null) => {
    const next = { ...prefs.previewSites };
    if (choice) next[host] = choice;
    else delete next[host];
    onChange({ previewSites: next });
  };
  return (
    <>
      <h3>Browser</h3>
      <p className="dialog-note">The preview tab ({shortcutLabel("previewOpen")}) opens pages on this machine, on the local network and files without asking. A site on the internet asks first; what you chose is kept here. With airgapped on, only this machine is reachable, whatever is allowed. A download always asks where to save it.</p>
      <SettingCard legend="Sites on the internet" className="sites">
        {sites.length === 0 ? <SettingRow title="None yet" note="Every site asks." /> : null}
        {sites.map(([host, choice]) => (
          <SettingRow key={host} title={host}>
            <select aria-label={`${host}: allow or block`} value={choice} onChange={(event) => set(host, event.target.value as "allow" | "block")}>
              <option value="allow">Allow</option>
              <option value="block">Block</option>
            </select>
            <button className="link-button" onClick={() => set(host, null)}>Ask again</button>
          </SettingRow>
        ))}
        <form className="setting-row add-site" onSubmit={(event) => {
          event.preventDefault();
          const host = site.trim().toLowerCase().replace(/^[a-z]+:\/\//, "").split(/[/:?#]/)[0];
          if (host) set(host, "block");
          setSite("");
        }}>
          <input value={site} placeholder="example.com" aria-label="A site to block" onChange={(event) => setSite(event.target.value)} />
          <button type="submit">Block</button>
        </form>
      </SettingCard>
      <SettingCard legend="Developer mode">
        <SwitchRow title="Developer tools for the preview tab" note="For preview tabs opened from now on."
          checked={prefs.previewDevTools} onChange={(value) => onChange({ previewDevTools: value })} />
      </SettingCard>
      <SettingCard legend="Data">
        <SettingRow title="Browsing data" note="The preview's cookies, storage and cache.">
          <button onClick={() => bridge.preview.clear().then(() => notice("The preview's cookies, storage and cache are cleared.")).catch(notice)}>Clear the preview's cookies, storage and cache</button>
        </SettingRow>
      </SettingCard>
    </>
  );
}

/** Settings › Pets (DESKTOP_PARITY §2.15, Phase 3 item 6): the pet on or off, its size, Ragon's mark or a picture of your own. */
/** The word list as the text area shows it (one per line), and back. */
export function wordsFromText(text: string): string[] {
  return [...new Set(text.split("\n").map((line) => line.trim()).filter(Boolean))].slice(0, 200);
}

function Voice({ prefs, onChange }: SettingsProps) {
  const [editing, setEditing] = useState(false);
  const words = prefs.dictationWords.length;
  return (
    <>
      <h3>Voice</h3>
      <SettingCard title="Dictation">
        <SettingRow title="Speak instead of typing" note="Your words go into the message box for you to read first; nothing leaves this machine.">
          <kbd aria-label="Dictation's shortcut">{shortcutLabel("voice") || "No key"}</kbd>
        </SettingRow>
        <SetUp commands={["ragon-admin voice start"]} />
      </SettingCard>
      <SettingCard title="Dictionary">
        <SettingRow title="Words to spell as written" note={words ? `${words.toLocaleString()} word${words === 1 ? "" : "s"}, given to dictation with each recording.` : "Names, paths and symbols dictation should know."}>
          <button aria-label="Manage the words" onClick={() => setEditing(true)}>Manage</button>
        </SettingRow>
      </SettingCard>
      {editing ? <TextDialog title="Words to spell as written" note="One to a line. The first few hundred characters go with each recording." value={prefs.dictationWords.join("\n")} placeholder={"Ragon\nfetcher/client.py\nConnectionError"}
        onSave={(text) => { onChange({ dictationWords: wordsFromText(text) }); setEditing(false); }} onClose={() => setEditing(false)} /> : null}
    </>
  );
}

function Pets({ prefs, onChange, notice }: SettingsProps) {
  return (
    <>
      <h3>Mini &amp; Pets</h3>
      <p className="dialog-note">A small companion above your other windows that shows what the agent is doing: resting, working, waiting for you, done. Click it for a quick question or to open Ragon; drag it anywhere. Super+Alt+P shows or hides it.</p>
      <PetPreview size={prefs.petSize} image={prefs.petImage} />
      <SettingCard>
        <SwitchRow title="Show the pet" checked={prefs.petShown} onChange={(value) => onChange({ petShown: value })} />
        <SettingRow title="Size" note="How large the companion is.">
          <select value={prefs.petSize} aria-label="Pet size" onChange={(event) => onChange({ petSize: event.target.value as Prefs["petSize"] })}>
            {(["small", "medium", "large"] as const).map((size) => <option key={size} value={size}>{size === "small" ? "Mini" : size === "medium" ? "Medium" : "Large"}</option>)}
          </select>
        </SettingRow>
      </SettingCard>
      <fieldset className="setting-card">
        <legend className="setting-card-title">Look</legend>
        <div className="pet-looks">
        <label className="pet-look"><input type="radio" name="pet-look" checked={!prefs.petImage} onChange={() => onChange({ petImage: null })} />
          <span className="pet-picture"><RagonMark size={72} /></span><span className="pet-name">Ragon's ragon</span><span className="setting-note">The faceted one, as in the logo.</span></label>
        <label className="pet-look"><input type="radio" name="pet-look" checked={Boolean(prefs.petImage)} onChange={() => bridge.chooseImage().then((file) => file && onChange({ petImage: file })).catch(notice)} />
          <span className="pet-picture"><Icon name={prefs.petImage ? "smile" : "plus"} size={40} strokeWidth={1.25} /></span><span className="pet-name">A picture of your own</span><span className="setting-note">{prefs.petImage ? prefs.petImage.split(/[\\/]/).pop() : "PNG, GIF, WebP, SVG or JPEG, 2 MB at most"}</span></label>
        </div>
        {prefs.petImage ? <button className="link-button" onClick={() => bridge.chooseImage().then((file) => file && onChange({ petImage: file })).catch(notice)}>Choose another picture</button> : null}
      </fieldset>
    </>
  );
}

/** Settings › Suggested prompts (DESKTOP_PARITY §2.15, Phase 3 item 7). */
function Suggestions({ prefs, onChange }: SettingsProps) {
  return (
    <>
      <h3>Suggested prompts</h3>
      <p className="dialog-note">When a turn ends, the served model predicts the message you are most likely to send next. It shows in grey in the empty composer; Tab or → puts it there to edit or send, and typing anything else ignores it. It is never sent by itself. Each prediction is one short extra turn on this machine's model, in a read-only chat that is not kept, and only when nothing else is running.</p>
      <SettingCard legend="Next message">
        <SwitchRow title="Predict my next message when a turn ends" checked={prefs.suggestPrompts} onChange={(value) => onChange({ suggestPrompts: value })} />
      </SettingCard>
      <SettingCard legend="Summaries of finished chats">
        <SwitchRow title="Summarize a chat left alone for a day" note="Two lines by this machine's model, under the chat's title and in Search chats, made only when nothing else is running."
          checked={prefs.summarizeThreads} onChange={(value) => onChange({ summarizeThreads: value })} />
      </SettingCard>
    </>
  );
}

/** Settings › Agents (DESKTOP_PARITY §2.13, Phase 3 item 10): the message board subagents post to each other on. */
function Agents({ readConfig, writeConfig, notice }: SettingsProps) {
  const [on, setOn] = useState<boolean | null>(null);
  const load = () => readConfig().then((config) => setOn(boardOn(config))).catch((error) => { setOn(null); notice(error); });
  useEffect(() => {
    void load();
    // read once when the page opens
  }, []);
  const set = async (value: boolean) => {
    try {
      await writeConfig("features.multi_agent_v2", value);
      await writeConfig("features.agent_message_board", value);
      await load();
    } catch (error) {
      notice(error);
    }
  };
  return (
    <>
      <h3>Agents</h3>
      <p className="dialog-note">Subagents can keep discussions with each other on a message board: channels and conversations of posts, stored on this machine (agent_message_board_1.sqlite beside the sessions). It uses the second version of the multi-agent tools, and the board is still marked as under development in Codex. Kept in config.toml, shared with ragon; new chats use it.</p>
      <SettingCard>
        <SwitchRow title="A message board for subagents" note="multi_agent_v2 and agent_message_board. Message board in the sidebar then shows what they posted, read only."
          checked={on === true} disabled={on === null} onChange={(value) => void set(value)} />
      </SettingCard>
    </>
  );
}
