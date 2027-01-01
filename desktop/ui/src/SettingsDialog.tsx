// The settings (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.15; Ctrl+,) as a page of the main window
// (app-UI spec R17): a navigation with a search field and groups where the sidebar is, one page in the main
// area. Window settings are in the window's preferences and agent settings in config.toml through the server.
// General (with the notification, file and terminal settings), Appearance, Voice, Configuration,
// Personalization (memory, then custom instructions), Mini & Pets, Keyboard shortcuts (§2.19), Your documents,
// Profile, Suggested prompts, Browser, Git, Worktrees, Agents, Archived chats, Notifications, Connections (the nodes), Hooks and Import.

import { useCallback, useContext, useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from "react";

import { commandText, noteText } from "./i18n/commandText";
import { DesktopLanguageSetting, desktopLabel, desktopLine, desktopNumber, useDesktopText } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";
import { createAdminI18n, type AdminLocale } from "./i18n";
import * as bridge from "./bridge";
import { Icon, RagonMark, type IconName } from "./icons";
import { AccountKnown, Kept } from "./Kept";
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
import { nodeState, outsideText } from "./outsideText";
import { primaryLine, say, type AccountState } from "./account";
import type { PrimaryKind } from "./primary";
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
  profile?: { name: string; line: string | null } | null;
  /** The window's account: its primary and fingerprint, for the Connections page. */
  account?: AccountState | null;
  /** Asks about a primary to sign in at: the first one, or another cluster in place of the stored one. */
  onPrimary?: (choice: string, kind: PrimaryKind) => void;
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

const PAGES: { id: SettingsPage; label: DesktopMessage; group: Group; desktopOnly?: boolean; reviewSettings?: boolean; words?: string }[] = [
  { id: "general", label: "groupGeneral", group: "Personal", words: "notifications approval deny terminal enter behaviour follow-up queue steer sleep prevent file open command output text size paste attachment quick entry tray shell editor" },
  { id: "appearance", label: "appearance", group: "Personal", words: "theme accent font colour mode" },
  { id: "voice", label: "pageVoice", group: "Personal", desktopOnly: true, words: "microphone dictation language" },
  { id: "configuration", label: "pageConfiguration", group: "Personal", desktopOnly: true, words: "approval policy sandbox settings config.toml web search open" },
  { id: "personalization", label: "pagePersonalization", group: "Personal", words: "memory" },
  { id: "pets", label: "pagePets", group: "Personal", desktopOnly: true, words: "pet" },
  { id: "shortcuts", label: "keyboardShortcuts", group: "Personal", words: "keys keymap" },
  { id: "notifications", label: "pageNotifications", group: "Personal", words: "notices turn finished permission questions messenger telegram signal discord phone bridge" },
  { id: "documents", label: "pageDocuments", group: "Personal" },
  { id: "profile", label: "pageProfile", group: "Personal", desktopOnly: true, words: "statistics" },
  { id: "suggestions", label: "pageSuggestions", group: "Personal" },
  { id: "connections", label: "pageConnections", group: "Integrations", desktopOnly: true, words: "ssh node nodes pairing pair device remote access phone web air-gapped" },
  { id: "import", label: "pageImport", group: "Integrations", desktopOnly: true, words: "bring over another agent setup instructions skills sessions" },
  { id: "browser", label: "pageBrowser", group: "Integrations", desktopOnly: true },
  { id: "approvals", label: "pageCommandReview", group: "Coding", desktopOnly: true, reviewSettings: true, words: "approval policy reviewer permissions" },
  { id: "git", label: "pageGit", group: "Coding", desktopOnly: true, words: "branch prefix commit pull request draft force push review delivery instructions" },
  { id: "worktrees", label: "pageWorktrees", group: "Coding", desktopOnly: true, words: "worktree root auto-delete limit old" },
  { id: "hooks", label: "pageHooks", group: "Coding", words: "trust review run before after turn" },
  { id: "agents", label: "pageAgents", group: "Coding" },
  { id: "archived", label: "pageArchived", group: "Archived" },
];

/**
 * The displayed names of each page's cards and settings: a search in the chosen language finds the page by them
 * (tracker #5785). settingsLanguage.test.tsx opens every page and fails for a name that is not here.
 */
const CONTROLS: Partial<Record<SettingsPage, readonly DesktopMessage[]>> = {
  general: [
    "composerCard", "enterBehaviour", "followUpBehaviour", "preventSleep", "openBeside", "longPastes", "offerDeny", "textSize", "filesAndTerminals",
    "fileOpen", "terminalLocation", "terminalShell", "agentReadsTerminals", "commandOutput", "quickEntry", "quickEntryShortcut", "keepInTray",
    "quickEntryAsk",
  ],
  appearance: [
    "lightOrDark", "themeFile", "accent", "accentColour", "background", "backgroundColour", "foreground", "foregroundColour", "interfaceFont", "codeFont",
    "readableFont", "importTheme", "copyToFile", "backToRagonsOwn",
    "themeMode",
  ],
  voice: [
    "dictationCard", "speakInstead", "dictionary", "wordsToSpell",
  ],
  configuration: [
    "approvalPolicy", "sandboxSettings", "webSearch", "openConfig",
  ],
  personalization: [
    "memoryCard", "memories", "useMemories", "addToMemories", "includeOutside", "searchEarlier", "deleteMemories", "correctOrForget", "nothingRemembered",
    "whatIsRemembered",
  ],
  pets: [
    "showPet", "petSizeRow",
    "petLook",
  ],
  notifications: [
    "onThisComputer", "turnNotifications", "permissionNotifications", "questionNotifications", "testNotification", "messengerBridges",
    "status",
  ],
  documents: [
    "addAFolder", "fullPath",
  ],
  suggestions: [
    "predictNext", "summarizeChats",
    "finishedSummaries",
  ],
  connections: [
    "keepAwake", "nodesHeading", "pairingAndRemote", "paneComputer", "paneDevices", "controlThis", "allowRemote", "pairADevice", "pairingCode",
    "pairedDevices", "controlOthers", "internetSessions",
    "status",
  ],
  import: [
    "earlierImports", "settings", "pageHooks", "memoryCard",
    "importInstructions", "importSkills", "importPlugins", "importMcp", "importSubagents", "importCommands", "importSessions",
  ],
  browser: [
    "internetSites", "noSites", "siteToBlock", "developerMode", "previewDevTools", "dataCard", "browsingData",
  ],
  approvals: [
    "reviewer", "whenToAsk",
  ],
  git: [
    "branchPrefix", "forcePush", "draftPulls", "reviewDelivery", "pullTab", "commitInstructions", "pullInstructions",
  ],
  worktrees: [
    "worktreeRoot", "autoDelete", "autoDeleteLimit", "acrossRepos", "yourWorktrees",
    "groupGeneral",
  ],
  agents: [
    "subagentBoard",
  ],
  archived: [
    "removedProjects",
  ],
};

/** The shortcuts page's name; the English message is the Help menu's, with a capital S. */
const shortcutsTitle = (locale: AdminLocale | null): string => (locale && locale !== "en" ? desktopLabel("keyboardShortcuts", locale) : "Keyboard shortcuts");

/** The groups' names, as the navigation shows them. */
const GROUP_NAMES = { Personal: "groupPersonal", Integrations: "groupIntegrations", Coding: "groupCoding", Archived: "groupArchived", Ragon: null } as const satisfies Record<Group, DesktopMessage | null>;

/** The pages a search leaves (R17): the label or a word of the page contains the query; groups with none are dropped. */
export function settingsNavigation(query: string, desktop: boolean, locale: AdminLocale | null = null, reviewSettings = false, webProfile = false): { group: Group; pages: { id: SettingsPage; label: string }[] }[] {
  const q = query.trim().toLowerCase();
  /** What the page shows, in the chosen language and in English. */
  const shown = (id: SettingsPage) => [...new Set([locale ?? "en", "en" as const])].flatMap((each) => [
    ...(CONTROLS[id] ?? []).map((key) => desktopLabel(key, each)),
    ...(id === "personalization" && desktop ? [desktopLabel("customInstructions", each), desktopLabel("personalInstructions", each)] : []),
    ...(id === "appearance" && desktop && locale ? [createAdminI18n(each).t("admin.shell.en.language")] : []),
    ...(id === "shortcuts" ? KEYMAP.flatMap((action) => Object.values(commandText(action, each))) : []),
  ]);
  const pages = PAGES
    .filter((page) => (!page.desktopOnly || desktop || (page.id === "profile" && webProfile)) && (!page.reviewSettings || reviewSettings))
    .map((page) => ({ ...page, label: page.id === "shortcuts" ? shortcutsTitle(locale) : desktopLabel(page.label, locale) }))
    // A separator, so that no match runs from one name into the next.
    .filter((page) => !q || [page.label, page.words ?? "", ...shown(page.id)].join("\n").toLowerCase().includes(q));
  return GROUPS.map((group) => ({ group, pages: pages.filter((page) => page.group === group) })).filter((entry) => entry.pages.length);
}

/** Settings as a page in the main window (R17): its navigation takes the sidebar's place, the page the main area. */
export function SettingsDialog(props: SettingsProps) {
  const [query, setQuery] = useState("");
  const { text: t, shared } = useDesktopText();
  const known = useContext(AccountKnown);
  const groups = settingsNavigation(query, bridge.git.available(), props.language?.locale, props.reviewSettings, bridge.host() === "web" && Boolean(props.profile));
  useEffect(() => {
    // Not while words in it are out of sight: they would go with it.
    const onKey = (event: KeyboardEvent) => { if (event.key === "Escape" && !event.defaultPrevented && known) props.onClose(); };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [props.onClose, known]);
  return (
    <section className="settings-view" aria-label={shared("admin.shell.areas.settings")}>
      <aside className="sidebar settings-sidebar">
        <button className="nav-row settings-home" onClick={props.onClose} title={t("backToApp")}><Icon name="x" size={14} />{t("backToApp")}</button>
        <h2>{shared("admin.shell.areas.settings")}</h2>
        <label className="settings-search"><Icon name="search" size={16} /><input type="search" value={query} placeholder={shared("admin.settings.settingsEn.search")} aria-label={shared("admin.settings.settingsEn.search")} onChange={(event) => setQuery(event.target.value)} /></label>
        <nav className="settings-nav" aria-label={t("settingsPages")}>
          {groups.map(({ group, pages }) => (
            <div key={group} className="settings-group">
              <h3 className="settings-group-name">{GROUP_NAMES[group] ? t(GROUP_NAMES[group]) : group}</h3>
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
  const { text: t, line } = useDesktopText();
  return (
    <>
      <h3>{t("groupGeneral")}</h3>
      <ProjectBlock prefs={prefs} onChange={onChange} />
      <CommandOutput prefs={prefs} onChange={onChange} />
      <SettingCard title={t("composerCard")}>
        <SettingRow title={t("enterBehaviour")} note={line("enterBehaviourNote", { key: keyLabel("Ctrl+Enter", "composer") })}>
          <select value={prefs.enterBehaviour} aria-label={t("enterBehaviour")} onChange={(event) => onChange({ enterBehaviour: event.target.value as Prefs["enterBehaviour"] })}>
            <option value="enter">{t("enterSends")}</option>
            <option value="ctrlEnter">{line("keySends", { key: keyLabel("Ctrl+Enter", "composer") })}</option>
            <option value="multiline">{line("enterSendsOneLine", { key: keyLabel("Ctrl+Enter", "composer") })}</option>
          </select>
        </SettingRow>
        <SettingRow title={t("followUpBehaviour")} note={t("followUpBehaviourNote")}>
          <select value={prefs.followUp} aria-label={t("followUpBehaviour")} onChange={(event) => onChange({ followUp: event.target.value as Prefs["followUp"] })}>
            <option value="steer">{t("steer")}</option>
            <option value="queue">{t("queue")}</option>
          </select>
        </SettingRow>
        {bridge.host() === "electron" ? <SwitchRow title={t("preventSleep")} note={t("preventSleepNote")} checked={prefs.preventSleep} onChange={(value) => onChange({ preventSleep: value })} /> : null}
        <SwitchRow title={t("openBeside")} note={t("openBesideNote")} checked={prefs.openArtifacts} onChange={(value) => onChange({ openArtifacts: value })} />
        <SwitchRow title={t("longPastes")} note={t("longPastesNote")} checked={prefs.pasteAsFile} onChange={(value) => onChange({ pasteAsFile: value })} />
        <SwitchRow title={t("offerDeny")} note={t("offerDenyNote")} checked={prefs.shellApprovalDeny} onChange={(value) => onChange({ shellApprovalDeny: value })} />
        <SettingRow title={t("textSize")} note={line("textSizeNote", { bigger: shortcutLabel("fontBigger"), smaller: shortcutLabel("fontSmaller"), reset: shortcutLabel("fontReset") })}>
          <span className="setting-value">{Math.round(prefs.fontScale * 100)}%</span>
          <input type="range" min={0.75} max={2} step={0.05} value={prefs.fontScale} aria-label={t("textSize")} onChange={(event) => onChange({ fontScale: Number(event.target.value) })} />
        </SettingRow>
      </SettingCard>
      {bridge.git.available() ? <QuickEntry prefs={prefs} onChange={onChange} /> : null}
    </>
  );
}

const QUICK_PROBLEMS = { keys: "quickKeys", wayland: "quickWayland", taken: "quickTaken" } as const;

/**
 * Settings › General › Quick Entry (DESKTOP_PARITY_CLAUDE §4.2), the desktop app's only: a question from
 * anywhere through a system-wide shortcut, and the app kept in the tray when its window closes. Both off
 * by default. The main process says whether the shortcut was taken, and why not.
 */
function QuickEntry({ prefs, onChange }: Pick<SettingsProps, "prefs" | "onChange">) {
  const { text: t, line } = useDesktopText();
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
    <SettingCard title={t("quickEntry")} className="quick-entry">
      <SwitchRow title={line("quickEntryAsk", { key: keyLabel(prefs.quickEntryShortcut) })} note={t("quickEntryAskNote")}
        checked={prefs.quickEntry} onChange={(value) => onChange({ quickEntry: value })} />
      <SettingRow title={t("quickEntryShortcut")} note={t("quickEntryShortcutNote")}>
        <input readOnly value={capturing ? t("pressKeys") : prefs.quickEntryShortcut} aria-label={t("quickEntryShortcutField")}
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
      {prefs.quickEntry && status?.problem ? <p className="dialog-note warning" role="status">{status.code ? line(QUICK_PROBLEMS[status.code], { shortcut: status.shortcut }) : status.problem}</p> : null}
      {prefs.quickEntry && status?.registered ? <p className="dialog-note" role="status">{line("quickEntryReady", { key: status.shortcut })}</p> : null}
      <SwitchRow title={t("keepInTray")} note={t("keepInTrayNote")} checked={prefs.keepInTray} onChange={(value) => onChange({ keepInTray: value })} />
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
export function ago(seconds: number | null, now: number = Date.now() / 1000, locale: AdminLocale | null = null): string {
  if (seconds === null) return desktopLabel("timeNever", locale);
  const minutes = Math.max(0, Math.round((now - seconds) / 60));
  if (minutes < 1) return desktopLabel("timeNow", locale);
  if (minutes < 120) return desktopLine("minutesAgo", locale, { n: minutes });
  const hours = Math.round(minutes / 60);
  return hours < 48 ? desktopLine("hoursAgo", locale, { n: hours }) : desktopLine("daysAgo", locale, { n: Math.round(hours / 24) });
}

/** One collection's line of state: documents, chunks, what failed or waits for OCR, the last run, disk. */
export function collectionSummary(c: bridge.DocsCollection, locale: AdminLocale | null = null): string {
  const n = c.counts;
  const line = (key: DesktopMessage, values: Record<string, string | number>) => desktopLine(key, locale, values);
  const parts = [line("documentCount", { n: n.indexed }), n.embedded < n.chunks ? line("passageCountWaiting", { n: n.chunks, waiting: n.chunks - n.embedded }) : line("passageCount", { n: n.chunks })];
  if (n.pending) parts.push(line("waitingCount", { n: n.pending }));
  if (n.failed) parts.push(line("unreadableCount", { n: n.failed }));
  if (n.needs_ocr_pages) parts.push(line("scannedPages", { n: n.needs_ocr_pages }));
  parts.push(`${line("lastIndexed", { when: ago(c.last_run, undefined, locale) })}${c.last_status && c.last_status !== "ok" ? ` (${c.last_status})` : ""}`);
  parts.push(humanBytes(c.disk_bytes));
  return parts.join(" · ");
}

/** Settings › Your documents (LOCAL_INDEX §8.3): the folders the agent can search, their state, and changing them. */
function Documents({ notice }: { notice: (error: unknown) => void }) {
  const { locale, text: t, line } = useDesktopText();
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
      <h3>{t("pageDocuments")}</h3>
      <p className="dialog-note">{t("documentsNote")}</p>
      {failed ? <p className="dialog-note">{failed}</p> : null}
      {status?.runtime_missing ? <p className="dialog-note">{line("indexingWaits", { reason: status.runtime_missing })}</p> : null}
      {status === null && !failed ? <p className="empty small">…</p> : null}
      {status && status.collections.length === 0 ? <p className="empty small">{t("noFolders")}</p> : null}
      <ul className="settings-list documents">
        {status?.collections.map((c) => (
          <li key={c.name}>
            <div><strong>{c.name}</strong> <code>{c.root}</code>{c.enabled ? null : ` ${t("folderOff")}`}</div>
            <div className="small">{collectionSummary(c, locale)}</div>
            <div className="buttons">
              <button disabled={busy} onClick={() => act(bridge.docs.reindex(c.name))}>{t("rebuild")}</button>
              <button className="danger-button" disabled={busy} onClick={() => window.confirm(line(c.default ? "removeDefaultFolderAsk" : "removeFolderAsk", { folder: c.root })) && act(bridge.docs.remove(c.name))}>{t("remove")}</button>
            </div>
          </li>
        ))}
      </ul>
      <SettingCard legend={t("addAFolder")}>
        <SettingRow title={t("fullPath")} stacked>
          <input value={folder} placeholder="/home/you/Documents/contracts" aria-label={t("folderToAdd")} onChange={(event) => setFolder(event.target.value)} onKeyDown={(event) => { if (event.key === "Enter") add(folder); }} />
          {bridge.host() === "electron" ? <button disabled={busy} onClick={() => bridge.chooseFolder().then((chosen) => { if (chosen) add(chosen); }).catch(notice)}>{t("choose")}</button> : null}
          <button disabled={busy || !folder.trim()} onClick={() => add(folder)}>{t("add")}</button>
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
  const { text: t } = useDesktopText();
  const [draft, setDraft] = useState<string | null>(null);
  const save = () => {
    if (draft !== null && draft.trim() !== (value ?? "")) onSave(draft.trim() || null);
    setDraft(null);
  };
  if (draft === null) return <><code className="setting-path">{value || unset}</code><button aria-label={change} onClick={() => setDraft(value ?? "")}>{t("change")}</button></>;
  return (
    <input autoFocus value={draft} placeholder={placeholder} aria-label={label} onChange={(event) => setDraft(event.target.value)} onBlur={save}
      onKeyDown={(event) => {
        if (event.key === "Enter") save();
        if (event.key === "Escape") { event.preventDefault(); setDraft(null); }
      }} />
  );
}

function Worktrees(props: SettingsProps) {
  const { text: t } = useDesktopText();
  const [keepDraft, setKeepDraft] = useState<string | null>(null);
  const [keepError, setKeepError] = useState<string | null>(null);
  return (
    <>
      <h3>{t("pageWorktrees")}</h3>
      <SettingCard title={t("groupGeneral")}>
        <SettingRow title={t("worktreeRoot")} note={t("worktreeRootNote")}>
          <PathControl value={props.worktrees.root} unset="~/.ragon/worktrees" placeholder="~/.ragon/worktrees" label={t("worktreeRoot")} change={t("changeWorktreeRoot")} onSave={(path) => props.onWorktree("git-worktree-root", path)} />
        </SettingRow>
        <SwitchRow title={t("autoDelete")} note={t("autoDeleteNote")}
          checked={props.worktrees.autoCleanup} onChange={(value) => props.onWorktree("worktree-auto-cleanup-enabled", value)} />
        <SettingRow title={t("autoDeleteLimit")} note={t("autoDeleteLimitNote")}>
          <input type="number" min={1} max={200} step={1} required value={keepDraft ?? props.worktrees.keep}
            aria-label={t("autoDeleteLimit")} aria-invalid={keepError !== null}
            onChange={(event) => {
              setKeepDraft(event.currentTarget.value);
              setKeepError(null);
            }}
            onBlur={(event) => {
              if (keepDraft === null) return;
              const field = event.currentTarget;
              const value = field.valueAsNumber;
              if (!Number.isInteger(value) || value < 1 || value > 200) {
                setKeepError(field.validationMessage || "1–200");
                return;
              }
              if (value !== props.worktrees.keep) props.onWorktree("worktree-keep-count", value);
              setKeepDraft(null);
            }} />
          {keepError !== null ? <span className="setting-note" role="alert">{keepError}</span> : null}
        </SettingRow>
        <SwitchRow title={t("acrossRepos")} note={t("acrossReposNote")}
          checked={props.worktrees.acrossRepos} onChange={(value) => props.onWorktree(ACROSS_REPOS_KEY, value)} />
      </SettingCard>
      {bridge.git.available() ? <WorktreeList folders={props.projectFolders ?? NO_FOLDERS} root={props.worktrees.root} /> : null}
    </>
  );
}

const NO_FOLDERS: string[] = [];

/** The worktrees Ragon made for the projects in the sidebar, the newest first; names only, no paths. */
function WorktreeList({ folders, root }: { folders: string[]; root: string | null }) {
  const { text: t, line } = useDesktopText();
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
    <SettingCard title={t("yourWorktrees")} action={<button className="icon" aria-label={t("refresh")} title={t("refresh")} onClick={load}><Icon name="refresh" size={16} /></button>}>
      {list.length ? list.map((entry) => <SettingRow key={entry.root} title={entry.branch ?? line("worktreeAt", { commit: entry.headSha.slice(0, 8) })} note={line("worktreeFrom", { project: entry.sourceRoot.split(/[\\/]/).filter(Boolean).pop() ?? t("aProject") }) + (entry.incomplete ? ` · ${t("worktreeUnfinished")}` : "")} />)
        : <p className="empty small">{t("noWorktrees")}</p>}
    </SettingCard>
  );
}

function Profile({ who }: { who: { name: string; line: string | null } | null }) {
  const { locale, text: t, line } = useDesktopText();
  const [data, setData] = useState<bridge.Insights | null | "loading">("loading");
  useEffect(() => {
    if (bridge.host() !== "web") bridge.insights().then(setData).catch(() => setData(null));
  }, []);
  // The person first, whatever the session files hold.
  const head = (
    <header className="profile-head">
      <span className="profile-avatar" aria-hidden="true">{(who?.name ?? "R").slice(0, 1).toUpperCase()}</span>
      <h3>{who?.name ?? t("pageProfile")}</h3>
      {who?.line ? <p className="profile-handle">{who.line}</p> : null}
    </header>
  );
  if (bridge.host() === "web") return head;
  if (data === "loading") return <>{head}<p className="empty small">{t("readingSessions")}</p></>;
  if (!data?.sessions) {
    return <>{head}<div className="profile-empty"><RagonMark size={72} /><p>{t("noSessions")}</p><p>{t("noSessionsNote")}</p></div></>;
  }
  const number = (n: number) => desktopNumber(n, locale);
  const days = (n: number) => (n === 1 ? t("oneDay") : line("dayCount", { n: number(n) }));
  const rows: [string, string][] = [
    [number(data.sessions), line("statSessions", { days: days(data.days) })],
    [number(data.lifetimeTokens), t("statTokens")],
    data.peakDay ? [data.peakDay.day, line("statBusiestTokens", { n: number(data.peakDay.tokens) })] : ["–", t("statBusiest")],
    [data.currentStreak ? days(data.currentStreak) : "–", line("statStreak", { days: days(data.longestStreak) })],
    [data.longestSession ? line("minuteCount", { n: number(data.longestSession.minutes) }) : "–", t("statLongest")],
  ];
  return (
    <>
      {head}
      <dl className="stat-strip">{rows.map(([value, label]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>
      <p className="dialog-note">{t("profileNote")}</p>
    </>
  );
}

/** The notification settings, a block of General (R29). The desktop decides whether notifications show at all; the button shows one now. */
function NotificationsBlock({ prefs, onChange }: Pick<SettingsProps, "prefs" | "onChange">) {
  const { text: t } = useDesktopText();
  return (
    <SettingCard title={t("onThisComputer")}>
      <SettingRow title={t("turnNotifications")} note={t("turnNotificationsNote")}>
        <select value={prefs.notifyTurns} aria-label={t("turnNotifications")} onChange={(event) => onChange({ notifyTurns: event.target.value as Prefs["notifyTurns"] })}>
          <option value="never">{t("never")}</option>
          <option value="unfocused">{t("whenUnfocused")}</option>
          <option value="always">{t("always")}</option>
        </select>
      </SettingRow>
      <SwitchRow title={t("permissionNotifications")} note={t("permissionNotificationsNote")}
        checked={prefs.notifyApprovals} onChange={(value) => onChange({ notifyApprovals: value })} />
      <SwitchRow title={t("questionNotifications")} note={t("questionNotificationsNote")}
        checked={prefs.notifyQuestions ?? prefs.notifyApprovals} onChange={(value) => onChange({ notifyQuestions: value })} />
      {bridge.host() === "electron" ? (
        <SettingRow title={t("testNotification")} note={t("testNotificationNote")}>
          <button onClick={() => void bridge.testNotification()}>{t("testNotification")}</button>
        </SettingRow>
      ) : null}
    </SettingCard>
  );
}

const THEME_LABELS = { system: "themeSystem", light: "themeLight", dark: "themeDark" } as const satisfies Record<ThemeChoice, DesktopMessage>;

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
  const { text: t, line } = useDesktopText();
  const [naming, setNaming] = useState(false);
  const other = naming || Boolean(value && !fonts.some(([font]) => font === value));
  return (
    <SettingRow title={title}>
      {other ? <input key={value ?? ""} autoFocus={naming} defaultValue={value ?? ""} placeholder={t("fontName")} aria-label={line("fontByName", { font: title })}
        onBlur={(event) => { setNaming(false); onChange(event.target.value.trim() || undefined); }} /> : null}
      <select value={other ? "other" : value ?? ""} aria-label={title} onChange={(event) => {
        if (event.target.value === "other") return setNaming(true);
        setNaming(false);
        onChange(event.target.value || undefined);
      }}>
        <option value="">{t("themeSystem")}</option>
        {fonts.map(([font, name]) => <option key={font} value={font}>{name}</option>)}
        <option value="other">{t("otherFont")}</option>
      </select>
    </SettingRow>
  );
}

/**
 * Appearance: the theme (System follows the system's, live), then the accent, canvas and text
 * colours of the theme shown and the fonts of both; a theme is a small JSON file.
 */
function AppearancePage({ prefs, onChange, notice, language }: SettingsProps) {
  const { text: t, line } = useDesktopText();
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
      <h3>{t("appearance")}</h3>
      {language ? <DesktopLanguageSetting choice={language.choice} /> : null}
      <SettingCard legend={t("themeMode")}>
        <SettingRow title={t("lightOrDark")} note={prefs.theme === "system" ? t(shown === "dark" ? "followsSystemDark" : "followsSystemLight") : line("themeFixed", { theme: t(THEME_LABELS[prefs.theme]) })}>
          <span className="segmented theme-choice" role="radiogroup" aria-label={t("themeMode")}>
            {(Object.keys(THEME_LABELS) as ThemeChoice[]).map((choice) => (
              <button key={choice} role="radio" aria-checked={prefs.theme === choice} aria-label={t(THEME_LABELS[choice])} title={t(THEME_LABELS[choice])} className={`mode-thumbnail ${choice}${prefs.theme === choice ? " selected" : ""}`} onClick={() => onChange({ theme: choice })}>
                <span className={`theme-tile ${choice}`} aria-hidden="true" />
                <span className="thumbnail-name">{t(THEME_LABELS[choice])}</span>
              </button>
            ))}
          </span>
        </SettingRow>
      </SettingCard>
      <SettingCard legend={t("themeCard")}>
        <SettingRow title={t("themeFile")} note={t(shown === "dark" ? "themeFileNoteDark" : "themeFileNoteLight")}>
          <span className="theme-tools">
            <button className="icon" aria-label={t("pageImport")} title={t("importTheme")} onClick={() => themeFile.current?.click()}><Icon name="arrowDown" size={16} /></button>
            <input ref={themeFile} type="file" accept="application/json,.json" hidden aria-label={t("importTheme")} onChange={(event) => {
              // Cleared, so the same file picked again after an edit is read again.
              const file = event.target.files?.[0];
              event.target.value = "";
              void importTheme(file);
            }} />
            <button className="icon" aria-label={t("copyToFile")} title={t("copyToFile")} onClick={exportTheme}><Icon name="copy" size={16} /></button>
            <button className="icon" aria-label={t("backToRagonsOwn")} title={t("backToRagonsOwn")} onClick={() => onChange({ appearance: {} })}><Icon name="undo" size={16} /></button>
          </span>
        </SettingRow>
        <ColourRow title={t("accent")} name={t("accentColour")} note={t("accentNote")} value={colour("accent", "--accent")} onChange={(accent) => setColour({ accent })} />
        <ColourRow title={t("background")} name={t("backgroundColour")} note={t("backgroundNote")} value={colour("canvas", "--canvas")} onChange={(canvas) => setColour({ canvas })} />
        <ColourRow title={t("foreground")} name={t("foregroundColour")} note={t("foregroundNote")} value={colour("text", "--text")} onChange={(text) => setColour({ text })} />
        <FontRow title={t("interfaceFont")} value={prefs.appearance.fontUi} fonts={[["Inter, sans-serif", "Inter"], [READABLE_FONT, "Atkinson Hyperlegible"]]} onChange={(fontUi) => set({ fontUi })} />
        <FontRow title={t("codeFont")} value={prefs.appearance.fontCode} fonts={[['"JetBrains Mono", monospace', "JetBrains Mono"]]} onChange={(fontCode) => set({ fontCode })} />
      </SettingCard>
      <details className="setting-more" open={moreOpen}>
        <summary>{t("advanced")}<Icon name="chevronRight" size={14} /></summary>
        <SettingCard>
          <SwitchRow title={t("readableFont")} note={t("readableFontNote")}
            checked={prefs.appearance.fontUi === READABLE_FONT} onChange={(value) => set({ fontUi: value ? READABLE_FONT : undefined })} />
        </SettingCard>
      </details>
    </>
  );
}

export const APPROVAL_POLICIES: { value: string; label: DesktopMessage }[] = [
  { value: "on-request", label: "onRequest" },
  { value: "never", label: "neverAsk" },
];
export const SANDBOX_MODES: { value: string; label: DesktopMessage }[] = [
  { value: "read-only", label: "readOnly" },
  { value: "workspace-write", label: "workspaceWrite" },
  { value: "danger-full-access", label: "fullAccess" },
];
export const WEB_SEARCH_MODES: { value: string; label: DesktopMessage }[] = [
  { value: "disabled", label: "searchDisabled" },
  { value: "cached", label: "searchCached" },
  { value: "live", label: "searchLive" },
];

/** The value config.toml holds for `key`, when it is one of the choices; else the default. */
export function configChoice(config: Record<string, unknown>, key: string, choices: { value: string }[], fallback: string): string {
  const value = config[key];
  return typeof value === "string" && choices.some((choice) => choice.value === value) ? value : fallback;
}

/** Settings › Configuration (R32): the agent's defaults in config.toml, shared with ragon; only keys our engine reads. */
function Configuration({ readConfig, writeConfig, notice }: SettingsProps) {
  const { text: t } = useDesktopText();
  const [config, setConfig] = useState<Record<string, unknown> | null>(null);
  const load = useCallback(() => readConfig().then(setConfig).catch((error) => { setConfig(null); notice(error); }), [readConfig, notice]);
  useEffect(() => { void load(); }, [load]);
  const write = (key: string, value: string) => writeConfig(key, value).then(load).catch(notice);
  const select = (label: string, note: string, key: string, choices: { value: string; label: DesktopMessage }[], fallback: string) => (
    <SettingRow title={label} note={note}>
      <select aria-label={label} value={config ? configChoice(config, key, choices, fallback) : fallback} disabled={!config} onChange={(event) => void write(key, event.target.value)}>
        {choices.map((choice) => <option key={choice.value} value={choice.value}>{t(choice.label)}</option>)}
      </select>
    </SettingRow>
  );
  return (
    <>
      <h3>{t("pageConfiguration")}</h3>
      <div className="page-subtitle">
        <p>{t("configurationNote")}</p>
        <button className="quiet-link" onClick={() => bridge.openConfig().catch(notice)}>{t("openConfig")}<Icon name="externalLink" size={14} /></button>
      </div>
      <SettingCard>
        {select(t("approvalPolicy"), t("approvalPolicyNote"), "approval_policy", APPROVAL_POLICIES, "on-request")}
        {select(t("sandboxSettings"), t("sandboxSettingsNote"), "sandbox_mode", SANDBOX_MODES, "workspace-write")}
        {select(t("webSearch"), t("webSearchNote"), "web_search", WEB_SEARCH_MODES, "cached")}
      </SettingCard>
    </>
  );
}

function CommandReview({ prefs, onChange }: SettingsProps) {
  const { text: t } = useDesktopText();
  return (
    <>
      <h3>{t("pageCommandReview")}</h3>
      <p>{t("commandReviewNote")}</p>
      <SettingCard>
        <SettingRow title={t("reviewer")} note={t("reviewerNote")}>
          <select aria-label={t("reviewer")} value={prefs.commandReviewer} onChange={(event) => onChange({ commandReviewer: event.target.value as Prefs["commandReviewer"] })}>
            <option value="default">{t("agentDefault")}</option>
            <option value="user">{t("askMe")}</option>
          </select>
        </SettingRow>
        <SettingRow title={t("whenToAsk")} note={t("whenToAskNote")}>
          <select aria-label={t("whenToAsk")} value={prefs.commandApprovalPolicy} onChange={(event) => onChange({ commandApprovalPolicy: event.target.value as Prefs["commandApprovalPolicy"] })}>
            <option value="default">{t("agentDefault")}</option>
            <option value="on-request">{t("onRequest")}</option>
            <option value="untrusted">{t("untrustedCommands")}</option>
            <option value="never">{t("neverAsk")}</option>
          </select>
        </SettingRow>
      </SettingCard>
    </>
  );
}

function Personalization(props: SettingsProps) {
  const { text: t } = useDesktopText();
  const { notice } = props;
  const [text, setText] = useState("");
  const [saved, setSaved] = useState(false);
  const [editing, setEditing] = useState(false);
  // Edit waits for the file: before it is read (or when reading failed) the box would be empty, and saving it would erase the file.
  const [loaded, setLoaded] = useState(false);
  const [version, setVersion] = useState("");
  const [saving, setSaving] = useState(false);
  const [refused, setRefused] = useState(false);
  const load = useCallback(() => bridge.readPersonal().then((answer) => {
    setText(answer?.text ?? "");
    setVersion(answer?.version ?? "");
    setLoaded(true);
  }), []);
  // Only the desktop app holds the personal file: no other host answers for it.
  const kept = bridge.host() === "electron";
  useEffect(() => { if (kept) load().catch(notice); }, [kept, load, notice]);
  const save = async (next: string) => {
    setSaving(true);
    try {
      const changed = await bridge.writePersonal(next, version) === "changed";
      await load();
      setRefused(changed);
      // A refused edit stays in the box.
      if (!changed) { setSaved(true); setEditing(false); }
    } catch (error) {
      notice(error);
    } finally {
      setSaving(false);
    }
  };
  return (
    <>
      <h3>{t("pagePersonalization")}</h3>
      <MemoryBlock {...props} />
      {kept ? <SettingCard title={t("customInstructions")}>
        <SettingRow title={t("personalInstructions")} note={saved ? t("personalSaved") : t("personalNote")}>
          <button aria-label={t("editPersonal")} disabled={!loaded} onClick={() => { setRefused(false); setEditing(true); }}>{text ? t("editKey") : t("write")}</button>
        </SettingRow>
      </SettingCard> : null}
      {editing ? <Kept note><TextDialog title={t("personalInstructions")} note={t("personalDialogNote")} value={text} placeholder={t("personalExample")}
        saving={saving} warning={refused ? "The personal instructions changed. Your edit was not saved; it is still in the box. Cancel and then Edit shows the new text, Save replaces it." : null}
        onSave={(next) => void save(next)} onClose={() => setEditing(false)} /></Kept> : null}
    </>
  );
}

/** How a node is called on the page: its name, else the start of its id (never its address). */
function nodeLabel(node: { name: string; id: string }, locale: AdminLocale | null): string {
  return node.name || (node.id ? desktopLine("nodeById", locale, { id: node.id.slice(0, 8) }) : desktopLabel("namelessNode", locale));
}

/**
 * Settings › Node: the one primary this machine signs in to with its fingerprint, and the Ragon nodes
 * on the network (`ragon node list`). A node of another cluster is greyed out: it is used only by
 * signing in there instead. Names only: nothing here takes or shows an address.
 * The list is browsed when the page opens and on Refresh, never at start-up.
 */
/** What is set up in a terminal, folded away: the page itself stays in plain words. */
function SetUp({ commands }: { commands: string[] }) {
  const { text: t } = useDesktopText();
  return (
    <details className="setting-more in-card">
      <summary>{t("howToSetUp")}<Icon name="chevronRight" size={14} /></summary>
      <p className="setting-note">{t("inATerminal")}</p>
      <ul>{commands.map((command) => <li key={command}><code>{command}</code></li>)}</ul>
    </details>
  );
}

/** A longer text of a setting, written in a dialog of its own; what is typed is asked about before it is dropped. */
function TextDialog({ title, note, value, placeholder, saving = false, warning = null, onSave, onClose }: { title: string; note: string; value: string; placeholder: string; saving?: boolean; warning?: string | null; onSave: (text: string) => void; onClose: () => void }) {
  const { text: t } = useDesktopText();
  const dialog = useRef<HTMLDialogElement>(null);
  const [text, setText] = useState(value);
  const known = useContext(AccountKnown);
  // A modal dialog that is only not displayed would keep the rest of the window from being used.
  useEffect(() => { if (known) dialog.current?.showModal?.(); else dialog.current?.close?.(); }, [known]);
  const leave = () => { if (saving) return; if (text === value || window.confirm(t("closeWithoutSaving"))) onClose(); };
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
      onClose={() => { if (known && !dialog.current?.open) onClose(); }}>
      <h2>{title}</h2>
      <p className="dialog-note">{note}</p>
      <textarea rows={12} aria-label={title} value={text} placeholder={placeholder} readOnly={saving} onChange={(event) => setText(event.target.value)} />
      {warning ? <p className="dialog-note" role="alert">{warning}</p> : null}
      <div className="buttons dialog-buttons">
        <button type="button" disabled={saving} onClick={leave}>{t("cancel")}</button>
        <button type="button" disabled={saving} onClick={() => onSave(text)}>{t("save")}</button>
      </div>
    </dialog>
  );
}

/** A read-only status of the messenger bridges or the paired devices, from the launcher's own commands. */
function StatusBlock({ kind, title, note, commands, notice }: { kind: "messengers" | "devices"; title: string; note: string; commands: string[]; notice: (error: unknown) => void }) {
  const { locale, text: t, line } = useDesktopText();
  const [text, setText] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const load = useCallback(() => {
    // Only the desktop app runs the status command; elsewhere the card keeps what is set up in a terminal.
    if (!bridge.git.available()) return;
    setBusy(true);
    bridge.statusText(kind).then(setText).catch((error) => { setText(null); notice(error); }).finally(() => setBusy(false));
  }, [kind, notice]);
  useEffect(load, [load]);
  return (
    <SettingCard title={title} className="settings-block">
      <SettingRow title={t("status")} note={note}>
        {bridge.git.available() && !busy ? <button onClick={load}>{t("refresh")}</button> : null}
      </SettingRow>
      {bridge.git.available() && (text !== null || !busy) ? <pre className="status-text" aria-label={line("statusOf", { name: title })}>{text === null ? t("noStatus") : outsideText(text, locale)}</pre> : null}
      <SetUp commands={commands} />
    </SettingCard>
  );
}

/** Settings › Notifications (owner answer 12): this window's notices, and the messenger bridges that reach a phone. */
function NotificationsPage(props: SettingsProps) {
  const { text: t } = useDesktopText();
  return (
    <>
      <h3>{t("pageNotifications")}</h3>
      <NotificationsBlock prefs={props.prefs} onChange={props.onChange} />
      <StatusBlock kind="messengers" title={t("messengerBridges")} notice={props.notice}
        note={t("messengerBridgesNote")}
        commands={["ragon signal setup", "ragon chat pair telegram", "ragon chat discord setup", "ragon chat status"]} />
    </>
  );
}

const CONNECTION_PANES = [
  ["computer", "paneComputer"],
  ["devices", "paneDevices"],
  ["ssh", null],
] as const;

/** Settings › Connections (owner answer 12): the nodes, the paired devices and remote access. */
function ConnectionsPage({ notice, prefs, onChange, onClose, connection, setConnection, account, onPrimary }: SettingsProps) {
  const { text: t } = useDesktopText();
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
      <h3>{t("pageConnections")}</h3>
      {pane ? (
        <nav className="settings-nav" aria-label={t("connectionPanes")}>
          {CONNECTION_PANES.map(([id, label]) => (
            <button key={id} type="button" aria-current={pane === id ? "page" : undefined} onClick={() => setConnection?.({ pane: id })}>{label ? t(label) : "SSH"}</button>
          ))}
        </nav>
      ) : null}
      {(!pane || pane === "computer") && awakeAvailable ? <SwitchRow title={t("keepAwake")}
        note={t("keepAwakeNote")}
        checked={prefs.keepRemoteAwake} onChange={(value) => onChange({ keepRemoteAwake: value })} /> : null}
      {!pane || pane === "computer" ? <NodePage key={account?.primaryId} notice={notice} account={account} onPrimary={onPrimary} /> : null}
      {!pane || pane === "ssh" ? <SshConnectionsPane notice={notice} /> : null}
      {connection?.addAlias !== undefined ? (
        <AddSshDialog alias={connection.addAlias} onClose={() => setConnection?.({ pane: "ssh" })} />
      ) : null}
      {!pane || pane === "devices" ? <Kept note><RemoteSessions notice={notice} onClose={onClose} /></Kept> : null}
      {!pane || pane === "devices" ? (
        <StatusBlock kind="devices" title={t("pairingAndRemote")} notice={notice}
          note={t("pairingAndRemoteNote")}
          commands={["ragon login", "ragon web devices", "ragon web revoke <device>", "ragon node remote join --code <code>"]} />
      ) : null}
    </>
  );
}

function SshConnectionsPane({ notice }: { notice: (error: unknown) => void }) {
  const { text: t, line } = useDesktopText();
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
      {listed.length === 0 ? <p className="empty small">{t("noSshAliases")}</p> : (
        <table className="shortcut-table" aria-label={t("sshConnections")}>
          <thead><tr><th>{t("sshAlias")}</th><th>{t("sshSettings")}</th><th>{t("actions")}</th></tr></thead>
          <tbody>{listed.map(({ alias, enabled, endpoint }) => (
            <tr key={alias}>
              <th scope="row">{alias}</th>
              <td>{endpoint
                ? <>{endpoint.user}@{endpoint.hostname} · {line("sshPort", { port: endpoint.port })}{endpoint.proxyJump && ` · ${line("sshJumpHost", { host: endpoint.proxyJump })}`}</>
                : t("sshUnresolved")}</td>
              <td>
                <button type="button" disabled={busy || enabled || !endpoint} onClick={() => void update(alias, "enabled")}>{enabled ? t("enabled") : t("enable")}</button>
                <button type="button" disabled={busy} onClick={() => void update(alias, "removed")} title={t("removeFromRagon")}>{t("remove")}</button>
              </td>
            </tr>
          ))}</tbody>
        </table>
      )}
      {removed.length ? (
        <ul className="ssh-removed" aria-label={t("removedHosts")}>{removed.map(({ alias }) => (
          <li key={alias}>
            <span>{alias}</span>
            <button type="button" disabled={busy} aria-label={line("showHostAgain", { name: alias })} title={t("showAgainHint")} onClick={() => void update(alias, "listed")}>{t("showAgain")}</button>
          </li>
        ))}</ul>
      ) : null}
    </SettingCard>
  );
}

function AddSshDialog({ alias, onClose }: { alias: string; onClose: () => void }) {
  const { text: t } = useDesktopText();
  const dialog = useRef<HTMLDialogElement>(null);
  const known = useContext(AccountKnown);
  useEffect(() => { if (known) dialog.current?.showModal(); else dialog.current?.close(); }, [known]);
  return (
    <dialog
      ref={dialog}
      className="dialog ssh-add-dialog"
      aria-label={t("addSshConnection")}
      onKeyDown={(event) => { if (event.key === "Escape") event.stopPropagation(); }}
      onCancel={(event) => { event.preventDefault(); onClose(); }}
    >
      <h2>{t("addSshConnection")}</h2>
      <label className="field">{t("sshAliasField")}<input readOnly value={alias} /></label>
      <p className="dialog-note">{t("addSshNote")}</p>
      <button type="button" onClick={onClose}>{t("close")}</button>
    </dialog>
  );
}

/** Hooks and Import, which moved here from Customize (owner answer 8): the same panes. */
function CustomizePane(props: SettingsProps) {
  const { text: t } = useDesktopText();
  const { page, notice } = props;
  const host = props.customize;
  if (!host) return <p className="empty small">{t("customizeNeedsServer")}</p>;
  return (
    <>
      <h3>{page === "hooks" ? t("pageHooks") : t("pageImport")}</h3>
      <ExtensionsView embedded client={host.client} listen={host.listen} cwd={host.cwd} tab={page === "hooks" ? "hooks" : "import"} setTab={() => {}} onClose={() => {}} notice={notice} airgapped={host.airgapped} />
    </>
  );
}

export function NodePage({ notice, account, onPrimary }: Pick<SettingsProps, "notice" | "account" | "onPrimary">) {
  const { locale, text: t, line } = useDesktopText();
  const [list, setList] = useState<bridge.NodeList | null>(null);
  const [busy, setBusy] = useState(false);
  const load = useCallback(() => {
    setBusy(true);
    bridge.nodes.list().then(setList).catch(notice).finally(() => setBusy(false));
  }, [notice]);
  useEffect(load, [load]);
  const client = list?.thisMachine === "client";
  const primary = account ? primaryLine(account) : null;
  /** Nothing is this machine's primary yet: any node with a name can become it. */
  const unbound = !account?.fingerprint && list !== null && !list.rememberedAway && !list.nodes.some((node) => node.inUse);
  return (
    <>
      <h4>{t("nodesHeading")}</h4>
      <p className="dialog-note">{t("nodesNote")}</p>
      {client && primary && !unbound ? <p className="node-primary">{primary}</p> : null}
      {list?.thisMachine === "node" ? <p className="dialog-note node-note">{t("thisIsANode")}</p> : null}
      {list?.thisMachine === "configured" ? <p className="dialog-note node-note">{t("nodeIsConfigured")}</p> : null}
      {list === null ? <p className="empty small">{busy ? t("lookingForNodes") : t("noNodeList")}</p> : list.nodes.length === 0 && !list.rememberedAway ? (
        <p className="empty small">{t("noNodeAnswered")}</p>
      ) : (
        <table className="shortcut-table nodes" aria-label={t("nodesHeading")}>
          <tbody>
            {list.nodes.map((node) => (
              <tr key={node.id || node.name} className={node.inUse ? "node in-use" : node.otherCluster ? "node other-cluster" : "node"}>
                <td>{nodeLabel(node, locale)}{node.inUse ? <span className="node-current"> · {t("inUse")}</span> : node.otherCluster ? <span className="node-current"> · {t("anotherCluster")}</span> : null}</td>
                <td className="planned-note">
                  {node.model ? `${node.model}${node.contextTokens ? ` (${line("tokenCount", { n: desktopNumber(node.contextTokens, locale) })})` : ""}` : nodeState(node.state, locale) || t("notAnswering")}
                  {node.coding ? "" : ` · ${t("notCodingModel")}`}
                  {node.version ? ` · Ragon ${node.version}` : ""}
                </td>
                <td className="shortcut-actions">
                  {client && onPrimary && !node.inUse && node.choice && (unbound || node.otherCluster) ? (
                    <button className="link-button" disabled={busy} onClick={() => onPrimary(node.choice!, unbound ? "first" : "there")}>{unbound ? say(account?.text ?? {}, "SignInAction") : t("signInThere")}</button>
                  ) : null}
                </td>
              </tr>
            ))}
            {list.rememberedAway ? (
              <tr className="node in-use away">
                <td>{nodeLabel(list.rememberedAway, locale)}<span className="node-current"> · {t("inUse")}</span></td>
                <td className="planned-note">{t("nodeRemembered")}</td>
                <td />
              </tr>
            ) : null}
          </tbody>
        </table>
      )}
      {list?.hint ? <p className="dialog-note">{outsideText(list.hint, locale)}</p> : null}
      <div className="buttons dialog-buttons">
        <button disabled={busy} onClick={load}>{busy ? t("looking") : t("refresh")}</button>
      </div>
    </>
  );
}

function Archived({ listArchived, unarchive, notice, removedProjects, restoreProject }: SettingsProps) {
  const { locale, text: t } = useDesktopText();
  const [threads, setThreads] = useState<Thread[] | null>(null);
  useEffect(() => {
    listArchived().then(setThreads).catch((error) => { setThreads([]); notice(error); });
  }, [listArchived, notice]);
  return (
    <>
      {removedProjects && removedProjects.length > 0 ? (
        <>
          <h3>{t("removedProjects")}</h3>
          <div className="setting-rows table-card"><table className="shortcut-table archived">
            <tbody>
              {removedProjects.map((project) => (
                <tr key={project.id}>
                  <td>{project.name}</td>
                  <td className="planned-note">{project.roots.map((root) => root.path.split(/[\\/]/).filter(Boolean).pop()).join(", ") || t("noFolder")}</td>
                  <td className="shortcut-actions"><button className="link-button" onClick={() => restoreProject?.(project)}>{t("restore")}</button></td>
                </tr>
              ))}
            </tbody>
          </table></div>
        </>
      ) : null}
      <h3>{t("pageArchived")}</h3>
      {threads === null ? <p className="empty small">…</p> : threads.length === 0 ? <div className="setting-rows table-card"><p className="empty small">{t("noArchived")}</p></div> : (
        <div className="setting-rows table-card"><table className="shortcut-table archived">
          <tbody>
            {threads.map((thread) => (
              <tr key={thread.id}>
                <td>{thread.name || thread.preview || t("unnamedChat")}</td>
                <td className="planned-note">{thread.cwd.split(/[\\/]/).filter(Boolean).pop()} · {new Date(thread.updatedAt * 1000).toLocaleDateString(locale ?? undefined)}</td>
                <td className="shortcut-actions"><button className="link-button" onClick={() => unarchive(thread.id).then(() => setThreads((list) => list?.filter((entry) => entry.id !== thread.id) ?? null)).catch(notice)}>{t("unarchive")}</button></td>
              </tr>
            ))}
          </tbody>
        </table></div>
      )}
    </>
  );
}

function Git({ prefs, onChange }: SettingsProps) {
  const { text: t } = useDesktopText();
  return (
    <>
      <h3>{t("pageGit")}</h3>
      <SettingCard>
        <SettingRow title={t("branchPrefix")} note={t("branchPrefixNote")}>
          <input defaultValue={prefs.branchPrefix} aria-label={t("branchPrefix")} onBlur={(event) => onChange({ branchPrefix: event.target.value.trim() })} />
        </SettingRow>
        <SwitchRow title={t("forcePush")} note={t("forcePushNote")}
          checked={prefs.forcePush} onChange={(value) => onChange({ forcePush: value })} />
        <SwitchRow title={t("draftPulls")} note={t("draftPullsNote")}
          checked={prefs.draftPullRequests} onChange={(value) => onChange({ draftPullRequests: value })} />
        <SettingRow title={t("reviewDelivery")} note={t("reviewDeliveryNote")}>
          <select value={prefs.reviewDelivery} aria-label={t("reviewDelivery")} onChange={(event) => onChange({ reviewDelivery: event.target.value as Prefs["reviewDelivery"] })}>
            <option value="inline">{t("reviewInline")}</option>
            <option value="detached">{t("reviewDetached")}</option>
          </select>
        </SettingRow>
        <SwitchRow title={t("pullTab")} note={t("pullTabNote")}
          checked={prefs.pullRequests} onChange={(value) => onChange({ pullRequests: value })} />
        <SettingRow title={t("commitInstructions")} note={t("commitInstructionsNote")} stacked>
          <Kept note><textarea rows={4} defaultValue={prefs.commitPrompt ?? ""} aria-label={t("commitInstructions")} placeholder={t("emptyRagonsOwn")}
            onBlur={(event) => onChange({ commitPrompt: event.target.value.trim() || null })} /></Kept>
        </SettingRow>
        <SettingRow title={t("pullInstructions")} note={t("pullInstructionsNote")} stacked>
          <Kept note><textarea rows={4} defaultValue={prefs.pullRequestPrompt ?? ""} aria-label={t("pullInstructions")} placeholder={t("emptyRagonsOwn")}
            onBlur={(event) => onChange({ pullRequestPrompt: event.target.value.trim() || null })} /></Kept>
        </SettingRow>
      </SettingCard>
    </>
  );
}

/** Where files open and where terminals open (R29), moved here from the page "Project and terminal". */
function ProjectBlock({ prefs, onChange }: Pick<SettingsProps, "prefs" | "onChange">) {
  const { text: t, line } = useDesktopText();
  const bottomPanelAvailable = bridge.git.available();
  const [editors, setEditors] = useState<bridge.Editor[]>([]);
  useEffect(() => {
    bridge.listEditors().then(setEditors).catch(() => setEditors([]));
  }, []);
  return (
    <SettingCard title={t("filesAndTerminals")}>
      <SettingRow title={t("fileOpen")} note={t("fileOpenNote")}>
        <select value={prefs.editor ?? ""} aria-label={t("fileOpen")} onChange={(event) => onChange({ editor: event.target.value || null })}>
          <option value="">{t("systemChoice")}</option>
          {editors.map((editor) => <option key={editor.id} value={editor.id}>{editor.name}</option>)}
        </select>
      </SettingRow>
      <SettingRow title={t("terminalLocation")} note={line("terminalLocationNote", { key: shortcutLabel("terminal") })}>
        <select value={bottomPanelAvailable ? prefs.terminalPlace : "tabs"} aria-label={t("terminalLocation")} onChange={(event) => onChange({ terminalPlace: event.target.value as Prefs["terminalPlace"] })}>
          {bottomPanelAvailable ? <option value="panel">{t("bottomPanel")}</option> : null}
          <option value="tabs">{t("sidePanel")}</option>
        </select>
      </SettingRow>
      <SettingRow title={t("terminalShell")} note={t("terminalShellNote")}>
        <PathControl value={prefs.terminalShell} unset="$SHELL" placeholder="/bin/bash" label={t("terminalShell")} change={t("changeTerminalShell")} onSave={(path) => onChange({ terminalShell: path })} />
      </SettingRow>
      <SwitchRow title={t("agentReadsTerminals")} note={t("agentReadsTerminalsNote")}
        checked={prefs.agentReadsWindow} onChange={(value) => onChange({ agentReadsWindow: value })} />
    </SettingCard>
  );
}

/** How the thread shows a command's output (once the project page's, now General's). */
function CommandOutput({ prefs, onChange }: Pick<SettingsProps, "prefs" | "onChange">) {
  const { text: t } = useDesktopText();
  return (
    <SettingCard>
      <SettingRow title={t("commandOutput")} note={t("commandOutputNote")}>
        <select value={prefs.commandOutput} aria-label={t("commandOutput")} onChange={(event) => onChange({ commandOutput: event.target.value as Prefs["commandOutput"] })}>
          <option value="running">{t("outputWhileRunning")}</option>
          <option value="collapsed">{t("outputFolded")}</option>
          <option value="hidden">{t("outputHidden")}</option>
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
  const { text: t, line } = useDesktopText();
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
      <h4 className="setting-card-title">{t("memoryCard")}</h4>
      <SettingCard>
        <SwitchRow title={t("memories")} note={t("memoriesNote")}
          checked={switches.enabled} onChange={(value) => void write("features.memories", value)} />
        <SwitchRow title={t("useMemories")} note={t("useMemoriesNote")}
          checked={switches.use} disabled={!switches.enabled} onChange={(value) => void write("memories.use_memories", value)} />
        <SwitchRow title={t("addToMemories")} note={t("addToMemoriesNote")}
          checked={switches.generate} disabled={!switches.enabled} onChange={(value) => void write("memories.generate_memories", value)} />
        <SwitchRow title={t("includeOutside")} note={t("includeOutsideNote")}
          checked={switches.external} disabled={!switches.enabled} onChange={(value) => void write("memories.disable_on_external_context", !value)} />
      </SettingCard>
      {bridge.recall.available() ? (
        <SettingCard legend={t("earlierQuestions")} className="recall">
          <SwitchRow title={t("searchEarlier")} note={t("searchEarlierNote")}
            checked={prefs.recallQuestions} onChange={(value) => onChange({ recallQuestions: value })} />
        </SettingCard>
      ) : null}
      {bridge.memoryFiles.available() ? <Kept note><MemoryFiles notice={notice} /></Kept> : null}
      <SettingCard>
        <SettingRow title={t("deleteMemories")} note={status ? status.v2ConsolidatedThreads === 1 ? t(status.v2Ready ? "oneRemembered" : "oneRememberedPending") : line(status.v2Ready ? "manyRemembered" : "manyRememberedPending", { n: status.v2ConsolidatedThreads }) : undefined}>
          <button className="danger-button" aria-label={t("deleteMemories")} onClick={() => window.confirm(t("deleteMemoriesAsk")) && resetMemories().then(() => memoryStatus().then(setStatus)).catch(notice)}><Icon name="trash" size={14} />{t("deleteKey")}</button>
        </SettingRow>
      </SettingCard>
    </>
  );
}

/** What the app says about the files it knows (electron/src/memoryfiles.ts), in this window's language. */
const MEMORY_ABOUT: Record<string, DesktopMessage> = {
  "What every new chat starts with": "memorySummaryAbout",
  "The index the agent searches when a task needs it": "memoryIndexAbout",
};

/** What the agent remembers, one file at a time (DESKTOP §16 B17): shown, edited, saved. */
function MemoryFiles({ notice }: { notice: (error: unknown) => void }) {
  const { text: t } = useDesktopText();
  const [files, setFiles] = useState<bridge.MemoryFile[] | null>(null);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  // A file being saved takes no typing: its box is emptied of the draft when the answer comes.
  const [saving, setSaving] = useState<Record<string, boolean>>({});
  const load = useCallback(() => bridge.memoryFiles.list().then((list) => { setFiles(list); setDrafts({}); }).catch((error) => { setFiles([]); notice(error); }), [notice]);
  useEffect(() => { void load(); }, [load]);
  if (files === null) return null;
  return (
    <SettingCard legend={t("whatIsRemembered")} className="memory-files">
      {files.length === 0 ? <SettingRow title={t("nothingRemembered")} note={t("nothingRememberedNote")} /> : files.map((file) => {
        const text = drafts[file.name] ?? file.text;
        const changed = drafts[file.name] !== undefined && drafts[file.name] !== file.text;
        return (
          <div key={file.name} className="setting-row stacked memory-file">
            <label className="field">
              <span><code>{file.name}</code>: {MEMORY_ABOUT[file.about] ? t(MEMORY_ABOUT[file.about]) : file.about}</span>
              <textarea rows={8} aria-label={file.name} value={text} readOnly={file.cut || saving[file.name]} spellCheck={false} onChange={(event) => { const value = event.target.value; setDrafts((now) => ({ ...now, [file.name]: value })); }} />
            </label>
            {file.cut ? <p className="dialog-note">{t("memoryTooLong")}</p> : (
              <div className="buttons">
                <button disabled={!changed || saving[file.name]} onClick={() => { setSaving((now) => ({ ...now, [file.name]: true })); void bridge.memoryFiles.save(file.name, text, file.version).then(async (result) => {
                  const refused = result === "changed";
                  const current = (await bridge.memoryFiles.list()).find((item) => item.name === file.name);
                  if (refused) notice(new Error(!current ? "The memory file is not there any more. Your edit was not saved; it is still in the box: copy it if you want to keep it."
                    : current.cut ? "The memory file is now too large to edit here. Your edit was not saved; it is still in the box: copy it if you want to keep it."
                      : "The memory file changed. Your edit was not saved; it is still in the box. Undo shows the new text, Save replaces it."));
                  // Other drafts keep the versions they were edited from.
                  setFiles((now) => now?.flatMap((item) => item.name === file.name ? (current ? [current] : refused ? [item] : []) : [item]) ?? null);
                  // A refused edit stays in the box.
                  if (!refused) setDrafts(({ [file.name]: _saved, ...rest }) => rest);
                }).catch(notice).finally(() => setSaving((now) => ({ ...now, [file.name]: false }))); }}>{t("save")}</button>
                <button disabled={!changed || saving[file.name]} onClick={() => setDrafts(({ [file.name]: _gone, ...rest }) => rest)}>{t("undo")}</button>
              </div>
            )}
          </div>
        );
      })}
      {files.length ? <SettingRow title={t("correctOrForget")} note={t("correctOrForgetNote")} /> : null}
    </SettingCard>
  );
}

/** Settings › Browser (DESKTOP_PARITY §2.9, §2.15): the preview tab's sites, developer mode, its data. */
function Browser({ prefs, onChange, notice }: SettingsProps) {
  const { text: t, line } = useDesktopText();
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
      <h3>{t("pageBrowser")}</h3>
      <p className="dialog-note">{line("browserNote", { key: shortcutLabel("previewOpen") })}</p>
      <SettingCard legend={t("internetSites")} className="sites">
        {sites.length === 0 ? <SettingRow title={t("noSites")} note={t("noSitesNote")} /> : null}
        {sites.map(([host, choice]) => (
          <SettingRow key={host} title={host}>
            <select aria-label={line("allowOrBlock", { site: host })} value={choice} onChange={(event) => set(host, event.target.value as "allow" | "block")}>
              <option value="allow">{t("allow")}</option>
              <option value="block">{t("block")}</option>
            </select>
            <button className="link-button" onClick={() => set(host, null)}>{t("askAgain")}</button>
          </SettingRow>
        ))}
        <form className="setting-row add-site" onSubmit={(event) => {
          event.preventDefault();
          const host = site.trim().toLowerCase().replace(/^[a-z]+:\/\//, "").split(/[/:?#]/)[0];
          if (host) set(host, "block");
          setSite("");
        }}>
          <input value={site} placeholder="example.com" aria-label={t("siteToBlock")} onChange={(event) => setSite(event.target.value)} />
          <button type="submit">{t("block")}</button>
        </form>
      </SettingCard>
      <SettingCard legend={t("developerMode")}>
        <SwitchRow title={t("previewDevTools")} note={t("previewDevToolsNote")}
          checked={prefs.previewDevTools} onChange={(value) => onChange({ previewDevTools: value })} />
      </SettingCard>
      <SettingCard legend={t("dataCard")}>
        <SettingRow title={t("browsingData")} note={t("browsingDataNote")}>
          <button onClick={() => bridge.preview.clear().then(() => notice(t("browsingDataCleared"))).catch(notice)}>{t("clearBrowsingData")}</button>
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
  const { locale, text: t, line } = useDesktopText();
  const [editing, setEditing] = useState(false);
  const words = prefs.dictationWords.length;
  return (
    <>
      <h3>{t("pageVoice")}</h3>
      <SettingCard title={t("dictationCard")}>
        <SettingRow title={t("speakInstead")} note={t("speakInsteadNote")}>
          <kbd aria-label={t("dictationShortcut")}>{shortcutLabel("voice") || t("noKey")}</kbd>
        </SettingRow>
        <SetUp commands={["ragon-admin voice start"]} />
      </SettingCard>
      <SettingCard title={t("dictionary")}>
        <SettingRow title={t("wordsToSpell")} note={words === 1 ? t("oneWordGiven") : words ? line("wordsGiven", { n: desktopNumber(words, locale) }) : t("noWordsGiven")}>
          <button aria-label={t("manageWords")} onClick={() => setEditing(true)}>{t("manage")}</button>
        </SettingRow>
      </SettingCard>
      {editing ? <Kept note><TextDialog title={t("wordsToSpell")} note={t("wordsDialogNote")} value={prefs.dictationWords.join("\n")} placeholder={"Ragon\nfetcher/client.py\nConnectionError"}
        onSave={(text) => { onChange({ dictationWords: wordsFromText(text) }); setEditing(false); }} onClose={() => setEditing(false)} /></Kept> : null}
    </>
  );
}

function Pets({ prefs, onChange, notice, setPage }: SettingsProps) {
  const { text: t } = useDesktopText();
  return (
    <>
      <h3>{t("pagePets")}</h3>
      <p className="dialog-note">{t("petsNote")}</p>
      <PetPreview label={t("petPreview")} size={prefs.petSize} image={prefs.petImage} box={t("quickBoxPreview")}
        action={<button type="button" className="pet-preview-customize" onClick={() => setPage("general")}>{t("customize")}</button>} />
      <SettingCard>
        <SwitchRow title={t("showPet")} checked={prefs.petShown} onChange={(value) => onChange({ petShown: value })} />
        <SettingRow title={t("petSizeRow")} note={t("petSizeNote")}>
          <select value={prefs.petSize} aria-label={t("petSize")} onChange={(event) => onChange({ petSize: event.target.value as Prefs["petSize"] })}>
            {(["small", "medium", "large"] as const).map((size) => <option key={size} value={size}>{t(size === "small" ? "sizeMini" : size === "medium" ? "sizeMedium" : "sizeLarge")}</option>)}
          </select>
        </SettingRow>
      </SettingCard>
      <fieldset className="setting-card">
        <legend className="setting-card-title">{t("petLook")}</legend>
        <div className="pet-looks">
        <label className="pet-look"><input type="radio" name="pet-look" checked={!prefs.petImage} onChange={() => onChange({ petImage: null })} />
          <span className="pet-picture"><RagonMark size={72} /></span><span className="pet-name">{t("ragonsRagon")}</span><span className="setting-note">{t("ragonsRagonNote")}</span></label>
        <label className="pet-look"><input type="radio" name="pet-look" checked={Boolean(prefs.petImage)} onChange={() => bridge.chooseImage().then((file) => file && onChange({ petImage: file })).catch(notice)} />
          <span className="pet-picture"><Icon name={prefs.petImage ? "smile" : "plus"} size={40} strokeWidth={1.25} /></span><span className="pet-name">{t("ownPicture")}</span><span className="setting-note">{prefs.petImage ? prefs.petImage.split(/[\\/]/).pop() : t("ownPictureNote")}</span></label>
        </div>
        {prefs.petImage ? <button className="link-button" onClick={() => bridge.chooseImage().then((file) => file && onChange({ petImage: file })).catch(notice)}>{t("chooseOtherPicture")}</button> : null}
      </fieldset>
    </>
  );
}

/** Settings › Suggested prompts (DESKTOP_PARITY §2.15, Phase 3 item 7). */
function Suggestions({ prefs, onChange }: SettingsProps) {
  const { text: t } = useDesktopText();
  return (
    <>
      <h3>{t("pageSuggestions")}</h3>
      <p className="dialog-note">{t("suggestionsNote")}</p>
      <SettingCard legend={t("nextMessage")}>
        <SwitchRow title={t("predictNext")} checked={prefs.suggestPrompts} onChange={(value) => onChange({ suggestPrompts: value })} />
      </SettingCard>
      <SettingCard legend={t("finishedSummaries")}>
        <SwitchRow title={t("summarizeChats")} note={t("summarizeChatsNote")}
          checked={prefs.summarizeThreads} onChange={(value) => onChange({ summarizeThreads: value })} />
      </SettingCard>
    </>
  );
}

/** Settings › Agents (DESKTOP_PARITY §2.13, Phase 3 item 10): the message board subagents post to each other on. */
function Agents({ readConfig, writeConfig, notice }: SettingsProps) {
  const { text: t } = useDesktopText();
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
      <h3>{t("pageAgents")}</h3>
      <p className="dialog-note">{t("agentsNote")}</p>
      <SettingCard>
        <SwitchRow title={t("subagentBoard")} note={t("subagentBoardNote")}
          checked={on === true} disabled={on === null} onChange={(value) => void set(value)} />
      </SettingCard>
    </>
  );
}
