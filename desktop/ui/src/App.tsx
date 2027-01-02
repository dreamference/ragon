// The Ragon UI (specs/DREAMFERENCE_RAGON_DESKTOP.md, specs/DREAMFERENCE_RAGON_ASK.md):
// Ask and Work, one page in two hosts. Ask is questions with no project, each thread in a scratch
// folder the host's policy layer creates; Work is projects and their threads. The selected
// thread's turns stream in the middle, approvals inline, and a composer starts a turn, steers a
// running one, or stops it. Everything goes through `ragon app-server`.
//
// Ask needs the policy layer that turns the `ask` prompt name into its text and confines the
// thread to its folder. Both hosts have it, from the same `policy.json`: `ragon web`
// (ragon-rs/web/src/policy.rs) and the desktop app's main process (desktop/electron/src/policy.ts).
// So both show Ask by default and Work one click away (`#work`).

import { isImeKey } from "./ime";
import { createContext, useCallback, useContext, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState, useSyncExternalStore, type ClipboardEvent, type DragEvent, type ReactNode } from "react";

import { checkAttachmentSize } from "../../shared/attachment-limits";
import { ASK_PROMPT, askDownloadHref, askThreads, askTitle, attachmentKind, attachmentName, baseName, fileKindLabel, insideFolder, isAskThread, turnInput, viewTabs, within, type Attached } from "./ask";
import * as bridge from "./bridge";
import { chipSummary } from "./ideContext";
import { mayLackLocalNetwork, modelWait, needsNodeChoice, pickable, primaryWait } from "./nodechoice";
import { copyText } from "./clipboard";
import { NO_CLOUD_TASKS, StartRow, withOlderTasks, type CloudTaskList } from "./StartRow";
import { TitleRow } from "./TitleRow";
import { ACCOUNT_HIDDEN, AccountKnown, Kept, outOfSight } from "./Kept";
import { Composer, PermissionPicker, permissionText, type ComposerAttachment } from "./ComposerView";
import { advisorLine } from "./advisor";
import { PromptHistory, browserMentioned, browserState, collaborationMode, reviewTarget, composeInput, effortChoices, effortFor, hasEffortLevels, isLongPaste, isServed, keyAnswer, mentionPath, modelFallbackLine, parseShell, parseSlash, pasteLabel, rememberModel, servedModels, turnErrorText, turnModel, userTexts, type SlashCommand } from "./composer";
import { Icon, RagonMark } from "./icons";
import { changeDiff, changeOperation, revertQuestion, underDirectory } from "./diff";
import { Keeping, draftKeyOf, unsentKeyOf, withDraft } from "./drafts";
import { DeskApprovalCard, DeskHeaderSwitch, DeskWorkspace, TaskFolderDialog } from "./DeskView";
import { deskViewField, folderViewMode, otherSpellings, withFolderView } from "./desk";
import type { FsReadDirectoryEntry } from "./protocol/v2/FsReadDirectoryEntry";
import { ThreadLoader, readThread } from "./loader";
import { inGitInternals, parentOf, resolvedPath } from "./files";
import { effectiveKeymap, keyAction, keyLabel, matches, setOverrides, macKeys, shortcutLabel } from "./keymap";
import { renderMarkdown } from "./markdown";
import { minimum as minimumTextContrast, ratio as textContrast } from "./admin/palette/contrast";
import { APPEARANCE_TOKENS, DEFAULT_PREFS, appearanceFor, claimOldPrefs, loadPrefs, readWebPrefs, savePrefs, type Prefs, type WebPrefsScope, type WorktreeLink } from "./prefs";
import { offeredPlugins, pluginMentions, type OfferedPlugin } from "./plugins";
import type { PluginMarketplaceEntry } from "./protocol/v2/PluginMarketplaceEntry";
import { theme, useShownTheme } from "./theme";
import { chatUnknown, composerElsewhere, RpcClient, RpcError, type ParamsOf } from "./rpc";
import { AdvisorAnswers } from "./AdvisorAnswers";
import type { FuzzyFileSearchResult } from "./protocol/FuzzyFileSearchResult";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { ServerRequest } from "./protocol/ServerRequest";
import type { Model } from "./protocol/v2/Model";
import type { PermissionProfileSummary } from "./protocol/v2/PermissionProfileSummary";
import type { QueuedSubmission } from "./protocol/v2/QueuedSubmission";
import type { SkillMetadata } from "./protocol/v2/SkillMetadata";
import type { Thread } from "./protocol/v2/Thread";
import type { Turn } from "./protocol/v2/Turn";
import type { ThreadGoal } from "./protocol/v2/ThreadGoal";
import type { ThreadItem } from "./protocol/v2/ThreadItem";
import type { ThreadResumeResponse } from "./protocol/v2/ThreadResumeResponse";
import type { UserInput } from "./protocol/v2/UserInput";
import type { Project } from "./protocol/v2/Project";
import {
  contextUse, initialState, isWorking, pauseLine, permissionChoices, projectFolders, projects, reduce, rowMark, SERVER_EXITED, subagents, threadMetadata, workingCount,
  type PendingRequest, type ThreadView, type TurnView,
  keepStops,
  readStops,
  type Update,
} from "./store";
import { BottomPanel, EnvironmentEditor, TerminalSurface, appendOutput, type TaskView } from "./BottomPanel";
import { CommandMenu } from "./CommandMenu";
import { ExtensionsView, type ExtensionsTab } from "./ExtensionsView";
import { ExploreView } from "./ExploreView";
import { GoalRow } from "./GoalRow";
import { LiveChecklist, TurnChecklist } from "./PlanChecklist";
import { ReviewPane } from "./ReviewPane";
import { FileTree } from "./FileTree";
import { FileView } from "./FileView";
import { ArtifactView } from "./ArtifactView";
import { LinkDialog } from "./LinkDialog";
import { ContinueDialog } from "./ContinueDialog";
import { continueInProject, continueTargets, type ContinueTarget } from "./continueproject";
import { artifactKind, createdArtifacts } from "./artifacts";
import { keptQuestions, transcript } from "./recall";
import { FileSearch } from "./FileSearch";
import { NewTabMenu, TabArea, type NewTabChoices } from "./TabArea";
import { PR_TAB, REVIEW_TAB, fileTab, previewTab, surfaceOf, tabbedTerminals, terminalTab, withTab, withoutTab, type WorkspaceTab } from "./tabs";
import { PreviewTab } from "./PreviewTab";
import { PullRequestsTab } from "./PullRequestsTab";
import { pullRequestDescription } from "./prtext";
import { SubagentsPanel } from "./SubagentsPanel";
import { AutomationRunBanner } from "./AutomationRunBanner";
import { badgeRuns, resolveAutomationPermissions, scheduledViewOn, type AutomationRun, type AutomationView } from "./automations";
import { AutomationsPanel, SavedAutomationsNote } from "./AutomationsPanel";
import { ScheduledView } from "./ScheduledView";
import { markRead, prunedNight, unreadRuns } from "./nightinbox";
import { SyncedView, useSynced } from "./SyncedView";
import { ActivityView } from "./ActivityView";
import { attentionList } from "./attention";
import { AUTOMATION_TOOL, CONSOLE_TOOL, MAX_LINES, TERMINAL_TOOL, consoleAnswer, linesAsked, terminalAnswer, threadWindowTools } from "./windowtools";
import { AutomationCreateCard } from "./AutomationCreateCard";
import { formatViewResponse, isAutomationThreadSource, isAutomationTool, isPhoneBridgeThreadCwd, mutationRequest, parseAutomationCall, toolReply } from "./automationtool";
import { predict } from "./suggestions";
import { MessageBoardView } from "./MessageBoardView";
import { boardOn, sqliteHome } from "./board";
import { commandText } from "./i18n/commandText";
import { WebSignIn } from "./WebSignIn";
import { DesktopLanguage, desktopLabel, desktopLanguagesEnabled, desktopLine, desktopNumber, useDesktopLanguage, useDesktopText, withParts } from "./i18n/desktop";
import { adminLocale, adminLocaleAttributes, createAdminI18n } from "./i18n";
import { SettingsDialog, settingsNavigation, settingsPageOf, type SettingsPage } from "./SettingsDialog";
import { SideChat } from "./SideChat";
import { firstMessage, keptMessage, keptName, sideChatParams, sideMessages } from "./sidechatstate";
import { agentsPath, initPrompt } from "./init";
import { editedTurn, recordVersion, stepVersion, versionsAt, type MessageVersions } from "./versions";
import { attemptKey, nextToSummarize, serverIdle, summarize, summaryMatches, summaryOf, withSummary } from "./summaries";
import { ClosedSurfaces, History, UndoStack, nextScale, type MenuEntry, type Place } from "./shell";
import { FIND_MATCH_LIMIT, findRanges, mark } from "./find";
import { nearBottom } from "./follow";
import { chronological, moveToSection, nextAttention, pinnedFirst, readThreadPages, recentThreads, renameStart, stepThread, THREAD_PAGES, threadLink, toggled, type Section } from "./threads";
import { TerminalHub, decode, terminalMessage, terminalRunning, type TerminalSession } from "./terminal";
import { answersFor, composerOf, type WindowsState } from "./windows";
import { NewThreadOptions, WorktreeHeader, type NewThreadChoice } from "./WorktreeControls";
import { AT_START, Destination, modeAt, type Front, type NextChat } from "./destination";
import { CloudTaskView } from "./CloudTaskView";
import { ApprovalStrip } from "./ApprovalStrip";
import { approvalScope, Asked, askedItem, isApproval, mayAnswer, same, type ApprovalAnswer, type AskedItem, type Seen } from "./approval-scope";
import { ChatMenu } from "./ChatMenu";
import { chatMenuEntries } from "./chatMenuItems";
import { blocks, isResult, stepsLabel, workBlocks, workedFor, type Block } from "./steps";
import { PositionRail } from "./PositionRail";
import { ScopeLines, ScopeUnshown } from "./ScopeLines";
import { deskFeatures, fileChangePaths, plainApproval } from "./desk-approvals";
import { commandChoices, FILE_CHOICES, phoneChoices } from "./approvals";
import { OutputView } from "./OutputView";
import { attachVisibilityResume } from "./resume";
import { busyHere, busyInCheckouts, checkoutKey, sameCheckout, workingChats } from "./checkouts";
import { drawDiagrams } from "./diagrams";
import { AgentMark } from "./agentmarks";
import { ExportDialog } from "./ExportDialog";
import { sameRemote } from "./links2";
import { GitBar } from "./GitBar";
import { backTarget, DrawerFiles, NARROW_MEDIA_QUERY } from "./phone";
import { ReposView } from "./ReposView";
import {
  CHAT_WORK_PROMPT,
  chatRepos,
  checkoutThreadForCwd,
  isChatRepoCwd,
  openRepoForWork,
  setActiveChatRepoCwd,
  type ChatRepoState,
} from "./repos";
import { PathMenu, pathOf, type PathAction, type PathMenuState } from "./PathMenu";
import { QuestionCard } from "./QuestionCard";
import { BrowserFirstRunCard } from "./BrowserFirstRunCard";
import { firstRunToShow, parseFirstRun, withSeen, type BrowserFirstRun } from "./browserFirstRun";
import { InstallQuestionPage } from "./InstallQuestionPage";
import { showsWelcome, WelcomeDialog, type WelcomeChoice } from "./WelcomeDialog";
import { ACCOUNT_TOKEN_KEY, accountConfirmed, accountKey, windowOwner, accountView, behindTheGate, chipText, dismissible, gateShut, isGate, nodeName, primaryLine, say, SIGN_IN_FIRST, ACCOUNT_UNREAD, OTHER_ACCOUNT, type AccountState, type AdminState } from "./account";
import { AccountGate, type GateStopTurn } from "./AccountGate";
import { NoteDialog, PrimaryDialog, UnlinkedDialog, type PrimaryCalls, type PrimaryTaken } from "./PrimaryDialog";
import type { PrimaryKind } from "./primary";
import { usePromptEstimate, withPasted } from "./contextRing";
import { StatusButton, statusLines } from "./StatusButton";
import { DOCS_URL } from "./docslink";
import { slowerModeLabel } from "./slowerMode";
import { ActivitySidebar, AvatarMenu, FirstSteps, ModeSwitch as AskWorkSwitch, RowPreview, SearchPalette, SidebarFoot, SpaceRail, TipButton, type Space } from "./SidebarParts";
import { AdminConnecting, AdminShell, ModeSwitch } from "./admin/AdminShell";
import { adminLocation, navigateAdmin, principalChanged, readAdminRoute, watchAdminRoute } from "./admin/navigation";
import { connectAdmin, webAdminMessage } from "./admin/production";
import { connectAsk } from "./admin/ask/connect";
import type { AskPorts } from "./admin/ask/port";
import { adminOnlyInBrowser, canAdmin, mockPrimary, storedAccountRole, webBrowserOnly, webWindowOwner, webSession, type AdminTransport, type Session } from "./admin/transport";
import { AskFiles } from "./AskFiles";
import { BrowserCard } from "./BrowserCard";
import { type BrowserModeState, isBrowserToolCall, threadBrowserModes, vettedBrowserShotPath } from "./browserCardModel";
import { toolView, type ToolView } from "./toolitems";
import { latestFindings } from "./findings";
import { threadContext, withThreadContext } from "./tonight";
import { NightCards } from "./NightCards";
import { tasksOf, tieTask } from "./nightthread";
import { ProjectDialog, giveFolder } from "./ProjectDialog";
import { SshProjectDialog } from "./SshProjectDialog";
import { sshProject } from "./bridge";
import { ProjectPage } from "./ProjectPage";
import type { ListMcpServerStatusResponse } from "./protocol/v2/ListMcpServerStatusResponse";
import { contextItem, contextStamp, isContextText, isRemoved, knowledgeCollection, movedBefore, ordered, needsFolder, canComposeHere, startsWithoutFolder, looksLikeFilesTask, primaryFolder, projectContext, secondaryFolders, shownProjects, withMetadata, REMOVED_KEY, type KnowledgeFile } from "./projects";
import { ElicitationCard } from "./ElicitationCard";
import { elicitationAnswer, shownElicitation } from "./elicitation";
import { ACROSS_REPOS_KEY, carry, defaultCheckout, projectFolder, sourceFolder, turnCwd, worktreeSettings, type WorktreeSettings } from "./worktrees";
import { clicked, deleteQuestion, forgetThreads, NO_CHOICE, present, type Choice } from "./selection";
import { SelectionBar } from "./SelectionBar";
import { AppSendQueue, SendQueue, type Refused, type Sends, type Turn as SendTurn } from "./sendQueue";
import { clientMessageId, commitMessage, dropQueued, forkAt, forkThread, interruptTurn, listQueue, movedQueue, reorderQueued, sendMessage, steerQueued, stricter, ThreadPermissions, takeBack, updateQueued, type Listen, type SendOptions } from "./turns";

/** When a thread that came back from a pause is read again: the router answers once its held input is delivered. */
const REREAD_DELAYS_MS = [1000, 3000, 8000, 20000];

const CLIENT_INFO = { name: "ragon_desktop", title: "Ragon", version: "0.1.0" };

/** Server requests this window answers by asking the user; the rest are answered without asking. */
const ASKED = new Set<ServerRequest["method"]>([
  "item/commandExecution/requestApproval",
  "item/fileChange/requestApproval",
  "item/permissions/requestApproval",
  "item/tool/requestUserInput",
  "mcpServer/elicitation/request",
  "execCommandApproval",
  "applyPatchApproval",
]);

type View = "ask" | "work";

const HOST = bridge.host();
/** The checkout a message or a command works in, reserved until it is under way; `targetKnown` names its chat once there is one. */
type Claim = { release: () => Promise<void>; targetKnown: (thread: Thread) => void };
const enclosingRoot = async (folder: string) => (await bridge.git.enclosing(folder))?.root ?? null;
/** The editor's panel shows Work alone (IDE_EXTENSION §3.3): no rail, no Ask, no Settings, Scheduled or Customize. */
const IN_EDITOR = HOST === "ide";
/** Whether `[features] desktop_review_settings` is on: Command review is the desktop app's alone. */
const reviewSettingsOn = (config: Record<string, unknown> | null): boolean =>
  HOST === "electron" && (config?.features as Record<string, unknown> | undefined)?.desktop_review_settings === true;

function initialView(): View {
  return IN_EDITOR || typeof location !== "undefined" && (location.hash === "#work" || location.hash.startsWith("#popout=") || location.hash.startsWith("#pane=")) ? "work" : "ask";
}

/** The state of a page the editor's panel does not have: there, opening it says where it is instead. */
function useAppPage<T>(closed: T, say: { readonly current: (words: string) => void }): [T, (next: T | ((now: T) => T)) => void] {
  const [page, setPage] = useState<T>(closed);
  const open = useCallback((next: T | ((now: T) => T)) => {
    if (!IN_EDITOR) return setPage(next);
    if ((typeof next === "function" ? (next as (now: T) => T)(closed) : next) !== closed) say.current("That page is in the Ragon app.");
  }, [closed, say]);
  return [page, open];
}

/** A pop-out window's thread (`#popout=<id>`, DESKTOP_PARITY §2.1): that thread alone, no sidebar. */
const POPOUT: string | null = typeof location !== "undefined" && location.hash.startsWith("#popout=") ? decodeURIComponent(location.hash.slice(8)) : null;
/** The commands that work behind the account gate: they leave the app or change its text size, and reach nothing in it. */
const GATE_COMMANDS: ReadonlySet<string> = new Set(["quit", "fontBigger", "fontSmaller", "fontReset"]);


/** When a reading of the account that failed is made again, in ms, before the ordinary one every 30 s. */
const ACCOUNT_RETRIES = [2_000, 5_000, 10_000];

/** The thread a server request is about, if it names one. */
const requestThread = (request: ServerRequest): string | null => {
  const thread = (request.params as { threadId?: unknown } | undefined)?.threadId;
  return typeof thread === "string" ? thread : null;
};

/** A file picked, pasted or dropped for the next message, not yet sent. */
interface PendingFile {
  id: number;
  file: File;
  name: string;
  kind: "image" | "file";
  preview: string | null;
  /** Where it already is on disk (a Work image dropped in the app): sent by path, never uploaded. */
  path: string | null;
  /** A long paste's text (DESKTOP_PARITY_CLAUDE §4.6): uploaded as a file in Ask, written into the message in Work. */
  text?: string;
}

/**
 * Where a message of a new chat or question belongs that was not sent (#3795): the one place it was written for, kept with it.
 * Its words and files are the draft `unsentKeyOf(id)`, its own, so no other place's composer can come to hold them.
 */
interface Unsent {
  id: number;
  /** Whose it is (drafts.ts `Keeping`). */
  tenure: number;
  view: View;
  place: NextChat;
  /** Local, Worktree or Cloud there; null for a question, and when the window's own mode could not be read. */
  choice: NewThreadChoice | null;
  incognito: boolean;
  /** The project's name when it was written, for when the project is not listed any more. */
  projectName: string | null;
  /** What Send found missing when it was tried again (its folder). */
  gone: string | null;
}

/** The same at Send, with what it says. `again`: it did not come from the new chat's draft (it was tried again, or is Quick Entry's), so what that holds is another message. */
interface Composed extends Unsent {
  words: string;
  files: PendingFile[];
  again: boolean;
}

/** A message in its chat's send queue (sendQueue.ts). */
interface Outgoing {
  message: Composed;
  /** Its chat; null until a new one is there. */
  to: Thread | null;
  /** Whether the composer is still for the new chat it was written for. */
  waits: () => boolean;
  /** Not a message to the agent but something else that waits its turn: a command, a cloud task. */
  other?: boolean;
  /** Its id at the server, and the turn that runs in its chat, once its turn has come (sendQueue.ts). */
  sent?: Pick<SendTurn, "id" | "running">;
}
/** Why a message was not sent, when that has been said already. */
const SAID = Symbol("said");

/** What a slash command printed, shown above the turns until dismissed. */
interface Info {
  title: string;
  body: ReactNode;
}

let nextPendingId = 1;
const NO_FILES: PendingFile[] = [];
/** What the arrow keys bring back while it is not known who is signed in: nothing. */
const NOT_RECALLED = new PromptHistory();
/** A chat keeps the project it was chosen for, or is not started: one that is gone is not left silently (#3795). */
const PROJECT_GONE = "The project chosen for this chat is not there any more. Choose a folder or a project for this chat first.";
/** What to do with a message whose own place is missing. */
const USE_HERE = "Your message is kept under \"Not sent\": choose a folder or a project, then Use here.";
/** A message whose account cannot be told is not taken up again (drafts.ts `Keeping`). */
const ACCOUNT_UNKNOWN = "It is not known right now which account is signed in. Your message is kept: try again in a moment.";
const ACCOUNT_CHANGED = "The account of this window is another one now. Messages that were not sent were thrown away.";
const ACCOUNT_LEFT = "You were signed out before this message was sent. It is kept until you sign in again.";
const INCOGNITO_LEFT = "The incognito question was left before its message was sent: the message was thrown away with it.";
const forgetPreviews = (files: PendingFile[]) => files.forEach((item) => item.preview && URL.revokeObjectURL(item.preview));

const IMAGE_TYPES = /^image\/(png|jpe?g|gif|webp)$/i;

/** The notice a new thread without a folder gets; it goes once a folder is named. */
const NAME_THE_FOLDER = "Name the project folder for the new chat.";

const reason = (error: unknown) => (error instanceof Error ? error.message : String(error));

export function App({ adminPreview = false }: { adminPreview?: boolean } = {}) {
  const [state, apply] = useReducer(reduce, initialState, (initial) => ({ ...initial, stops: readStops() }));
  /** Every change of the window's state but the chat in front: that takes a `Front` (`select`, `showOpened`). */
  const dispatch: (action: Update) => void = apply;
  /** Puts a chat in front, or none for a new one, unless something newer was chosen since `front` was taken. */
  const select = useCallback((front: Front, threadId: string | null): void => {
    if (front.take()) apply({ type: "select", threadId });
  }, []);
  /** A chat that a request opened: in front while `front` holds, otherwise only known, and its turns go on there (#3795, #3874). Says which. */
  const showOpened = useCallback((thread: Thread, front: Front): boolean => {
    const counts = front.take();
    apply({ type: counts ? "opened" : "loaded", thread });
    return counts;
  }, []);
  // The approvals waiting, up to the last message that came, drawn or not; its version draws the cards again.
  const [asked] = useState(() => new Asked());
  const [, drawAsked] = useState(0);
  useEffect(() => keepStops(state.stops), [state.stops]);
  const client = useMemo(() => new RpcClient(bridge.bridgeTransport), []);
  const [servedModel, setServedModel] = useState<string | null>(null);
  const servedModelRef = useRef(servedModel);
  servedModelRef.current = servedModel;
  /** Threads in Plan mode (§2.3); "" stands for the next new thread. */
  const [planning, setPlanning] = useState<Set<string>>(new Set());
  /** Threads the server holds, or held, in Plan mode: their turns say which mode they want (composer.ts `collaborationMode`). */
  const planned = useRef(new Set<string>());
  /** The account as last read, without waiting for a render, and whether its note was put away. */
  const accountNow = useRef<AccountState | null>(null);
  const putAwayNow = useRef(false);
  /** Cleared as soon as the account changes, and set only by a confirmed reading; `owner` is null when that names no ids to compare. */
  const confirmedNow = useRef<{ owner: string | null } | null>(null);
  const refusal = useRef(() => {
    if (gateShut(accountNow.current, putAwayNow.current, Boolean(POPOUT))) return SIGN_IN_FIRST;
    return confirmedNow.current ? null : ACCOUNT_UNREAD;
  });
  const accountRefusal = useCallback(() => refusal.current(), []);
  /** Settles with the first answer about the account, or its failure; null after it. */
  const firstAccount = useRef<{ waiting: Promise<void> | null; end: () => void }>(null!);
  if (!firstAccount.current) {
    let end = () => {};
    const waiting = new Promise<void>((resolve) => { end = resolve; });
    firstAccount.current = { waiting, end: () => { firstAccount.current.waiting = null; end(); } };
  }
  const [, redrawPermissions] = useReducer((times: number) => times + 1, 0);
  const threadPermissions = useMemo(() => new ThreadPermissions(client, redrawPermissions), [client]);
  // Threads are read to be viewed and resumed only when a request needs them loaded (loader.ts).
  const loader = useMemo(() => {
    const threads = new ThreadLoader((threadId) => client.request("thread/resume", { threadId, model: servedModelRef.current }));
    client.beforeRequest = (method, params) => {
      // What needs an account waits until the account was read once; what then happens is the gate's to say (`mayLeave`).
      const asked = behindTheGate(method) ? undefined : firstAccount.current.waiting;
      return asked ? asked.then(() => threads.before(method, params)) : threads.before(method, params);
    };
    client.mayLeave = (method) => {
      const refused = behindTheGate(method) ? null : refusal.current();
      if (refused) throw new Error(refused);
    };
    client.afterResponse = (method, result) => {
      threads.after(method, result);
      const opened = method === "thread/start" || method === "thread/resume" || method === "thread/fork" ? (result as Partial<ThreadResumeResponse> | null) : null;
      if (opened?.thread) threadPermissions.read(opened.thread.id, opened);
      // A thread that resumes in Plan mode (set before a reload, or in another client) shows it.
      const resumed = method === "thread/resume" ? (result as Partial<ThreadResumeResponse> | null) : null;
      const id = resumed?.collaborationMode?.mode === "plan" ? resumed.thread?.id : undefined;
      if (!id || planned.current.has(id)) return;
      planned.current.add(id);
      setPlanning((set) => new Set([...set, id]));
    };
    return threads;
  }, [client]);
  const [askRoot, setAskRoot] = useState<string | null>(null);
  const serverPlatform = useRef<string | null>(null);
  /** The chats were read once: until then the sidebar draws the outline of its rows. */
  const [chatsRead, setChatsRead] = useState(false);
  const [olderChatsLoading, setOlderChatsLoading] = useState(false);
  const [slowerMode, setSlowerMode] = useState<string | null>(null);
  const [updateVersion, setUpdateVersion] = useState<string | null>(null);
  const [profiles, setProfiles] = useState<PermissionProfileSummary[]>([]);
  /** The permissions of the next new chat; a chat that exists has its own (`threadPermissions`). */
  const [profile, setProfile] = useState(":workspace");
  const [approveForMe, setApproveForMe] = useState(false);
  const [airgap, setAirgap] = useState<bridge.Airgapped | null>(null);
  // The Advisor line (advisor.ts): `ragon advise --status`, read when the server is ready and after a consult; "waiting" while one runs.
  const [advisor, setAdvisor] = useState<bridge.AdvisorStatus | null>(null);
  const [advising, setAdvising] = useState(false);
  /** The node monitor's state (MONITORING §5.1), read every 30 s; null until the first answer. */
  const [monitor, setMonitor] = useState<bridge.MonitorChip | null>(null);
  useEffect(() => {
    let current = true;
    const read = () => bridge.monitorStatus().then((chip) => current && setMonitor(chip)).catch(() => current && setMonitor(null));
    read();
    const timer = window.setInterval(read, 30_000);
    return () => { current = false; window.clearInterval(timer); };
  }, []);
  /**
   * The window's own account (account.ts): read when the window opens and again on `account/updated`;
   * the dialog shows in a full window, the chip in every window. A note (a node set up elsewhere, a
   * node that cannot be asked) put away with Not now stays away until the state changes.
   */
  const [account, setAccount] = useState<AccountState | null>(null);
  const [accountPutAway, setAccountPutAway] = useState(false);
  const putAway = useCallback((away: boolean) => { putAwayNow.current = away; setAccountPutAway(away); }, []);
  const [signingOut, setSigningOut] = useState(false);
  const [webAccount, setWebAccount] = useState<Session | "refused" | null>(null);
  const [accountResolved, setAccountResolved] = useState(false);
  const adminSearch = useSyncExternalStore(watchAdminRoute, adminLocation, () => "");
  const adminOpen = readAdminRoute(adminSearch) !== null;
  const accountRead = useRef(0);
  /** Whose window it is, for words that go out after a wait (ProjectDialog.tsx, #4288). A failed reading tells nobody. */
  const whoseWindow = useMemo(() => {
    const read = () => (bridge.account.available() ? bridge.account.state().then(windowOwner) : webSession().then(webWindowOwner)).catch(() => null);
    return { read, last: () => confirmedNow.current?.owner ?? null };
  }, []);
  const accountRetry = useRef<{ timer: number | undefined; failed: number }>({ timer: undefined, failed: 0 });
  /** Whose the words and files are that this window keeps, and what a change of that does (`accountIs`). */
  const keeping = useMemo(() => new Keeping(), []);
  const [tenure, setTenure] = useState(keeping.now);
  /** Whether it is known who is signed in (`keeping.sure`, as drawn). While it is not, what is kept is out of sight (Kept.tsx). */
  const [known, setKnown] = useState(true);
  /** Where the user was typing when it went out of sight. */
  const typingAt = useRef<{ field: HTMLInputElement | HTMLTextAreaElement; from: number | null; to: number | null } | null>(null);
  const showKept = useCallback((sure: boolean) => {
    const field = document.activeElement;
    if (!sure && (field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement)) typingAt.current = { field, from: field.selectionStart, to: field.selectionEnd };
    setKnown(sure);
  }, []);
  useLayoutEffect(() => {
    if (!known) return;
    const at = typingAt.current;
    typingAt.current = null;
    // Not when it was thrown away, or the user went on elsewhere.
    if (!at?.field.isConnected || (document.activeElement && document.activeElement !== document.body)) return;
    at.field.focus();
    if (at.from !== null) at.field.setSelectionRange(at.from, at.to);
  }, [known]);
  const accountIsRef = useRef<(key: string | null) => void>(() => {});
  const webPrefsScope = useRef<WebPrefsScope>(null);
  const webPrefsToken = useRef<string | null>(null);
  const webPrefsMigration = useRef<AbortController | null>(null);
  const selectWebPrefs = useRef<(scope: WebPrefsScope, migrate?: boolean) => Promise<void> | void>(() => {});
  useEffect(() => () => webPrefsMigration.current?.abort(), []);
  const publicPage = HOST === "web" && document.documentElement.dataset.publicSession === "1";
  const publicUser = publicPage ? document.documentElement.dataset.publicAccount : null;
  const readAccount = useCallback(async (refresh = false) => {
    const seq = ++accountRead.current;
    // Keep preferences across a missed read only for the credential that confirmed them.
    const storedToken = () => localStorage.getItem(ACCOUNT_TOKEN_KEY);
    const unansweredScope = () => publicPage ? publicUser ?? null
      : webPrefsToken.current === storedToken() ? webPrefsScope.current : null;
    try {
      if (bridge.account.available()) {
        const next = await bridge.account.state();
        if (seq !== accountRead.current) return;
        accountNow.current = next;
        confirmedNow.current = accountConfirmed(next) ? { owner: windowOwner(next) } : null;
        accountIsRef.current(accountKey(next));
        setAccount(next);
        // A note put away stays away; the dialog of a node that now asks for a sign-in does not.
        if (!refresh || !dismissible(accountView(next))) putAway(false);
      } else {
        const next = await webSession();
        if (seq !== accountRead.current) return;
        const owner = await webWindowOwner(next);
        if (seq !== accountRead.current) return;
        // `undefined` is the browser's own store, `null` is "not known yet": nothing is read or written.
        let scope: WebPrefsScope = null;
        if (publicPage) scope = publicUser ?? null;
        else if (next === null) scope = unansweredScope();
        else if (next !== "refused") {
          scope = next.signedIn ? next.user : next.accounts === false && next.local ? undefined : null;
          if (scope !== null) webPrefsToken.current = storedToken();
        }
        const checkBrowserOnly = !publicPage && next === null && typeof scope !== "string";
        const migration = selectWebPrefs.current(scope, true);
        confirmedNow.current = owner === null ? null : { owner };
        accountIsRef.current(next === "refused" ? "" : owner);
        setWebAccount(next);
        if (checkBrowserOnly) {
          const checkedToken = storedToken();
          const browserOnly = await webBrowserOnly();
          if (seq !== accountRead.current) return;
          if (checkedToken !== storedToken() || browserOnly === null) {
            selectWebPrefs.current(unansweredScope());
          } else {
            if (browserOnly) webPrefsToken.current = checkedToken;
            selectWebPrefs.current(browserOnly ? undefined : null);
          }
        }
        await migration;
        if (seq !== accountRead.current) return;
      }
      accountRetry.current.failed = 0;
      window.clearTimeout(accountRetry.current.timer);
      setAccountResolved(true);
    } catch {
      if (seq !== accountRead.current) return;
      confirmedNow.current = null;
      accountIsRef.current(null);
      // A reading that failed signs nobody in: a dialog that was up stays (#4314).
      if (!isGate(accountView(accountNow.current))) accountNow.current = null;
      setAccount(accountNow.current);
      setWebAccount(null);
      if (HOST === "web") selectWebPrefs.current(unansweredScope());
      // Read again soon, not only at the next ordinary reading (#4289).
      const wait = ACCOUNT_RETRIES[accountRetry.current.failed++];
      window.clearTimeout(accountRetry.current.timer);
      if (wait !== undefined) accountRetry.current.timer = window.setTimeout(() => void readAccountRef.current(true), wait);
    } finally {
      if (seq === accountRead.current) firstAccount.current.end();
    }
  }, [publicPage, publicUser, putAway]);
  const readAccountRef = useRef(readAccount);
  readAccountRef.current = readAccount;
  /** Reads the account after a sign-in or a sign-out, here or anywhere else: what is on its way waits for the answer. */
  const accountChanged = useCallback((refresh = false) => {
    // Until it is read again, who is signed in is not known.
    confirmedNow.current = null;
    if (HOST === "web") selectWebPrefs.current(publicUser ?? null);
    keeping.changing();
    showKept(false);
    return readAccount(refresh);
  }, [keeping, publicUser, readAccount, showKept]);
  const accountChangedRef = useRef(accountChanged);
  accountChangedRef.current = accountChanged;
  useEffect(() => {
    void readAccount();
    const refresh = () => { void readAccount(true); };
    // The browser's other pages keep the signed-in account in one place (admin/transport.ts).
    const stored = (event: StorageEvent) => { void (HOST === "web" && event.key === ACCOUNT_TOKEN_KEY ? accountChanged(true) : readAccount(true)); };
    const timer = window.setInterval(refresh, 30_000);
    window.addEventListener("storage", stored);
    return () => { ++accountRead.current; window.clearInterval(timer); window.clearTimeout(accountRetry.current.timer); window.removeEventListener("storage", stored); };
  }, [accountChanged, readAccount]);
  const webSignInRequired = HOST === "web" && webAccount === "refused";
  const adminSession = HOST === "web" ? (webAccount === "refused" ? null : webAccount) : account;
  const allowed = !POPOUT && canAdmin(adminSession);
  // A node without accounts: the app asks the primary nothing and says where Admin is opened (adminOnlyInBrowser).
  const adminInBrowser = allowed && adminOnlyInBrowser(HOST, adminSession);
  // A refused account that was no admin's gains nothing from Admin's sign-in: the switch stays away.
  const canOpenAdmin = allowed || (webSignInRequired && storedAccountRole() !== "user");
  const principal = allowed ? JSON.stringify([adminSession.accounts, adminSession.user]) : null;
  const previewTransport = useMemo(() => adminPreview && principal ? mockPrimary() : null, [adminPreview, principal]);
  const [connectAttempt, setConnectAttempt] = useState(0);
  const [connectedAdmin, setConnectedAdmin] = useState<{ principal: string; attempt: number; transport: AdminTransport | null | undefined; ask?: AskPorts; lastSuccess?: number; state?: AdminState | null; failure?: unknown }>();
  const attempted = connectedAdmin?.principal === principal && connectedAdmin?.attempt === connectAttempt;
  const adminTransport = previewTransport ?? (attempted ? connectedAdmin?.transport : undefined);
  // The Ask ports are built once per connection, beside the transport: a new object per render would
  // restart the box's session. The preview's mock ports come from the shell itself.
  const adminAsk = previewTransport ? undefined : attempted ? connectedAdmin?.ask : undefined;
  const adminAccounts = adminSession?.accounts;
  const previousPrincipal = useRef<string | null>(null);
  useLayoutEffect(() => {
    const changed = principalChanged(previousPrincipal.current, principal);
    previousPrincipal.current = principal;
    if (changed) setConnectedAdmin(undefined);
    if (!webSignInRequired && (changed || (accountResolved && !allowed)) && readAdminRoute(adminSearch)) {
      navigateAdmin(null, "replace");
    }
  }, [accountResolved, adminSearch, allowed, principal, webSignInRequired]);
  useEffect(() => {
    if (!adminOpen || !principal || adminPreview || adminInBrowser || !readAdminRoute(adminLocation())) return;
    let active = true;
    setConnectedAdmin(previous => previous?.principal === principal
      ? { ...previous, attempt: connectAttempt, transport: undefined } : undefined);
    // The host's send goes to connectAdmin alone: its gate is then on every Admin message, Ask's included.
    void connectAdmin(HOST === "electron" ? bridge.adminMessage : webAdminMessage, adminAccounts === true)
      .then(transport => { if (active) setConnectedAdmin({ principal, attempt: connectAttempt, transport, ask: connectAsk(transport), lastSuccess: Date.now() }); })
      .catch(async (failure: unknown) => {
        // After a restart or a sign-in in the terminal the app has no Admin grant yet: ask for the password, not for a retry.
        const state = HOST === "electron" && adminAccounts === true
          ? await bridge.account.adminState().catch(() => null) : null;
        if (active) setConnectedAdmin(previous => ({
          principal, attempt: connectAttempt, transport: null, state, failure,
          lastSuccess: previous?.principal === principal ? previous.lastSuccess : undefined,
        }));
      });
    return () => { active = false; };
  }, [adminOpen, principal, adminAccounts, adminPreview, adminInBrowser, connectAttempt]);
  // The question is about one node, account and session, which the name shown does not tell apart: when
  // another one is active at the next account read, what was typed goes and Admin asks for that one.
  const askedBinding = attempted && connectedAdmin?.transport === null && connectedAdmin.state?.wants ? connectedAdmin.state.binding : null;
  useEffect(() => {
    if (!askedBinding) return;
    let active = true;
    void bridge.account.adminState().then(state => {
      if (active && (state.wants ? state.binding : null) !== askedBinding) setConnectAttempt(attempt => attempt + 1);
    }, () => undefined);
    return () => { active = false; };
  }, [account, askedBinding]);
  const [companyEnded, setCompanyEnded] = useState<{ seq: number; success: boolean; loginId: string | null } | null>(null);
  const accountFace = accountView(account);
  const webProfile = publicUser
    ? { name: publicUser, line: null }
    : HOST === "web" && !publicPage && webAccount !== "refused" && webAccount?.signedIn && webAccount.user
      ? { name: webAccount.user, line: webAccount.role }
      : null;
  const profileFace = account && accountFace.kind === "signedIn"
    ? { name: accountFace.user, line: chipText(account, accountFace) }
    : webProfile;
  const accountGate = account && isGate(accountFace) && !accountPutAway && !POPOUT ? account : null;
  /** Whether a command may run now: behind the account gate only those that leave the app or change its text size. */
  const commandAllowed = (id: string) => !accountGate || GATE_COMMANDS.has(id);
  /** A web address clicked in an answer, waiting for the user's yes (LinkDialog.tsx). */
  const [linkAsked, setLinkAsked] = useState<{ url: string; thread: string | null; airgappedOn: boolean } | null>(null);
  /** An Ask question being continued in a project (DESKTOP §16 B33, ContinueDialog.tsx); busy while it is forked. */
  const [continuing, setContinuing] = useState<{ thread: Thread; label: string; busy: boolean } | null>(null);
  // Where the next new chat goes (destination.ts): every way to a place sets it when it begins, and Send reads only this.
  const [windowNext, showNext] = useState<NextChat>(AT_START);
  const destination = useMemo(() => new Destination(showNext), []);
  /** The prompt the last link put into the new chat's draft. */
  const linkPrompt = useRef<string | null>(null);
  const [taskFolderOpen, setTaskFolderOpen] = useState(false);
  const [deskDetails, setDeskDetails] = useState<string | null>(null);
  const [deskStart, setDeskStart] = useState<{ id: string; cwd: string; entries: FsReadDirectoryEntry[] } | null>(null);
  const [view, applyView] = useState<View>(initialView);
  /** Shows Ask or Work, whatever chat is in front, unless something newer was chosen since `front` was taken. */
  const putView = useCallback((front: Front, next: View): void => {
    if (front.take()) applyView(next);
  }, []);
  // One draft per thread (drafts.ts); `setDraft` writes the one in front, `setDraftFor` a named one.
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [serverProjects, setServerProjects] = useState<Project[]>([]);
  /** Messages that were not sent and have no chat of their own to wait in (#3795). */
  const [unsent, setUnsent] = useState<Unsent[]>([]);
  /** The one of them that was put into the composer, while the window's place (`turn`) is the one it was put there at. */
  const [opened, setOpened] = useState<{ id: number; turn: number } | null>(null);
  /** The project named by `id`, while it is still shown. */
  const projectNamed = (id: string | null) => (id === null ? null : shownProjects(serverProjects).find((project) => project.id === id) ?? null);
  /** Why such a message cannot go to its own place, or null. */
  const missingFor = ({ view: where, place, incognito, projectName }: Unsent): string | null => {
    // An incognito question joins no project.
    if (where === "ask" && incognito) return null;
    if (where === "work" && place.held !== null) return "The place this message was written for was not known yet.";
    if (place.project === null) return null;
    const project = projectNamed(place.project);
    if (!project) return `The project ${projectName ?? "this message was written for"} is not there any more.`;
    return where === "work" && place.folder && !primaryFolder(project) ? `The project ${project.name} has no folder any more.` : null;
  };
  const [activeCloudTask, applyCloudTask] = useState<bridge.CloudTaskSnapshot | null>(null);
  const updateCloudTask = useCallback((task: bridge.CloudTaskSnapshot) => {
    applyCloudTask((shown) => (shown?.id === task.id ? task : shown));
  }, []);
  // It is in the composer or in the list, never in both and never in neither: whatever else is put in front, it is listed again.
  const openedMessage = opened && !state.selected && !(view === "work" && activeCloudTask) && opened.turn === windowNext.turn
    ? unsent.find((message) => message.id === opened.id && message.tenure === tenure && message.view === view && missingFor(message) === null) ?? null : null;
  const left = opened !== null && openedMessage === null;
  // And it stays there: it does not come back by itself, over what is written by then.
  useEffect(() => { if (left) setOpened(null); }, [left]);
  /** Where what the composer holds goes: the opened message's own place, else the window's. */
  const next = openedMessage?.place ?? windowNext;
  // The folder named, the notice asking for it goes (it stayed until a restart).
  useEffect(() => {
    if (next.folder) dispatch({ type: "dropNotice", message: NAME_THE_FOLDER });
  }, [next.folder]);
  /** The draft of the chat `threadId`, or of a new one in `where`: the present account's, unless a message brings its own. */
  const keyOf = (where: View, threadId: string | null, of = keeping.now) => draftKeyOf(where, threadId, of);
  const draftKey = openedMessage ? unsentKeyOf(openedMessage.id, openedMessage.tenure) : keyOf(view, state.selected, tenure);
  const draft = known ? drafts[draftKey] ?? "" : "";
  const draftKeyRef = useRef(draftKey);
  draftKeyRef.current = draftKey;
  /** The same without waiting for a render, as `attachedRef` below. */
  const draftsRef = useRef(drafts);
  const setDraftFor = useCallback((key: string, value: string | ((current: string) => string)) => {
    // An answer that comes late writes for whoever asked: nobody else, and no question that is deleted.
    if (keeping.whoseKey(key) === "gone") return;
    draftsRef.current = withDraft(draftsRef.current, key, value);
    setDrafts(draftsRef.current);
  }, [keeping]);
  const setDraft = useCallback((value: string | ((current: string) => string)) => {
    // Nothing takes the place of words that are out of sight; what is added to them is.
    if (keeping.sure || typeof value === "function") setDraftFor(draftKeyRef.current, value);
  }, [keeping, setDraftFor]);
  const [search, setSearch] = useState("");
  /** The chats of the view in which `term` was said (`thread/search`), for the search palette. */
  const [found, setFound] = useState<{ term: string; hits: { thread: Thread; snippet: string }[] } | null>(null);
  const [renaming, setRenaming] = useState<{ id: string; name: string } | null>(null);
  // The files attached to each draft, by the draft's key: a message takes its own along, and another chat's never shows them (#3795).
  const [attachedTo, showAttached] = useState<Record<string, PendingFile[]>>({});
  /** The same without waiting for a render: a second Send at once finds the files gone with the first. */
  const attachedRef = useRef(attachedTo);
  const pending = known ? attachedTo[draftKey] ?? NO_FILES : NO_FILES;
  const setFilesFor = useCallback((key: string, change: (list: PendingFile[]) => PendingFile[]) => {
    if (keeping.whoseKey(key) === "gone") return;
    attachedRef.current = { ...attachedRef.current, [key]: change(attachedRef.current[key] ?? NO_FILES) };
    showAttached(attachedRef.current);
  }, [keeping]);
  /** Throws away every draft and file that belongs to nobody any more; says whether there was one. */
  const dropGone = useCallback((): boolean => {
    const goes = (key: string) => keeping.whoseKey(key) === "gone";
    const files = Object.keys(attachedRef.current).filter((key) => goes(key) && attachedRef.current[key].length);
    const written = Object.keys(draftsRef.current).filter((key) => goes(key) && draftsRef.current[key].trim());
    files.forEach((key) => forgetPreviews(attachedRef.current[key]));
    attachedRef.current = Object.fromEntries(Object.entries(attachedRef.current).filter(([key]) => !goes(key)));
    draftsRef.current = Object.fromEntries(Object.entries(draftsRef.current).filter(([key]) => !goes(key)));
    showAttached(attachedRef.current);
    setDrafts(draftsRef.current);
    setUnsent((list) => list.filter((message) => keeping.whose(message.tenure) !== "gone"));
    return files.length + written.length > 0;
  }, [keeping]);
  const [sending, setSending] = useState(false);
  const [drawer, setDrawer] = useState(false);
  const drawerTrigger = useRef<HTMLButtonElement>(null);
  const chatsDrawer = useRef<HTMLElement>(null);
  useEffect(() => {
    if (drawer && drawerTrigger.current?.getClientRects().length) {
      chatsDrawer.current?.focus({ preventScroll: true });
    }
  }, [drawer]);
  const dismissDrawer = () => {
    setDrawer(false);
    drawerTrigger.current?.focus({ preventScroll: true });
  };
  const [narrow, setNarrow] = useState<boolean>(() =>
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia(NARROW_MEDIA_QUERY).matches
      : false,
  );
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") return;
    const query = window.matchMedia(NARROW_MEDIA_QUERY);
    setNarrow(query.matches);
    const onChange = (event: MediaQueryListEvent) => setNarrow(event.matches);
    query.addEventListener?.("change", onChange);
    return () => query.removeEventListener?.("change", onChange);
  }, []);
  const [prefs, setPrefs] = useState<Prefs>(DEFAULT_PREFS);
  const [models, setModels] = useState<Model[]>([]);
  const [modelChoice, setModelChoice] = useState<string | null>(null);
  // Only what the server serves is offered or sent (composer.ts `servedModels`, `turnModel`): a choice
  // the server does not serve, from a stale catalog or a model switch, counts as none.
  const pickerModels = servedModels(models, servedModel);
  const chosenModel = modelChoice && isServed(modelChoice, models, servedModel) ? modelChoice : null;
  const modelFor = (thread: { model?: string | null } | null | undefined) => turnModel(modelChoice, thread?.model ?? null, models, servedModel);
  const [picker, setPicker] = useState<"closed" | "open" | "recent">("closed");
  const [skills, setSkills] = useState<Record<string, SkillMetadata[]>>({});
  const [info, setInfo] = useState<Info | null>(null);
  const sayRef = useRef<(words: string) => void>(() => {});
  const [settingsOpen, setSettingsOpen] = useAppPage(false, sayRef);
  const [settingsPage, changeSettingsPage] = useState<SettingsPage>("general");
  const [connection, setConnection] = useState<bridge.LinkTarget["connection"]>();
  const setSettingsPage = useCallback((page: SettingsPage) => {
    setConnection(undefined);
    changeSettingsPage(page);
  }, []);
  const [menuOpen, setMenuOpen] = useState<false | "all" | "projects">(false);
  const [rowMenu, setRowMenu] = useState<string | null>(null);
  // Projects (projects.ts): the server's, the dialog that makes or edits one, the project a new thread
  // or question starts in, and the open project menu.
  const [projectDialog, setProjectDialog] = useState<{ project: Project | null } | null>(null);
  /** The dialog that is open now: one that was closed while its project was being saved is not this one any more. */
  const projectDialogRef = useRef(projectDialog);
  projectDialogRef.current = projectDialog;
  const [sshProjectTenure, setSshProjectTenure] = useState<number | null>(null);
  const sshProjectOwner = sshProjectTenure === null ? "gone" : keeping.whose(sshProjectTenure);
  const sshProjectOpen = sshProjectOwner !== "gone";
  const [sshProjectsEnabled, setSshProjectsEnabled] = useState(false);
  useEffect(() => {
    if (HOST === "electron") void sshProject.enabled().then(setSshProjectsEnabled).catch(() => {});
  }, []);
  /** Knowledge files removed in the project dialog, counted: the project's page reads its files again. */
  const [knowledgeChanges, setKnowledgeChanges] = useState(0);
  /** A permanent worktree is being made: one at a time, so a second click makes no second one. */
  const makingPermanent = useRef(false);
  /** The permanent worktrees made in this window: they are kept as such though saving the preference failed (#3795). */
  const [madePermanent, setMadePermanent] = useState<Record<string, string>>({});
  const [projectMenu, setProjectMenu] = useState<string | null>(null);
  /** The thread being exported (exportthread.ts) and the home folder its paths are redacted against. */
  /** The menu on a file's path (DESKTOP §16 B14). */
  const [pathMenu, setPathMenu] = useState<PathMenuState | null>(null);
  /** The first-run page (DESKTOP §16 B6), decided once the threads and preferences are read. */
  const [welcome, setWelcome] = useState(false);
  const [installAsk, setInstallAsk] = useState<bridge.InstallQuestion | null>(null);
  /** Its page was left with a primary chosen: not again before the next start, whatever reconnects. */
  const installPutOff = useRef(false);
  /** Files from answers (DESKTOP §16 B30): the list of what Ask's questions' folders hold. */
  const [askFilesOpen, setAskFilesOpen] = useState(false);
  /** The plugin a `ragon://plugins/<id>` link named, shown first in Skills and tools › Plugins (DESKTOP §16 B19). */
  const [pluginFocus, setPluginFocus] = useState<string | null>(null);
  const [exporting, setExporting] = useState<{ thread: Thread; title: string; home: string | null; opener: HTMLElement | null } | null>(null);
  const draggedHeader = useRef<string | null>(null);
  const projectReads = useRef(0);
  const loadProjects = useCallback(async () => {
    const read = ++projectReads.current;
    try {
      const answer = (await client.request("project/list", { limit: 200 })) as { data?: Project[] };
      if (read === projectReads.current) setServerProjects(answer.data ?? []);
    } catch {
      // What was read before stays: without its project a new chat would lose the project's name, instructions and folder (#3874).
    }
  }, [client]);
  /** A project just made or changed here, in the list at once: a chat may start in it before the list is read again. */
  const keepProject = (project: Project) => setServerProjects((list) => (list.some((each) => each.id === project.id) ? list.map((each) => (each.id === project.id ? project : each)) : [...list, project]));
  const [findOpen, setFindOpen] = useState(false);
  const [findQuery, setFindQuery] = useState("");
  const [findAt, setFindAt] = useState(0);
  const [findCount, setFindCount] = useState(0);
  const [onTop, setOnTop] = useState(false);
  const [planAvailable, setPlanAvailable] = useState(false);
  const [extensions, setExtensions] = useAppPage<ExtensionsTab | "explore" | null>(null, sayRef);
  const [scheduledOpen, setScheduledOpen] = useAppPage(false, sayRef);
  /** Where an open page draws its own sidebar (PageSide.tsx). */
  const [pageSide, setPageSide] = useState<HTMLElement | null>(null);
  const [userConfig, setUserConfig] = useState<Record<string, unknown> | null>(null);
  const language = useDesktopLanguage(HOST === "electron" && desktopLanguagesEnabled(userConfig));
  // Admin takes some strings when its modules load. Refresh that route like Admin's own language setting does.
  useEffect(() => {
    if (adminOpen && allowed && language.locale && language.locale !== adminLocale()) window.location.reload();
  }, [adminOpen, allowed, language.locale]);
  const desktopText = (key: Parameters<typeof desktopLabel>[0]) => desktopLabel(key, language.locale);
  const sharedText = createAdminI18n(language.locale ?? "en").t;
  useEffect(() => {
    if (HOST === "electron") bridge.appLanguage(language.locale).catch(() => {});
  }, [language.locale]);
  const [configRequirements, setConfigRequirements] = useState<{ allowedApprovalPolicies?: readonly string[] | null; allowedSandboxModes?: readonly string[] | null } | null>(null);
  /** The bell's activity view in the sidebar (R13), and the search palette (R14). */
  const [activitySide, setActivitySide] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  /** Bumped after each visit so Back and Forward re-read the history (it is not React state). */
  const [, setPlaceTick] = useState(0);
  /** The finished run Scheduled opens on (a thread's Night Shift card, DESKTOP §16 B40). */
  const [scheduledRun, setScheduledRun] = useState<string | null>(null);
  const [activityOpen, setActivityOpen] = useState(false);
  // Threads from the user's other devices, on `ragon web` with the node's sync hub on (SYNC Phase 1).
  const synced = useSynced(HOST === "web" && !POPOUT);
  const [forge, setForge] = useState(false);
  useEffect(() => {
    if (HOST === "web" && !POPOUT) void bridge.forgeAvailable().then(setForge).catch(() => {});
  }, []);
  const [syncedOpen, setSyncedOpen] = useState(false);
  /** The agent message board (Phase 3 item 10): whether config.toml has it on, and its view. */
  const [board, setBoard] = useState<{ on: boolean; sqliteHome: string | null }>({ on: false, sqliteHome: null });
  const [reviewSettings, setReviewSettings] = useState(false);
  /** Automations in Scheduled (`[features] scheduled_view`): the switch, what a link asked for, the run shown in Work, and the unread ones. */
  const [scheduledView, setScheduledView] = useState(false);
  const [automationAsked, setAutomationAsked] = useState<{ run: string | null } | null>(null);
  const [automationRun, setAutomationRun] = useState<{ run: AutomationRun; automation: AutomationView | null } | null>(null);
  const [automationsUnread, setAutomationsUnread] = useState<readonly AutomationRun[]>([]);
  /** The configuration this connection read; a new task waits for it (`commandReviewFields`), and a failed read is made again. */
  const configRead = useRef<Promise<Record<string, unknown> | null> | null>(null);
  const readUserConfig = useCallback((): Promise<Record<string, unknown> | null> => {
    if (configRead.current) return configRead.current;
    const read = client.request("config/read", {}).then((answer) => {
      const config = (answer as { config?: Record<string, unknown> }).config ?? null;
      setReviewSettings(reviewSettingsOn(config));
      setScheduledView(scheduledViewOn(config, HOST));
      return config;
    });
    configRead.current = read;
    read.catch(() => {
      if (configRead.current === read) configRead.current = null;
    });
    return read;
  }, [client]);
  const [boardOpen, setBoardOpen] = useState(false);
  /** Suggested follow-ups (Phase 3 item 7), by thread, until a new turn starts there. */
  const [suggestions, setSuggestions] = useState<Record<string, string[]>>({});
  const [agentsHidden, setAgentsHidden] = useState(false);
  const [memoryModes, setMemoryModes] = useState<Record<string, "enabled" | "disabled">>({});
  const [nightUnseen, setNightUnseen] = useState(0);
  const [goalEditing, setGoalEditing] = useState(false);
  const [naming, setNaming] = useState<{ thread: string; name: string } | null>(null);
  const selectedRef = useRef<string | null>(null);
  const updatePrefsRef = useRef<(values: Partial<Prefs>) => void>(() => {});
  const places = useMemo(() => new History(), []);
  const undoStack = useMemo(() => new UndoStack(), []);
  const closedSurfaces = useMemo(() => new ClosedSurfaces(), []);
  /** Set while back/forward moves the window, so the move is not recorded as a new place. */
  const travelling = useRef(false);
  /** The tab area's tabs (§2.1, §2.8): Review and file tabs, and the one in front. */
  const [tabs, setTabs] = useState<WorkspaceTab[]>([]);
  /** The next new question is incognito (DESKTOP_PARITY_CLAUDE §4.3): the header's switch, before the first message. */
  const [incognitoNext, setIncognitoNext] = useState(false);
  /** Whether the question in the composer is an incognito one: the opened message's own, else the next one. */
  const incognitoOn = openedMessage?.incognito ?? incognitoNext;
  /** Counts the switches of it: what is written after one is for the other kind of question. */
  const incognitoSwitches = useRef(0);
  const switchIncognito = () => {
    if (openedMessage) return setUnsent((list) => list.map((entry) => (entry.id === openedMessage.id ? { ...entry, incognito: !entry.incognito } : entry)));
    incognitoSwitches.current++;
    setIncognitoNext((on) => !on);
  };
  const [activeTab, setActiveTab] = useState<string | null>(null);
  const [treeShown, setTreeShown] = useState(false);
  /** Ask's own tree of the question's folder (DESKTOP_PARITY_CLAUDE §4.1), apart from Work's. */
  const [askTree, setAskTree] = useState(false);
  /** Search files (Ctrl+P) open, with what it starts with (":" for go to line). */
  const [fileSearch, setFileSearch] = useState<string | null>(null);
  /** Threads chosen together in the sidebar (DESKTOP §16 B36, selection.ts), cleared when the view changes. */
  const [choice, setChoice] = useState<Choice>(NO_CHOICE);
  const [choiceBusy, setChoiceBusy] = useState(false);
  useEffect(() => setChoice(NO_CHOICE), [view]);
  const reviewOpen = tabs.some((tab) => tab.kind === "review");
  /** Opens (to the front) or closes the Review tab, as Ctrl+Shift+G and the bar's button do. */
  const setReviewOpen = (open: boolean | ((was: boolean) => boolean)) => {
    const next = typeof open === "function" ? open(reviewOpen) : open;
    if (next) {
      setTabs((list) => withTab(list, list.find((tab) => tab.kind === "review") ?? REVIEW_TAB));
      setActiveTab(REVIEW_TAB.key);
    } else closeTabKey(REVIEW_TAB.key);
  };
  const closeTabKey = (key: string) => {
    const after = withoutTab(tabs, key, activeTab);
    setTabs(after.tabs);
    setActiveTab(after.active);
  };
  /** A file in a tab of its own, in front; the same file's tab is reused (and moved to the line). */
  const openFile = (path: string, line: number | null = null) => {
    setTabs((list) => withTab(list, fileTab(path, line)));
    setActiveTab(fileTab(path).key);
    if (prefsRef.current.layout === "chat") updatePrefsRef.current({ layout: "split" });
  };
  const suggestRef = useRef<(threadId: string) => void>(() => {});
  suggestRef.current = (threadId: string) => {
    const current = stateRef.current;
    const view = current.threads[threadId];
    // Not while a turn this window has seen start is still running: the model server is busy enough.
    if (!view || view.thread.ephemeral || view.thread.parentThreadId || Object.values(current.threads).some((entry) => entry.activeTurnId)) return;
    const last = view.turns[view.turns.length - 1];
    if (!last) return;
    const request = last.items.filter((item) => item.type === "userMessage").map((item) => (item.type === "userMessage" ? item.content.map(describeInput).join(" ") : "")).join("\n");
    const answer = [...last.items].reverse().find((item) => item.type === "agentMessage");
    if (!request.trim() || !answer || answer.type !== "agentMessage") return;
    predict(client, listen, { cwd: view.thread.cwd, model: chosenModel ?? servedModel, request, answer: answer.text })
      .then((found) => found && setSuggestions((known) => ({ ...known, [threadId]: [found] })))
      .catch(() => {});
  };
  const openFileRef = useRef<(path: string) => void>(() => {});
  /** Shows the review pane, or closes it when it is on screen: one action for the rail, the command, its keys and the header. */
  const toggleReviewRef = useRef<() => void>(() => {});
  openFileRef.current = (path: string) => openFile(path);
  /** The pull-request tab (Phase 3 item 9), in front. */
  const openPullRequests = () => {
    setTabs((list) => withTab(list, list.find((tab) => tab.kind === "prs") ?? PR_TAB));
    setActiveTab(PR_TAB.key);
    if (prefsRef.current.layout === "chat") updatePrefsRef.current({ layout: "split" });
  };
  /** A preview tab (Ctrl+T), in front; an empty address waits for the user to type one. */
  const openPreview = (url = "") => {
    const tab = previewTab(url);
    setTabs((list) => withTab(list, tab));
    setActiveTab(tab.key);
    if (view !== "work") showView(destination.asks(), "work");
    if (prefsRef.current.layout === "chat") updatePrefsRef.current({ layout: "split" });
  };
  const [tasks, setTasks] = useState<TaskView[]>([]);
  const [wtSettings, setWtSettings] = useState<WorktreeSettings>(worktreeSettings(null));
  const wtSettingsRef = useRef(wtSettings);
  wtSettingsRef.current = wtSettings;
  const [windowChoice, setNewChoice] = useState<NewThreadChoice>({ mode: "local", base: null, withChanges: true, environment: null, cloudEnvironment: null });
  /** Whether the user picked a mode, which the one in config.toml, read late or again, does not replace; and whether that one was read. */
  const modeKnown = useRef({ picked: false, read: false });
  /** The project a new thread or question starts in, while it is still shown. */
  const startingProject = projectNamed(next.project);
  /** The folder the next chat starts in: the project's own, or the one that was chosen. */
  const newCwd = (startingProject ? primaryFolder(startingProject) : null) ?? next.folder;
  const permanentWorktrees = useMemo(() => [...new Set([...prefs.permanentWorktrees, ...Object.keys(madePermanent)])], [prefs.permanentWorktrees, madePermanent]);
  // A permanent worktree is itself the checkout to work in: a chat started there makes no second one and does not go to the
  // cloud, unless that was picked after the worktree was chosen. The window's own choice is kept for other folders (#3795).
  // An opened message brings its own, and leaves the window's alone.
  const newChoice = openedMessage?.choice ?? modeAt(next, newCwd, permanentWorktrees, windowChoice);
  /** The user's own pick of where the new chat runs: for the message that is opened, else for the next one. */
  const pickChoice: typeof setNewChoice = (choice) => {
    if (openedMessage) {
      destination.asks();
      const picked = typeof choice === "function" ? choice(newChoice) : choice;
      return setUnsent((list) => list.map((entry) => (entry.id === openedMessage.id ? { ...entry, choice: picked } : entry)));
    }
    modeKnown.current.picked = true;
    destination.pick(destination.asks());
    setNewChoice(choice);
  };
  const [cloudEnvs, setCloudEnvs] = useState<bridge.CloudEnvironment[]>([]);
  const [cloudTasks, setCloudTasks] = useState<CloudTaskList>(NO_CLOUD_TASKS);
  const [cloudError, setCloudError] = useState<string | null>(null);
  /** Puts a cloud task in front, or none, unless something newer was chosen since `front` was taken. */
  const showCloudTask = (front: Front, task: bridge.CloudTaskSnapshot | null) => {
    if (front.take()) applyCloudTask(task);
  };
  // A new chat's branches and environments, with the folder they were read for: another folder's are never offered (tracker #4359).
  const [branchesRead, setBranchesRead] = useState<{ folder: string; branches: { current: string | null; branches: string[] } | null } | null>(null);
  const [envs, setEnvs] = useState<{ project: string; found: bridge.LocalEnvironment[]; problems: string[] } | null>(null);
  const [envsRead, setEnvsRead] = useState<{ folder: string; found: bridge.LocalEnvironment[] } | null>(null);
  const [editingEnv, setEditingEnv] = useState(false);
  const [missingWorktree, setMissingWorktree] = useState<string | null>(null);
  /** Checkouts of new chats that were never linked, and the connections after which they are to be looked for: the settings are known then. */
  const [cutOffStarts, setCutOffStarts] = useState<bridge.CutOffStart[]>([]);
  const [startsDue, setStartsDue] = useState(0);
  // In the app a tab drawn here starts from what it showed so far, which the main process keeps (several windows, §13).
  const hub = useMemo(() => new TerminalHub(client, bridge.terminals.available() ? (processId) => bridge.terminals.backlog(processId).then(decode) : null), [client]);
  const [terminals, setTerminals] = useState<TerminalSession[]>([]);
  /** Who holds which thread's composer (several windows; null in a browser, where everything is this page's). */
  const [windowsState, setWindowsState] = useState<WindowsState | null>(null);
  const windowsRef = useRef(windowsState);
  windowsRef.current = windowsState;
  const reconcileSendsRef = useRef<() => void>(() => {});
  const onWindowsState = useCallback((next: WindowsState | null) => {
    setWindowsState(next);
    reconcileSendsRef.current();
  }, []);
  /** What the main process may ask of this page about windows; set further down, where those handlers are. */
  const windowEvents = useRef<{ command: (command: bridge.WindowCommand) => void }>({ command: () => {} });
  const [front, setFront] = useState<{ id: string; tick: number } | null>(null);
  const prefsRef = useRef(prefs);
  prefsRef.current = prefs;
  selectWebPrefs.current = (scope, migrate) => {
    if (scope === webPrefsScope.current) return;
    webPrefsMigration.current?.abort();
    webPrefsMigration.current = null;
    webPrefsScope.current = scope;
    const next = readWebPrefs(scope);
    prefsRef.current = next;
    setPrefs(next);
    if (!migrate || typeof scope !== "string") return;
    const migration = new AbortController();
    webPrefsMigration.current = migration;
    return claimOldPrefs(scope, migration.signal).then(() => {
      if (migration.signal.aborted || webPrefsScope.current !== scope || prefsRef.current !== next) return;
      const migrated = readWebPrefs(scope);
      prefsRef.current = migrated;
      setPrefs(migrated);
    });
  };
  // Listeners besides the store, for the window's own small jobs (a generated commit message).
  const listeners = useRef(new Set<(notification: ServerNotification) => void>());
  const listen: Listen = useCallback((listener) => {
    listeners.current.add(listener);
    return () => listeners.current.delete(listener);
  }, []);
  // Of the present account only (drafts.ts `Keeping`).
  const promptHistory = useMemo(() => new PromptHistory(), [tenure]); // eslint-disable-line react-hooks/exhaustive-deps
  const promptHistoryRef = useRef(promptHistory);
  promptHistoryRef.current = promptHistory;
  /** Keeps a message that was sent for the arrow keys, which bring it back in every chat: none of an incognito question. */
  const recallLater = (words: string, of: number, asked: Thread | null = null) => {
    // Its own account's, also when that is not known at this moment: the composer that recalls is out of sight then.
    if (of === keeping.now && !asked?.ephemeral) promptHistoryRef.current.push(words);
  };
  const fileInput = useRef<HTMLInputElement>(null);
  // Dictation (specs/DREAMFERENCE_RAGON_ASK.md §7): only where the page may record at all.
  const recorder = useRef<MediaRecorder | null>(null);
  const [dictation, setDictation] = useState<"idle" | "recording" | "transcribing">("idle");
  const canDictate = useMemo(() => bridge.canRecord(), []);
  const notice = useCallback((error: unknown) => dispatch({ type: "notice", message: error instanceof Error ? error.message : String(error) }), []);
  sayRef.current = notice;
  /** Shows Ask or Work: the view buttons, and in the app its menu. */
  const showView = useCallback((front: Front, next: View) => {
    if (!front.holds()) return;
    if (IN_EDITOR && next !== "work") return notice("Ask is in the Ragon app.");
    if (typeof window !== "undefined" && readAdminRoute(adminLocation())) navigateAdmin(null);
    putView(front, next);
    setSearch("");
    select(front, null);
    if (typeof window !== "undefined") window.history.replaceState(null, "", next === "work" ? "#work" : "#");
  }, [notice, putView, select]);
  /** Preselected `<org>/<repo>` from `?open=repo:<org>/<repo>` (CHAT_REPOS §12.4 G3/G4). */
  const [selectedRepo, setSelectedRepo] = useState<string | null>(null);
  const [reposOpen, setReposOpen] = useState(false);
  /** Flag set by `&approval=1` on a deep link, read by the G7 approval step. */
  const [approvalRequested, setApprovalRequested] = useState(false);
  /** Full-screen read-only command output view target (CHAT_REPOS §10 G8). */
  const [outputTarget, setOutputTarget] = useState<{ threadId: string; itemId: string } | null>(null);
  /** Opens the Repos view (CHAT_REPOS §10 G4) in Work with `repo` preselected. */
  const openRepos = useCallback((front: Front, repo: string | null = null) => {
    if (!front.holds()) return;
    setSelectedRepo(repo);
    setReposOpen(true);
    showView(front, "work");
  }, [showView]);
  const openTargetRef = useRef<(target: bridge.OpenTarget) => void>(() => {});

  // The window's own tools (windowtools.ts): the thread's terminal tabs and the previews' console,
  // read when the agent asks (`item/tool/call`), bounded and with secrets masked.
  const terminalsRef = useRef(terminals);
  terminalsRef.current = terminals;
  const answerTool = useCallback(async (request: ServerRequest & { method: "item/tool/call" }) => {
    const { threadId, namespace, tool, arguments: args } = request.params;
    const lines = linesAsked(args);
    const reply = (text: string, success = true) => client.respond(request.id, toolReply(success, text));
    if (isAutomationTool(namespace, tool)) {
      const thread = stateRef.current.threads[threadId]?.thread ?? null;
      const runId = isAutomationThreadSource(thread?.source) ? "" : null;
      const parsed = parseAutomationCall(args, threadId, thread?.cwd ?? null, runId);
      if (!parsed.ok) return reply(parsed.error, false);
      try {
        if (parsed.op.mode === "view") {
          const listed = await bridge.automations.request("GET", "/api/automations");
          const formatted = formatViewResponse(listed, parsed.op.id);
          return formatted.ok ? reply(formatted.text, true) : reply(formatted.error, false);
        }
        const refused = refusal.current();
        if (refused) return reply(refused, false);
        const req = mutationRequest(parsed.op);
        if (!req) return reply("unsupported automation_update mode", false);
        const out = await bridge.automations.request(req.method, req.path, req.body);
        return reply(JSON.stringify(out, null, 2), true);
      } catch (err) {
        return reply(err instanceof Error ? err.message : String(err), false);
      }
    }
    if (tool === TERMINAL_TOOL) {
      // The whole of each tab's output as the app keeps it, whichever window started the tab.
      const tabs = await Promise.all(terminalsRef.current.filter((tab) => tab.threadId === threadId)
        .map(async (tab) => ({ title: tab.title, cwd: tab.cwd, running: terminalRunning(tab), output: await hub.tailFrom(tab.processId, MAX_LINES) })));
      return reply(terminalAnswer(tabs, lines));
    }
    if (tool === CONSOLE_TOOL) {
      if (bridge.host() !== "electron") return reply("The preview's console is only in the Ragon desktop app.", false);
      return reply(consoleAnswer(await bridge.preview.console(threadId), lines));
    }
    return reply(`Ragon has no tool named ${tool}.`, false);
  }, [client, hub]);

  const answerUnasked = useCallback((request: ServerRequest) => {
    switch (request.method) {
      case "item/tool/call":
        return answerTool(request);
      case "currentTime/read":
        return client.respond(request.id, { currentTimeAt: Math.floor(Date.now() / 1000) });
      case "mcpServer/elicitation/request":
        // The vendor's own identity check (`openai/userVerification`): nothing here can answer it.
        return client.respond(request.id, elicitationAnswer("decline"));
      default:
        return client.respondError(request.id, -32601, `Ragon does not handle ${request.method} here`);
    }
  }, [client, answerTool]);

  const refreshQueue = useCallback((threadId: string) => {
    listQueue(client, threadId).then((items) => dispatch({ type: "queue", threadId, items })).catch(() => {});
  }, [client]);

  /** The link the window was opened with is followed once: a server started again leaves the user where they are. */
  /**
   * Follows what came from outside the window (a link, Quick Entry, the main process), once the account was read; behind the
   * gate it is refused and the window stays as it was. `keepDraft`: no dialog is up, but it is not known who is signed in.
   */
  const whenSignedIn = useRef((follow: () => void, keepDraft?: () => void): void => {
    const go = () => {
      const refused = refusal.current();
      if (!refused) return follow();
      if (refused !== SIGN_IN_FIRST) keepDraft?.();
      notice(refused);
    };
    const asked = firstAccount.current.waiting;
    if (asked) void asked.then(go);
    else go();
  });
  const linkFollowed = useRef(false);
  /** Taken when the window first connects, and kept when that fails and is tried again: what was chosen since goes before the link. */
  const opening = useRef<Front | null>(null);
  const connect = useCallback(async () => {
    // What the user chooses while the window connects stays in front of what it was opened for. A pop-out is its chat's window.
    const front = (opening.current ??= POPOUT ? destination.onlyChat() : destination.watch());
    dispatch({ type: "server", status: "starting" });
    try {
      const started = await bridge.startServer();
      setServedModel(started.served_model);
      setAskRoot(started.ask_root ?? null);
      setSlowerMode(started.slower_mode ?? null);
      if (started.update_version) setUpdateVersion(started.update_version);
      const initialized = await client.request("initialize", { clientInfo: CLIENT_INFO, capabilities: { experimentalApi: true, requestAttestation: false } });
      serverPlatform.current = initialized.platformOs;
      await client.initialized();
      // The launcher has written (or removed) the node's label by now; the answer to `start` came before.
      bridge.startServer().then((again) => {
        setSlowerMode(again.slower_mode ?? null);
        setApproveForMe(again.approve_for_me === true);
      }).catch(() => setApproveForMe(false));
      // Asked before the window can send: the first task needs it. A reconnect reads it afresh.
      configRead.current = null;
      const configured = readUserConfig();
      dispatch({ type: "server", status: "ready" });
      // Its folder is where the next chat starts, unless one was chosen or named by a link meanwhile; until it is known, nothing is sent (#3874).
      const followed = linkFollowed.current;
      const launch = bridge.workTarget().then((target) => {
        destination.launched({ folder: (followed ? null : target?.cwd) ?? "" });
        return target;
      }, (error: unknown) => {
        destination.launched({ failed: `The folder this window was opened for could not be read: ${reason(error)}.` });
        notice(error);
        return null;
      });
      const [list, permissions, level, launchTarget, stored] = await Promise.all([
        client.request("thread/list", { limit: 200 }),
        client.request("permissionProfile/list", {}),
        bridge.airgapped(null),
        launch,
        bridge.host() === "web"
          ? Promise.resolve(firstAccount.current.waiting).then(() => readWebPrefs(webPrefsScope.current))
          : loadPrefs(),
      ]);
      dispatch({ type: "threads", list: list.data });
      setChatsRead(true);
      setOlderChatsLoading(Boolean(list.nextCursor));
      const firstStart = showsWelcome(stored.welcomed, list.data.length, !POPOUT);
      if (firstStart || (stored.installJoin && !POPOUT)) {
        // A Mac or Windows node whose installer had nobody to ask (FRONTDOOR R2): its question comes first.
        const question = HOST === "electron" ? await bridge.nodes.installQuestion().catch(() => null) : null;
        // A join chosen earlier brings it back at each start until the machine is paired.
        if (question?.ask && !installPutOff.current) setInstallAsk(question);
        else if (question && !question.ask && stored.installJoin) void savePrefs(stored, { installJoin: false }).catch(notice);
        if (firstStart) setWelcome(true);
      }
      // The rest of the list, page by page (DESKTOP §16 B10): an older project no longer vanishes.
      if (list.nextCursor) {
        const first = list.nextCursor;
        void readThreadPages(
          async (cursor) => (await client.request("thread/list", { limit: 200, cursor: cursor ?? first })) as { data: Thread[]; nextCursor: string | null },
          (more) => dispatch({ type: "threads", list: more }),
          THREAD_PAGES - 1,
        ).catch(notice).finally(() => setOlderChatsLoading(false));
      }
      void loadProjects();
      setProfiles(permissions.data);
      setAirgap(level);
      if (bridge.host() !== "web") setPrefs(stored);
      // The worktree settings the codex-worktree crate reads too ([desktop] in config.toml).
      configured.then((config) => {
        setUserConfig(config);
        const desktop = (config as { desktop?: Record<string, unknown> | null } | null)?.desktop;
        setWtSettings(worktreeSettings(desktop));
        setStartsDue((due) => due + 1);
        // Local or Worktree for new threads: the user's choice, shared with `/worktree on|off`.
        modeKnown.current.read = true;
        if (!modeKnown.current.picked) setNewChoice((choice) => ({ ...choice, mode: defaultCheckout(desktop) }));
        setBoard({ on: boardOn(config), sqliteHome: sqliteHome(config) });
      }).catch(() => {});
      client.request("configRequirements/read", undefined).then((answer) => {
        setConfigRequirements((answer as { requirements?: { allowedApprovalPolicies?: string[] | null; allowedSandboxModes?: string[] | null } | null }).requirements ?? null);
      }).catch(() => {});
      // Plan mode, when the server offers it (`collaborationMode/list`).
      client.request("collaborationMode/list", {}).then((answer) => setPlanAvailable(((answer as { data?: { mode: string | null }[] }).data ?? []).some((mask) => mask.mode === "plan"))).catch(() => setPlanAvailable(false));
      // The catalog the launcher wrote: one served model, with the efforts it allows.
      client.request("model/list", {}).then((answer) => setModels((answer as { data?: Model[] }).data ?? [])).catch(() => setModels([]));
      // A browser has no launch target: `ragon web` answers null.
      const target = linkFollowed.current ? null : launchTarget;
      if (target?.page === "settings") linkRef.current(target, front);
      // The window opened for an automation's run (a notification, with every window closed).
      if (!POPOUT && target?.automationRun !== undefined) linkRef.current(target, front);
      // Several windows (§13): who holds which composer, and every terminal tab of the app.
      if (bridge.windows.available()) {
        bridge.windows.state().then(onWindowsState).catch(() => {});
        bridge.terminals.list().then(setTerminals).catch(() => {});
      }
      if (bridge.host() === "web") {
        void chatRepos().list().catch(() => {});
      }
      // Deep links (`?open=repos|repo:<org>/<repo>|thread:<id>&approval=1`, CHAT_REPOS §12.4 G3),
      // read only after the launch check has passed and the page has its session.
      if (!POPOUT && !linkFollowed.current) await firstAccount.current.waiting;
      if (!POPOUT && !linkFollowed.current && front.holds() && target?.page === "ask" && target.prompt) {
        linkRef.current(target, front);
      }
      const deepLink = linkFollowed.current || refusal.current() ? null : bridge.openTarget();
      let deepLinkThread: string | null = null;
      bridge.applyOpenTarget(deepLink, {
        openRepos: (repo) => openRepos(front, repo),
        openWorkThread: (threadId) => {
          deepLinkThread = threadId;
          if (!front.holds()) return;
          putView(front, "work");
          if (typeof window !== "undefined") window.history.replaceState(null, "", "#work");
        },
        setApprovalRequested,
      });
      const first = POPOUT ?? deepLinkThread ?? target?.thread ?? null;
      if (first) {
        const resumed = await client.request("thread/resume", { threadId: first, model: started.served_model });
        loader.markLoaded(first);
        showOpened(resumed.thread, front);
        if (POPOUT) putView(front, isAskThread(resumed.thread, started.ask_root ?? null) ? "ask" : "work");
        else if (deepLinkThread) putView(front, "work");
      }
      linkFollowed.current = true;
    } catch (error) {
      notice(error);
    }
  }, [client, destination, notice, openRepos, putView, readUserConfig, showOpened]);

  const loadProjectsRef = useRef(loadProjects);
  loadProjectsRef.current = loadProjects;

  // The bridge's events, then the server; once, for the life of the window.
  const connected = useRef(false);
  // The compact request returns no turn id. Its new turn replaces any turn that was already active.
  /** The newest turn of each chat, and whether the server has spoken of it. One it has only answered a message with runs already. */
  const newestTurn = useRef(new Map<string, { id: string; spoken: boolean }>());
  const compacting = useRef(new Map<string, string | null>());
  const startCompaction = async (threadId: string) => {
    if (compacting.current.has(threadId)) return;
    compacting.current.set(threadId, stateRef.current.threads[threadId]?.activeTurnId ?? null);
    try {
      await client.request("thread/compact/start", { threadId });
    } catch (error) {
      compacting.current.delete(threadId);
      throw error;
    }
  };
  useEffect(() => {
    client.onAdvisorProgress = (progress) => dispatch({ type: "advisorProgress", progress });
    client.onMessage = (message) => {
      const before = asked.version;
      // One that a newer request took the place of has no card any more, whatever the newer one is.
      for (const { id } of asked.take(message)) dispatch({ type: "answered", id: id as PendingRequest["id"] });
      if (asked.version !== before) drawAsked(asked.version);
    };
    client.onNotification = (notification) => {
      // A terminal's output goes to its tab, not to the store.
      if (hub.deliver(notification)) return;
      dispatch({ type: "notification", notification });
      // A thread this window starts (or forks) is loaded in the server from the start.
      if (notification.method === "thread/started") loader.markLoaded(notification.params.thread.id);
      if (notification.method === "thread/settings/updated") threadPermissions.read(notification.params.threadId, notification.params.threadSettings);
      if (notification.method === "thread/queue/changed") refreshQueue(notification.params.threadId);
      if (notification.method === "project/changed") void loadProjectsRef.current();
      if (notification.method === "account/updated") void accountChangedRef.current();
      if (notification.method === "account/login/completed") setCompanyEnded((last) => ({ seq: (last?.seq ?? 0) + 1, success: notification.params.success === true, loginId: typeof notification.params.loginId === "string" ? notification.params.loginId : null }));
      if (notification.method === "serverRequest/resolved") setApprovalRequested(false);
      if (notification.method === "turn/started" || notification.method === "turn/completed") {
        newestTurn.current.set(notification.params.threadId, { id: notification.params.turn.id, spoken: true });
        // What is sent next goes by the turn as it is now, not as it was last drawn.
        stateRef.current = reduce(stateRef.current, { type: "notification", notification });
      }
      // A turn that ends while its thread is not in front leaves the thread unread.
      if (notification.method === "turn/completed") {
        const threadId = notification.params.threadId;
        if (compacting.current.get(threadId) !== notification.params.turn.id) compacting.current.delete(threadId);
        const current = prefsRef.current.unreadThreads;
        const known = stateRef.current.threads[threadId]?.thread;
        if (known && !known.ephemeral && (threadId !== selectedRef.current || !document.hasFocus()) && !current.includes(threadId)) updatePrefsRef.current({ unreadThreads: [...current, threadId] });
      }
      for (const listener of listeners.current) listener(notification);
    };
    client.onServerRequest = (request) => {
      // A phone bridge's thread: only the bridge answers its automation_update, after the phone's YES.
      if (request.method === "item/tool/call" && isAutomationTool(request.params.namespace, request.params.tool)
        && isPhoneBridgeThreadCwd(stateRef.current.threads[request.params.threadId]?.thread?.cwd)) return;
      const asksCreate = request.method === "item/tool/call" && (() => {
        const { threadId, namespace, tool, arguments: args } = request.params;
        if (!isAutomationTool(namespace, tool)) return false;
        const thread = stateRef.current.threads[threadId]?.thread ?? null;
        if (isAutomationThreadSource(thread?.source)) return false;
        const parsed = parseAutomationCall(args, threadId, thread?.cwd ?? null, null);
        return parsed.ok && parsed.op.mode === "create" && !refusal.current();
      })();
      // An MCP server's question and an automation_update create card show in their thread; only the vendor's identity check is declined unseen.
      if ((ASKED.has(request.method) && (request.method !== "mcpServer/elicitation/request" || shownElicitation(request.params))) || asksCreate) dispatch({ type: "serverRequest", request });
      else {
        // A question from before under this id does not wait any more.
        dispatch({ type: "answered", id: request.id });
        // Every window hears the request; one answers it (windows.ts `answersFor`): the composer's, or the most recent.
        if (answersFor(windowsRef.current, requestThread(request))) answerUnasked(request).catch(notice);
      }
    };
    let stop: (() => void) | undefined;
    bridge.listenBridge({
      view: (next) => {
        const front = destination.watch();
        whenSignedIn.current(() => showView(front, next));
      },
      link: (target) => linkRef.current(target, destination.watch()),
      windows: onWindowsState,
      terminals: (list) => setTerminals(list),
      command: (command) => windowEvents.current.command(command),
      syncNotice: (sync) => notice(sync.text),
      openTarget: (target) => openTargetRef.current(target),
      task: (event) => setTasks((list) => {
        if (event.kind === "started") {
          setFront({ id: event.id, tick: Date.now() });
          return [...list.slice(-11), { id: event.id, label: event.label ?? "Task", cwd: event.cwd ?? "", output: "", running: true, code: null }];
        }
        return list.map((task) => (task.id !== event.id ? task
          : event.kind === "output" ? { ...task, output: appendOutput(task.output, event.data ?? "") }
            : { ...task, running: false, code: event.code ?? null }));
      }),
      message: (message) => client.receive(message),
      stderr: (line) => dispatch({ type: "stderr", line }),
      desktopUpdate: setUpdateVersion,
      protocolError: (line) => dispatch({ type: "protocolError", line }),
      restart: () => {
        // In an editor the stopped server is not reported as ended: what waited for it ends here.
        asked.clear();
        client.fail(SERVER_EXITED);
        loader.reset();
        dispatch({ type: "server", status: "exited" });
        void accountChangedRef.current();
        void connect();
      },
      exit: (code) => {
        setUpdateVersion(null);
        asked.clear();
        client.fail(`${SERVER_EXITED}${code === null ? "" : ` with code ${code}`}`);
        loader.reset();
        compacting.current.clear();
        newestTurn.current.clear();
        dispatch({ type: "server", status: "exited" });
        // A replaced primary ends the server: the question then stands over the screen that says so.
        void readAccount(true);
      },
    }).then((unlisten) => {
      stop = unlisten;
      if (!connected.current) {
        connected.current = true;
        void connect();
      }
    }).catch(notice);
    return () => stop?.();
  }, [client, connect, answerUnasked, notice, showView, refreshQueue, hub]);

  // The artifacts viewer (Phase 3 item 3): what the agent created in the shown thread's turn opens when the turn ends.
  const stateRef = useRef(state);
  stateRef.current = state;
  useEffect(() => {
    const made = new Map<string, string[]>();
    return listen((notification) => {
      if (notification.method === "item/completed") {
        const cwd = stateRef.current.threads[notification.params.threadId]?.thread.cwd ?? null;
        const paths = createdArtifacts(notification.params.item, cwd);
        if (paths.length) made.set(notification.params.turnId, [...(made.get(notification.params.turnId) ?? []), ...paths]);
      } else if (notification.method === "turn/started") {
        const threadId = notification.params.threadId;
        setSuggestions((known) => (known[threadId] ? Object.fromEntries(Object.entries(known).filter(([id]) => id !== threadId)) : known));
      } else if (notification.method === "turn/completed") {
        // Suggested prompts, when Settings ask for them, for a finished turn of a thread of the user's,
        // once the model server has nothing else to do (the store has taken the turn in by then).
        const { threadId, turn } = notification.params;
        if (prefsRef.current.suggestPrompts && turn.status === "completed") setTimeout(() => suggestRef.current(threadId), 300);
        const paths = made.get(notification.params.turn.id) ?? [];
        made.delete(notification.params.turn.id);
        if (paths.length && notification.params.threadId === selectedRef.current && prefsRef.current.openArtifacts) openFileRef.current(paths[0]);
        // Earlier questions (§4.4): the question's copy brought up to date.
        if (prefsRef.current.recallQuestions) setTimeout(() => void recallRef.current(threadId).catch(() => {}), 500);
      } else if ((notification.method === "thread/archived" || notification.method === "thread/unarchived" || notification.method === "thread/deleted") && prefsRef.current.recallQuestions) {
        // An archived question's copy goes, an unarchived one's comes back.
        setTimeout(() => void recallRef.current().catch(() => {}), 500);
      }
    });
  }, [listen]);

  // Resuming the selected thread when the webview returns from the background (CHAT_REPOS §10 G10).
  useEffect(() => {
    if (typeof document === "undefined") return;
    return attachVisibilityResume({
      host: bridge.host(),
      request: (method, params) => client.request(method as never, params as never),
      document,
      window: typeof window !== "undefined" ? window : null,
      getState: () => {
        const current = stateRef.current;
        const selectedId = current.selected;
        return {
          server: current.server,
          selectedThreadId: selectedId,
          servedModel: servedModelRef.current,
          thread: selectedId ? current.threads[selectedId]?.thread ?? null : null,
        };
      },
      onThreadOpened: (thread) => dispatch({ type: "loaded", thread }),
      markLoaded: (threadId) => loader.markLoaded(threadId),
    });
  }, [client, loader]);

  // Summaries of finished chats (DESKTOP §16 B43, summaries.ts): a thread idle a day, one at a time, by
  // the served model, only while no turn runs; at most one a minute, the first a few seconds after start.
  const summarizing = useRef({ busy: false, tried: new Set<string>() });
  useEffect(() => {
    if (state.server !== "ready" || !prefs.summarizeThreads) return;
    const tick = () => {
      const threads = Object.values(stateRef.current.threads);
      // Not before the stored preferences are in (they hold the summaries already made).
      if (summarizing.current.busy || prefsRef.current === DEFAULT_PREFS || !prefsRef.current.summarizeThreads || !serverIdle(threads)) return;
      const thread = nextToSummarize(threads, prefsRef.current.threadSummaries, Date.now() / 1000, summarizing.current.tried);
      if (!thread) return;
      summarizing.current.busy = true;
      summarizing.current.tried.add(attemptKey(thread));
      summarize(client, listen, thread, servedModelRef.current)
        .then((text) => text && updatePrefsRef.current({ threadSummaries: withSummary(prefsRef.current.threadSummaries, thread.id, thread.updatedAt, text) }))
        .catch(() => {})
        .finally(() => { summarizing.current.busy = false; });
    };
    const first = setTimeout(tick, 3_000);
    const every = setInterval(tick, 60_000);
    return () => {
      clearTimeout(first);
      clearInterval(every);
    };
  }, [state.server, prefs.summarizeThreads, client, listen]);

  // Night Shift's inbox (DESKTOP §16 B41, nightinbox.ts): the finished runs not opened since the last
  // Mark all as read, counted on Scheduled when the marks change and every two minutes; the marks and
  // thread ties of tasks archived (or otherwise gone) are dropped then.
  const prefsIn = prefs !== DEFAULT_PREFS;
  useEffect(() => {
    if (state.server !== "ready" || !prefsIn || bridge.host() !== "electron" || POPOUT) return;
    const look = () => bridge.night.list().then((answer) => {
      const current = prefsRef.current;
      setNightUnseen(unreadRuns(answer.tasks, current.nightSeen, current.nightRead ?? []));
      const pruned = prunedNight(current, answer.tasks.map((task) => task.id), Date.now());
      if (pruned) updatePrefsRef.current(pruned);
    }).catch(() => {});
    void look();
    const every = setInterval(() => void look(), 120_000);
    return () => clearInterval(every);
  }, [state.server, prefsIn, prefs.nightSeen, prefs.nightRead]);

  // The unread runs of automations, on Scheduled's badge; none while `ragon web` does not answer.
  useEffect(() => {
    if (state.server !== "ready" || !scheduledView || POPOUT) return;
    const look = () => bridge.automations.runs("inbox").then((answer) => setAutomationsUnread(badgeRuns(answer.runs))).catch(() => setAutomationsUnread([]));
    void look();
    const every = setInterval(() => void look(), 60_000);
    return () => clearInterval(every);
  }, [state.server, scheduledView]);
  const automationRunsChanged = useCallback((runs: readonly AutomationRun[]) => setAutomationsUnread(badgeRuns(runs)), []);
  const automationPermissions = useCallback(async (cwd: string | null) => {
    const [config, requirements] = await Promise.all([
      client.request("config/read", cwd ? { cwd } : {}),
      client.request("configRequirements/read", undefined).catch(() => null),
    ]);
    return resolveAutomationPermissions({ config: config as Record<string, unknown>, requirements: requirements as Record<string, unknown> | null, airgappedOn: airgap?.level === "on" });
  }, [client, airgap?.level]);
  useEffect(() => { if (!scheduledOpen) setAutomationAsked(null); }, [scheduledOpen]);

  // Earlier questions for the agent (DESKTOP_PARITY_CLAUDE §4.4): while Settings › Memories has it on,
  // each Ask question of the user's (never an incognito one) is kept as the Markdown the agent's
  // earlier-questions skill searches: all of them when the app starts or it is turned on, one after
  // each finished turn; archived questions are dropped. The main process keeps the files.
  const recallRef = useRef<(only?: string) => Promise<void>>(async () => {});
  recallRef.current = async (only?: string) => {
    if (!bridge.recall.available() || !prefsRef.current.recallQuestions || stateRef.current.server !== "ready") return;
    const isAsk = (thread: Thread) => isAskThread(thread, askRoot);
    const turnsOf = async (threadId: string): Promise<Turn[]> => {
      const turns: Turn[] = [];
      let cursor: string | null = null;
      for (let page = 0; page < 50; page++) {
        const answer: { data: Turn[]; nextCursor: string | null } = (await client.request("thread/turns/list", { threadId, cursor, limit: 100 })) as { data: Turn[]; nextCursor: string | null };
        turns.push(...answer.data);
        cursor = answer.nextCursor;
        if (!cursor) break;
      }
      // Newest first from the server: the copy reads oldest first.
      return turns.reverse();
    };
    if (only) {
      const thread = stateRef.current.threads[only]?.thread;
      if (thread && keptQuestions([thread], isAsk).length) await bridge.recall.write(thread.id, thread.updatedAt, transcript(thread, await turnsOf(thread.id)));
      return;
    }
    const listed: Thread[] = [];
    const seenCursors = new Set<string>();
    let cursor: string | null = null;
    // A copy can only be pruned after every page has been checked.
    do {
      const answer: { data: Thread[]; nextCursor: string | null } = await client.request("thread/list", { limit: 200, cursor });
      listed.push(...answer.data);
      cursor = answer.nextCursor;
      if (cursor && seenCursors.has(cursor)) throw new Error("Could not finish listing chats for earlier questions.");
      if (cursor) seenCursors.add(cursor);
    } while (cursor);
    const kept = keptQuestions(listed, isAsk);
    const known = await bridge.recall.index();
    for (const thread of kept) {
      if (known[thread.id] === thread.updatedAt) continue;
      await bridge.recall.write(thread.id, thread.updatedAt, transcript(thread, await turnsOf(thread.id)));
    }
    await bridge.recall.prune(kept.map((thread) => thread.id));
  };
  useEffect(() => {
    if (!prefs.recallQuestions || state.server !== "ready" || !bridge.recall.available()) return;
    // After the main process has put the skill in place (prefs/write), and after the start's own requests.
    const timer = setTimeout(() => void recallRef.current().catch(notice), 1500);
    return () => clearTimeout(timer);
  }, [prefs.recallQuestions, state.server, notice]);

  const selectedView: ThreadView | null = state.selected ? state.threads[state.selected] ?? null : null;
  // Each view shows only its own kind of thread.
  const selected = selectedView && isAskThread(selectedView.thread, askRoot) === (view === "ask") ? selectedView : null;
  const compactTurn = Boolean(selected?.activeTurnId && compacting.current.has(selected.thread.id) &&
    compacting.current.get(selected.thread.id) !== selected.activeTurnId);
  const watchedQuestion = HOST === "web" && view === "ask" ? selected?.thread.id : undefined;
  useEffect(() => {
    if (!watchedQuestion) return;
    let joining = false;
    return listen((notification) => {
      // Status reaches every connection. Join only when the visible question starts running so
      // merely reading idle history never opens a writer or changes the chat's recency.
      if (notification.method !== "thread/status/changed" || notification.params.threadId !== watchedQuestion
          || notification.params.status.type !== "active" || joining || loader.isLoaded(watchedQuestion)) return;
      joining = true;
      void readThread(client, loader, dispatch, watchedQuestion, true, null)
        .catch(() => {})
        .finally(() => { joining = false; });
    });
  }, [watchedQuestion, listen, client, loader]);
  // A thread recorded with a model the server no longer serves runs on the served one: said once, quietly.
  const fallbackLine = modelFallbackLine(selected?.thread.model ?? null, models, servedModel);
  // Several windows (§13): the main process is told what this window shows, and gives the thread's
  // composer to one window. A pop-out took its thread's when it opened, so it says nothing before
  // the thread is in front.
  const shownThread = selected?.thread.id ?? null;
  useEffect(() => {
    if (!bridge.windows.available() || state.server !== "ready" || (POPOUT && shownThread === null)) return;
    bridge.windows.showing(view, shownThread).then(onWindowsState).catch(() => {});
  }, [view, shownThread, state.server]);
  useEffect(() => {
    if (!shownThread || state.server !== "ready") return;
    let stopped = false;
    // The startup list contains interactive chats. Previously spawned children have their own source.
    void readThreadPages(
      (cursor) => client.request("thread/list", { cursor, limit: 200, parentThreadId: shownThread, sourceKinds: ["subAgentThreadSpawn"] }),
      (page) => {
        const children = page.filter((thread) => thread.parentThreadId === shownThread);
        if (children.length) dispatch({ type: "threads", list: children });
      },
      THREAD_PAGES,
      () => stopped,
    ).catch((error: unknown) => { if (!stopped) notice(error); });
    return () => { stopped = true; };
  }, [client, notice, shownThread, state.server]);
  /** Whether this window sends for the thread in front, or mirrors it read-only while another window holds its composer. */
  const composerHere = composerOf(windowsState, shownThread) === "here";
  // An incognito question in front (DESKTOP_PARITY_CLAUDE §4.3): an ephemeral Ask thread. Leaving it, to
  // another question, a new one, Work or a setting that changes the thread shown, deletes it: its turn
  // stopped, the server let go of it, its folder and every file in it removed by the main process (which
  // also removes any left when the app quits).
  const incognitoShown = selected !== null && view === "ask" && selected.thread.ephemeral ? selected.thread : null;
  const incognitoRef = useRef<{ id: string; cwd: string } | null>(null);
  useEffect(() => {
    const before = incognitoRef.current;
    incognitoRef.current = incognitoShown ? { id: incognitoShown.id, cwd: incognitoShown.cwd } : null;
    if (!before || before.id === incognitoShown?.id) return;
    keeping.leave(before.id);
    dropGone();
    const active = stateRef.current.threads[before.id]?.activeTurnId;
    void (async () => {
      if (active) await client.interruptTurn(before.id, active).catch(() => {});
      await client.request("thread/unsubscribe", { threadId: before.id }).catch(() => {});
      // Out of the window's state too: Back does not show it again.
      dispatch({ type: "archived", threadId: before.id });
      await bridge.incognito.forget(before.id);
      setTabs((list) => list.filter((tab) => !(tab.kind === "file" && within(tab.path, before.cwd))));
    })().catch((error: unknown) => notice(`The incognito question could not be deleted: ${error instanceof Error ? error.message : String(error)}`));
  }, [incognitoShown?.id]); // eslint-disable-line react-hooks/exhaustive-deps

  // The conversation follows its latest message (follow.ts): a thread opens at the end, new output
  // keeps the view there only while the reader is there, and an info panel opens at the top.
  const turnsRef = useRef<HTMLDivElement>(null);
  /** Whether the agent's server has answered once: after that, losing it leaves the app on screen with a banner (R22), not the start-up page. */
  const everReady = useRef(false);
  if (state.server === "ready") everReady.current = true;
  // Diagrams in answers (DESKTOP §16 B15): ```mermaid blocks drawn after each render of the stream.
  useEffect(() => {
    void drawDiagrams(turnsRef.current).catch(() => {});
  });
  const followRef = useRef(true);
  const onTurnsScroll = () => {
    if (turnsRef.current) followRef.current = nearBottom(turnsRef.current);
  };
  useLayoutEffect(() => {
    const element = turnsRef.current;
    if (!element) return;
    element.scrollTop = element.scrollHeight;
    followRef.current = true;
  }, [selected?.thread.id]);
  useLayoutEffect(() => {
    const element = turnsRef.current;
    if (element && followRef.current && !info) element.scrollTop = element.scrollHeight;
  });
  useLayoutEffect(() => {
    if (!info || !turnsRef.current) return;
    turnsRef.current.scrollTop = 0;
    followRef.current = false;
  }, [info]);

  // The level can differ per thread (`/airgapped` in the TUI writes a session file).
  // An answer for a thread no longer in front is dropped: it would show that thread's level for this one.
  useEffect(() => {
    if (state.server !== "ready") return;
    let current = true;
    bridge.airgapped(state.selected).then((level) => current && setAirgap(level)).catch(notice);
    return () => {
      current = false;
    };
  }, [state.selected, state.server, notice]);

  const choices = permissionChoices(profiles, airgap?.level === "on", view === "work" && approveForMe);
  useEffect(() => {
    const current = choices.find((choice) => choice.id === profile);
    if (!current || current.disabled) setProfile(":workspace");
  }, [choices, profile]);
  const permissionsOf = (threadId: string) => {
    const id = threadPermissions.get(threadId);
    return choices.find((choice) => choice.id === id && !choice.disabled)?.id ?? ":workspace";
  };
  /** The permissions the window names: the open chat's as the server confirmed them, or those a new one starts with. */
  const shownPermissions = view === "work" && selected ? permissionsOf(selected.thread.id) : profile;
  /**
   * What a message in this chat goes out with. It waits for a pick the server has not answered. A chat that was only
   * read so far is resumed first, which is when the server names its permissions: the message gets no more than those,
   * and no more than the window showed.
   */
  const permissionsToSend = async (threadId: string) => {
    await threadPermissions.settled(threadId);
    const shown = permissionsOf(threadId);
    await loader.ensure(threadId);
    return stricter(shown, permissionsOf(threadId));
  };

  // Search over every thread's text (`thread/search`) for the search palette, Ask threads only in Ask and Work ones in Work.
  useEffect(() => {
    const term = search.trim();
    setFound(null);
    if (!term || state.server !== "ready") return;

    let current = true;
    const find = async () => {
      const hits = new Map<string, { thread: Thread; snippet: string }>();
      const seenCursors = new Set<string>();
      let cursor: string | undefined;
      do {
        const answer = await client.request("thread/search", { searchTerm: term, limit: 50, cursor });
        if (!current) return;
        for (const hit of answer.data) {
          if (!hits.has(hit.thread.id)) hits.set(hit.thread.id, hit);
        }
        const next = answer.nextCursor;
        if (!next || seenCursors.has(next)) break;
        seenCursors.add(next);
        cursor = next;
      } while (cursor);

      // Threads whose summary (DESKTOP §16 B43) holds the words are found too, after the server's.
      const bySummary = summaryMatches(prefsRef.current.summarizeThreads ? prefsRef.current.threadSummaries : {}, Object.values(stateRef.current.threads).map((entry) => entry.thread), term)
        .filter((thread) => !hits.has(thread.id)).map((thread) => ({ thread, snippet: "" }));
      setFound({ term, hits: [...hits.values(), ...bySummary].filter(({ thread }) => !thread.ephemeral && !thread.parentThreadId && (view === "ask") === isAskThread(thread, askRoot)) });
    };
    const timer = setTimeout(() => {
      void find().catch((error) => { if (current) notice(error); });
    }, 250);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [search, view, askRoot, state.server, client, notice]);

  const [browserNote, setBrowserNote] = useState<BrowserFirstRun | null>(null);
  const [browserComposer, setBrowserComposer] = useState<boolean | null>(null);
  const [browserChats, setBrowserChats] = useState<ReadonlySet<string>>(new Set());
  // The app's own word, asked again after each chat that names the browser: what it says is what it really sends.
  const browserAsked = useRef(0);
  const readBrowserStatus = useCallback(async () => {
    const asked = ++browserAsked.current;
    const status = await bridge.browserStatus().catch(() => null);
    if (asked !== browserAsked.current) return;
    setBrowserComposer(status?.switchable ?? null);
    setBrowserNote(parseFirstRun(status?.firstRun));
    setBrowserChats(new Set(status?.chats));
  }, []);
  useEffect(() => {
    browserAsked.current++;
    setBrowserNote(null);
    setBrowserComposer(null);
    setBrowserChats(new Set());
    if (HOST === "electron" && state.server === "ready") void readBrowserStatus();
  }, [state.server, readBrowserStatus]);
  // Where `@Browser` switches browser use on for one chat, the card waits for that chat.
  const browserCard = browserComposer !== null && browserNote && (browserComposer === false || (selected !== null && browserChats.has(selected.thread.id)))
    ? firstRunToShow(browserNote, prefs.browserFirstRunSeen) : null;
  const browserSwitchable = browserComposer === true && airgap?.level === "off";
  // The folder the composer's `@` and `$` look in: the shown thread's, or the new thread's.
  const composeRoot = view === "work" ? (selected?.thread.cwd ?? (newCwd || null)) : (selected?.thread.cwd ?? null);
  const [editorContext, setEditorContext] = useState<bridge.EditorContextSummary | null>(null);
  const [includeEditorContext, setIncludeEditorContext] = useState(true);
  useEffect(() => {
    if (!IN_EDITOR) return;
    let latest = 0;
    const refresh = () => {
      const request = ++latest;
      void bridge.editorContextSummary(composeRoot).then((summary) => {
        if (request === latest) setEditorContext(summary);
      }).catch(() => undefined);
    };
    const changed = ({ data }: MessageEvent) => {
      if (data?.channel !== "work://editor-context") return;
      if (data.payload?.enable === true) setIncludeEditorContext(true);
      refresh();
    };
    window.addEventListener("message", changed);
    refresh();
    return () => {
      latest += 1;
      window.removeEventListener("message", changed);
    };
  }, [composeRoot]);

  // Asked for the chat in front and its folder: at that chat's or that project's `/airgapped on` the launcher looks for no node.
  useEffect(() => {
    if (state.server !== "ready") return;
    let current = true;
    bridge.advisorStatus(composeRoot, state.selected).then((status) => current && setAdvisor(status)).catch(() => current && setAdvisor(null));
    return () => {
      current = false;
    };
  }, [composeRoot, state.selected, state.server]);
  // The tabs beside the thread are one list; each view shows its own part of it: Ask the files of the
  // question in front (DESKTOP_PARITY_CLAUDE §4.1), Work everything else.
  const askFolder = view === "ask" ? (selected?.thread.cwd ?? null) : null;
  const paneTabs = viewTabs(tabs, view, askFolder, askRoot);
  const paneActive = paneTabs.find((tab) => tab.key === activeTab) ?? paneTabs[0] ?? null;
  const paneTree = view === "ask" ? askTree && askFolder !== null : treeShown;
  /** The tab area shows when a tab is open or the file tree is, and the layout does not hide it (§2.1). */
  const tabsShown = (paneTabs.length > 0 || paneTree) && prefs.layout !== "chat" && (view === "work" || askFolder !== null);
  useEffect(() => {
    if (state.server !== "ready" || !composeRoot || skills[composeRoot]) return;
    client.request("skills/list", { cwds: [composeRoot] })
      .then((answer) => setSkills((known) => ({ ...known, [composeRoot]: (answer as { data?: { skills: SkillMetadata[] }[] }).data?.flatMap((entry) => entry.skills) ?? [] })))
      .catch(() => setSkills((known) => ({ ...known, [composeRoot]: [] })));
  }, [composeRoot, state.server, client, skills]);
  const rootSkills = composeRoot ? skills[composeRoot] ?? [] : [];
  // The plugins "+" offers, read as the plugins page reads them, and again once that page is closed.
  const [plugins, setPlugins] = useState<OfferedPlugin[]>([]);
  useEffect(() => {
    if (state.server !== "ready" || extensions !== null) return;
    let current = true;
    client.request("plugin/list", composeRoot ? { cwds: [composeRoot] } : {})
      .then((answer) => { if (current) setPlugins(offeredPlugins((answer as { marketplaces?: PluginMarketplaceEntry[] }).marketplaces ?? [])); })
      .catch(() => { if (current) setPlugins([]); });
    return () => { current = false; };
  }, [composeRoot, state.server, client, extensions]);

  const searchFiles = useCallback(async (query: string): Promise<FuzzyFileSearchResult[]> => {
    if (!composeRoot) return [];
    const answer = (await client.request("fuzzyFileSearch", { query, roots: [composeRoot], cancellationToken: "composer" })) as { files?: FuzzyFileSearchResult[] };
    // The server's search honours .gitignore, which never names .git itself.
    return (answer.files ?? []).filter((file) => !inGitInternals(file.path));
  }, [client, composeRoot]);

  // Pasted or picked images show a preview until they are sent or removed.
  useEffect(() => () => Object.values(attachedRef.current).forEach(forgetPreviews), []);

  /** Puts a chat in front and reads it. One that comes out of an earlier request (`front`) is only read when something else is in front by now. */
  const openThread = async (threadId: string, front: Front) => {
    if (front.take()) {
      setReposOpen(false);
      showCloudTask(front, null);
      select(front, threadId);
      if (prefsRef.current.unreadThreads.includes(threadId)) updatePrefs({ unreadThreads: prefsRef.current.unreadThreads.filter((id) => id !== threadId) });
      setDrawer(false);
      setInfo(null);
    }
    try {
      const thread = state.threads[threadId]?.thread;
      // Idle means the app-server already has the thread loaded. A browser reading Ask can
      // rejoin that thread's stream without cold-loading stored history.
      const joinIdleAsk = HOST === "web" && thread?.status.type === "idle" && isAskThread(thread, askRoot);
      const live = loader.isLoaded(threadId) || thread?.status.type === "active" || joinIdleAsk;
      await readThread(client, loader, dispatch, threadId, live, joinIdleAsk ? null : servedModel);
      refreshQueue(threadId);
      client.request("thread/goal/get", { threadId }).then((answer) => dispatch({ type: "goal", threadId, goal: (answer as { goal: ThreadGoal | null }).goal })).catch(() => {});
    } catch (error) {
      notice(error);
    }
  };

  // The open thread came back from systemError (its node returned, S25): what ran while it was
  // paused never reached this window, so it is read again (store.ts `stale`). Others are read when
  // opened. The router answers reads with the pause sentence until it has delivered the held input,
  // so a failed read is tried again a few times, silently; the thread stays stale until one works.
  const staleId = selectedView?.stale && selectedView.thread.status.type !== "systemError" ? selectedView.thread.id : null;
  useEffect(() => {
    if (!staleId || state.server !== "ready") return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    let stopped = false;
    const attempt = (index: number) => {
      if (stopped || index >= REREAD_DELAYS_MS.length) return;
      timer = setTimeout(() => {
        client.request("thread/read", { threadId: staleId, includeTurns: true })
          .then((read) => { if (!stopped) dispatch({ type: "reread", thread: read.thread }); })
          .catch(() => attempt(index + 1));
      }, REREAD_DELAYS_MS[index]);
    };
    attempt(0);
    return () => { stopped = true; clearTimeout(timer); };
  }, [staleId, state.server, client]);

  // Keep the applied reverse patch until history is confirmed or the files are restored.
  const pendingReverts = useRef(new Map<string, { turnId: string; root: string; patch: string }>());
  const revertingThreads = useRef(new Set<string>());

  const [rewind, setRewind] = useState<{ threadId: string; turnId: string } | null>(null);
  const rewindThread = async ({ threadId, turnId }: NonNullable<typeof rewind>) => {
    const current = stateRef.current.threads[threadId];
    if (selectedRef.current !== threadId || !current || current.activeTurnId || current.turns.at(-1)?.id !== turnId ||
        revertingThreads.current.has(threadId)) return;
    const front = destination.watch();
    revertingThreads.current.add(threadId);
    try {
      await client.request("thread/revert", { threadId, beforeTurnId: turnId });
      await openThread(threadId, front);
    } finally {
      revertingThreads.current.delete(threadId);
    }
  };

  /**
   * Revert: the turn's file changes undone (its diff applied in reverse, in the thread's repository),
   * then the turn and every later one removed from the thread (`thread/revert`, which changes the
   * history only). Asked first: one click on the first turn's Revert emptied a thread on a Mac, its
   * files untouched. If the files cannot be undone, the history stays as it is. What shell commands
   * changed is not in the diff and is not undone; the question says so (`revertQuestion`).
   */
  const revertTurn = async (turn: TurnView) => {
    const front = destination.watch();
    if (!selected) return;
    const thread = selected.thread;
    if (revertingThreads.current.has(thread.id)) return;
    let undone = pendingReverts.current.get(thread.id);
    // A refreshed history or a later completed turn can leave no control to retry the old Revert.
    if (undone && undone.turnId !== selected.turns.at(-1)?.id) {
      pendingReverts.current.delete(thread.id);
      undone = undefined;
    }
    if (undone && undone.turnId !== turn.id) throw new Error("Retry the previous Revert before reverting another turn in this chat.");
    const diff = turn.diff?.trim() ? turn.diff : null;
    if (diff && HOST === "web") {
      throw new Error("Undoing a turn's file changes is unavailable in the browser.");
    }
    // What shell commands changed is in no diff: the question says so when the turns ran any.
    const locale = language.locale;
    const question = revertQuestion(
      selected.turns,
      selected.turns.findIndex((entry) => entry.id === turn.id),
      locale && locale !== "en" ? (key, values = {}) => desktopLine(key, locale, values) : undefined,
    );
    if (!window.confirm(question)) return;
    const alreadyRemoved = async () => {
      const answer = await client.request("thread/read", { threadId: thread.id, includeTurns: true });
      if (answer.thread?.id !== thread.id || !Array.isArray(answer.thread.turns)) {
        throw new Error("Could not verify the turn's history.");
      }
      if (answer.thread.turns.some((entry) => entry.id === turn.id)) return false;
      pendingReverts.current.delete(thread.id);
      dispatch({ type: "reread", thread: answer.thread });
      return true;
    };
    revertingThreads.current.add(thread.id);
    try {
      if (undone) {
        // Retry only the history step, and only if a fresh read still shows the turn.
        if (await alreadyRemoved()) return;
      } else if (diff) {
        const place = bridge.git.available() ? await bridge.git.enclosing(thread.cwd) : null;
        if (!place) throw new Error("Undoing a turn's file changes needs its folder in a git repository: nothing was changed.");
        const { root, inside } = place;
        let patch = diff;
        // `at` is the end of a turn that has a duration.
        const since = turn.at && turn.durationMs != null ? turn.at - Math.ceil(turn.durationMs / 1000) - 1 : null;
        try {
          await bridge.git.apply(root, patch, { reverse: true, checkIndex: true, since, thread: thread.id });
        } catch (error) {
          if (!inside || /Unstage the related changes/.test(String(error))) throw error;
          patch = underDirectory(diff, inside);
          await bridge.git.apply(root, patch, { reverse: true, checkIndex: true, since, thread: thread.id });
        }
        undone = { turnId: turn.id, root, patch };
        pendingReverts.current.set(thread.id, undone);
      }
      try {
        await client.request("thread/revert", { threadId: thread.id, beforeTurnId: turn.id });
      } catch (error) {
        if (!undone) throw error;
        const refused = error instanceof RpcError || composerElsewhere(error);
        if (!refused) {
          // A lost answer can follow a successful history write. Restore files only if the turn is still there.
          if (await alreadyRemoved().catch(() => { throw error; })) return;
        }
        try {
          await bridge.git.apply(undone.root, undone.patch, {});
        } catch (failure) {
          // Git refuses a conflicting patch. Keep the edit and let a retry finish the history step.
          throw new Error(`The turn stays in the chat, but its file changes are undone and could not be put back: ${failure instanceof Error ? failure.message : String(failure)}`);
        }
        pendingReverts.current.delete(thread.id);
        throw error;
      }
      pendingReverts.current.delete(thread.id);
      await openThread(thread.id, front);
    } finally {
      revertingThreads.current.delete(thread.id);
    }
  };

  /** The goal row's requests (`thread/goal/*`); the server's notifications update the row. */
  const setGoal = (values: { objective?: string; status?: "active" | "paused" }): Promise<boolean> => {
    if (!selected) return Promise.resolve(true);
    const threadId = selected.thread.id;
    return client.request("thread/goal/set", { threadId, ...values })
      .then((answer) => {
        const goal = (answer as { goal?: ThreadGoal }).goal;
        if (goal) dispatch({ type: "goal", threadId, goal });
        setGoalEditing(false);
        return true;
      }).catch((error) => {
        notice(error);
        return false;
      });
  };
  const clearGoal = () => {
    if (!selected) return;
    const threadId = selected.thread.id;
    client.request("thread/goal/clear", { threadId }).then(() => dispatch({ type: "goal", threadId, goal: null })).catch(notice);
  };

  const selectMode = (mode: View | "admin") => {
    if (mode === "admin") {
      if (canOpenAdmin && !adminOpen) {
        setConnectAttempt(attempt => attempt + 1);
        navigateAdmin({ area: "dashboard" });
      }
    } else showView(destination.asks(), mode);
  };

  /** What `thread/start` adds for a thread of that project: its id and, in Work, the folders after the primary. */
  const projectFields = (work: boolean, project = startingProject): Record<string, unknown> => {
    if (!project) return {};
    const others = secondaryFolders(project);
    return { projectId: project.id, ...(work && others.length ? { runtimeWorkspaceRoots: others } : {}) };
  };

  /** A new Work thread offers `automation_update` and (when Settings › Project and terminal allows) the window's terminal and preview tools. */
  const windowToolFields = (): Record<string, unknown> => {
    const tools = threadWindowTools(bridge.host() === "electron", prefsRef.current.agentReadsWindow, HOST !== "ide");
    return tools.length ? { windowTools: tools } : {};
  };
  const askToolFields = (): Record<string, unknown> => (HOST === "ide" ? {} : { windowTools: [AUTOMATION_TOOL] });

  /** The saved Command review choice for a new Work task. It waits for the switch and the preferences, which the first
   * task after a start can overtake, and throws when the switch cannot be read: no task starts without the user's choice. */
  const commandReviewFields = async (): Promise<Pick<ParamsOf<"thread/start">, "approvalPolicy" | "approvalsReviewer">> => {
    if (HOST !== "electron" || !reviewSettingsOn(await readUserConfig())) return {};
    const { commandApprovalPolicy, commandReviewer } = prefsRef.current === DEFAULT_PREFS ? await loadPrefs() : prefsRef.current;
    return {
      ...(commandApprovalPolicy === "default" ? {} : { approvalPolicy: commandApprovalPolicy }),
      ...(commandReviewer === "default" ? {} : { approvalsReviewer: commandReviewer }),
    };
  };

  /** The new chat's mode. A first message that overtakes config.toml or the preferences waits for the mode and the permanent worktrees in them. */
  const settledChoice = async (cwd: string): Promise<NewThreadChoice> => {
    if (openedMessage?.choice) return openedMessage.choice;
    if (HOST !== "electron" || modeKnown.current.read || modeKnown.current.picked) return newChoice;
    const { desktop } = ((await readUserConfig()) ?? {}) as { desktop?: Record<string, unknown> | null };
    wtSettingsRef.current = worktreeSettings(desktop);
    const stored = prefsRef.current === DEFAULT_PREFS ? await loadPrefs() : prefsRef.current;
    return modeAt(next, cwd, [...stored.permanentWorktrees, ...permanentWorktrees], { ...windowChoice, mode: defaultCheckout(desktop) });
  };

  // A second send while the first one's thread is still starting starts no second thread, unless another place or chat was chosen since.
  const startingThread = useRef<Front | null>(null);
  /** The new chat's thread: its first message goes to it, whether or not it is what the user still looks at. `message` learns its mode, and what is gone. */
  const startThread = async (browserUse = false, message: Composed | null = null, followed: Promise<string | null> | null = null): Promise<Thread | null> => {
    const held = heldBecause();
    if (held) {
      notice(held);
      return null;
    }
    let cwd = newCwd;
    if (startingProject && !primaryFolder(startingProject)) {
      notice(`The project ${startingProject.name} has no folder: add one in Edit project, or ask in Ask.`);
      return null;
    }
    if (!cwd) {
      notice(NAME_THE_FOLDER);
      return null;
    }
    dispatch({ type: "dropNotice", message: NAME_THE_FOLDER });
    const front = destination.asks();
    startingThread.current = front;
    try {
      // Tried again later: what the message was written for may be gone by now, and no chat is started beside it.
      if (message?.again && (await bridge.folderExists(cwd)) === false) {
        message.gone = `The folder ${cwd} is not there any more.`;
        notice(`${message.gone} ${USE_HERE}`);
        return null;
      }
      // Read again here: the file may have been focused after New chat. A message sent again stays where it was written for.
      if (!message?.again) cwd = (await (followed ?? followEditor())) ?? cwd;
      const choice = await settledChoice(cwd);
      if (message) message.choice = choice;
      if (choice.mode === "worktree" && HOST === "electron" && bridge.git.available()) return await startInWorktree(cwd, choice, front, browserUse, message);
      const chatRepoFields = HOST === "web" && isChatRepoCwd(cwd) ? { prompt: CHAT_WORK_PROMPT } : {};
      const reviewFields = await commandReviewFields();
      const names = await sameNames(cwd);
      if (message) await stillTheirs(message.tenure);
      const started = await client.request("thread/start", { cwd, model: servedModel, permissions: profile, ...chatRepoFields, ...projectFields(true), ...windowToolFields(), ...deskViewField(cwd, prefsRef.current.folderViews, names), ...(browserUse ? { browserUse: true } : {}), ...reviewFields } as ParamsOf<"thread/start">);
      if (!threadPermissions.get(started.thread.id)) threadPermissions.confirm(started.thread.id, profile);
      if (browserUse) await readBrowserStatus();
      if (showOpened(started.thread, front)) setDrawer(false);
      return started.thread;
    } catch (error) {
      notice(error);
      return null;
    } finally {
      if (startingThread.current === front) startingThread.current = null;
    }
  };

  const links = prefs.worktreeThreads;
  selectedRef.current = state.selected;

  /** Records the checkout link. After Git moves the work, keep the correct location even if saving fails. */
  const setLink = (threadId: string, link: WorktreeLink | null, moved = false) => {
    const next = { ...prefsRef.current.worktreeThreads };
    if (link) next[threadId] = link;
    else delete next[threadId];
    return updatePrefs({ worktreeThreads: next }, moved);
  };

  /** The names in other cases a view is saved under that are this same folder on the disk (Windows). None when it cannot be asked. */
  const sameNames = async (cwd: string): Promise<string[]> => {
    const names = otherSpellings(cwd, prefsRef.current.folderViews);
    return names.length ? await bridge.sameFolders(cwd, names).catch(() => []) : [];
  };

  /** A new thread in a new managed worktree (§2.6): created, bound to the thread, its setup run, the oldest cleaned up. */
  const startInWorktree = async (cwd: string, choice: NewThreadChoice, front: Front, browserUse = false, message: Composed | null = null): Promise<Thread> => {
    const reviewFields = await commandReviewFields();
    if (message) await stillTheirs(message.tenure);
    const environment = newEnvs.find((entry) => entry.file === choice.environment);
    const setup = environment?.setup.trim() ? environment.file : undefined;
    const created = await bridge.worktrees.create(cwd, choice.base, choice.withChanges && !choice.base, wtSettingsRef.current.root, false, true, setup);
    let started: { thread: Thread };
    try {
      started = await client.request("thread/start", { cwd: created.cwd, model: servedModel, permissions: profile, ...projectFields(true), ...windowToolFields(), ...(browserUse ? { browserUse: true } : {}), ...reviewFields } as ParamsOf<"thread/start">);
      if (browserUse) await readBrowserStatus();
      if (!threadPermissions.get(started.thread.id)) threadPermissions.confirm(started.thread.id, profile);
    } catch (error) {
      await bridge.worktrees.start("left", created.root).catch(notice);
      void settleStarts();
      throw error;
    }
    const listed = projects(stateRef.current, askRoot, (thread) => projectFolder(thread, prefsRef.current.worktreeThreads)).map((group) => group.cwd);
    const sourceCwd = sourceFolder(cwd, created.sourceCwd, listed);
    const { linked } = await linkStart({ checkout: created.root, cwd: created.cwd, source: created.sourceRoot, sourceCwd }, started.thread.id);
    if (showOpened(started.thread, front)) setDrawer(false);
    const launch = setup ? runStartSetup(cwd, setup, created.cwd, created.root, started.thread.id).catch(notice) : null;
    void Promise.all([linked, launch]).then(([done]) => bridge.worktrees.start(done ? "linked" : "left", created.root)).catch(notice);
    void cleanUp(cwd, created.root);
    return started.thread;
  };

  const runStartSetup = (project: string, setup: string, cwd: string, checkout: string, thread: string) => {
    updatePrefs({ bottomPanel: true });
    return bridge.runTask(project, setup, "setup", cwd, thread, checkout);
  };

  const runRecoveredSetup = async (start: bridge.CutOffStart) => {
    if (!start.setup || !start.owner || prefsRef.current.worktreeThreads[start.owner]?.checkout !== start.checkout) return;
    const refused = refusal.current();
    if (refused) return notice(refused);
    try {
      await bridge.worktrees.start("resume", start.checkout);
      try {
        await runStartSetup(start.sourceCwd, start.setup, start.cwd, start.checkout, start.owner);
      } finally {
        await bridge.worktrees.start("linked", start.checkout);
      }
    } catch (error) {
      notice(error);
    }
    await settleStarts();
  };

  /**
   * Gives a start's checkout to its chat and links the chat to it at once; `linked` tells when that is saved.
   * False when either failed: the next start of the app tries again.
   */
  const linkStart = async (start: Pick<bridge.CutOffStart, "checkout" | "cwd" | "source" | "sourceCwd">, threadId: string, gone?: string): Promise<{ linked: Promise<boolean> }> => {
    const bound = await bridge.worktrees.bind(start.checkout, threadId, gone).then(() => true, (error) => {
      notice(error);
      return false;
    });
    if (!bound) return { linked: Promise.resolve(false) };
    const { checkout, cwd, source, sourceCwd } = start;
    const saved = prefsRef.current.worktreeThreads;
    const existing = saved[threadId]?.checkout === checkout ? saved[threadId] : undefined;
    const links = Object.fromEntries(Object.entries(saved).filter(([id, link]) => id === threadId || link.checkout !== checkout));
    if (existing && Object.keys(links).length === Object.keys(saved).length) return { linked: Promise.resolve(true) };
    links[threadId] = existing ?? { checkout, cwd, source, sourceCwd, location: "worktree", snapshot: null };
    return { linked: updatePrefs({ worktreeThreads: links }) };
  };

  /** The chat of a start that was cut off: the one its checkout was given to, or the first one started there. Null when the server has none. */
  const chatOfStart = async (start: bridge.CutOffStart): Promise<Thread | null> => {
    if (start.owner) {
      try {
        return (await client.request("thread/read", { threadId: start.owner, includeTurns: false })).thread;
      } catch (error) {
        if (!chatUnknown(error, start.owner)) throw error;
      }
    }
    for (const archived of [false, true]) {
      const { data } = await client.request("thread/list", { cwd: start.cwd, archived, limit: 1, sortKey: "created_at", sortDirection: "asc" });
      if (data[0]) return data[0];
    }
    return null;
  };

  /** Starts of chats in new worktrees that were cut off (tracker #6463): a found chat gets its link back; a checkout without one is offered under its project. */
  const settleStarts = async () => {
    if (HOST !== "electron" || POPOUT || !bridge.git.available()) return;
    try {
      const left: bridge.CutOffStart[] = [];
      for (const start of await bridge.worktrees.starts(wtSettingsRef.current.root) ?? []) {
        let reserved = false;
        let linked = false;
        try {
          await bridge.worktrees.start("resume", start.checkout);
          reserved = true;
          const saved = start.owner && prefsRef.current.worktreeThreads[start.owner];
          const known = saved && saved.checkout === start.checkout ? start.owner : null;
          const chat = known ?? (await chatOfStart(start))?.id;
          if (chat) linked = await (await linkStart(start, chat, start.owner ?? undefined)).linked;
          if (!linked || start.setup) left.push(linked ? { ...start, owner: chat ?? null } : start);
        } catch (error) {
          if (reserved) left.push(start);
          notice(error);
        } finally {
          if (reserved) await bridge.worktrees.start(linked ? "linked" : "left", start.checkout).catch(notice);
        }
      }
      setCutOffStarts(left);
    } catch (error) {
      notice(error);
    }
  };

  /** Recover on a checkout without a chat: its chat when the server has it by now, else a new one there. Nothing in the checkout changes. */
  const recoverStart = async (start: bridge.CutOffStart, front: Front) => {
    const refused = refusal.current();
    if (refused) return notice(refused);
    try {
      await bridge.worktrees.start("resume", start.checkout);
      let linked = false;
      try {
        const reviewFields = await commandReviewFields();
        const found = await chatOfStart(start);
        const project = serverProjects.find((entry) => entry.id === projectOfStart(start)) ?? null;
        const chat = found ?? (await client.request("thread/start", { cwd: start.cwd, model: servedModel, permissions: profile, ...projectFields(true, project), ...windowToolFields(), ...reviewFields } as ParamsOf<"thread/start">)).thread;
        linked = await (await linkStart(start, chat.id, start.owner ?? undefined)).linked;
        if (start.incomplete) notice("This worktree was still being made when the app closed: files may be missing from it.");
        if (found) void openThread(chat.id, front);
        else if (showOpened(chat, front)) setDrawer(false);
      } finally {
        await bridge.worktrees.start(linked ? "linked" : "left", start.checkout);
      }
    } catch (error) {
      notice(error);
    }
    await settleStarts();
  };

  /** Keeps the most recent managed worktrees (Settings › Worktrees), snapshotting the ones it removes. */
  const cleanUp = async (sourceCwd: string, spare: string) => {
    try {
      const current = stateRef.current;
      const otherSources = projects(current, askRoot, (thread) => projectFolder(thread, prefsRef.current.worktreeThreads))
        .map((group) => group.cwd).filter((folder) => folder && folder !== sourceCwd);
      const running = Object.keys(current.threads).filter((id) => isWorking(current, id));
      const activity = Object.fromEntries(Object.entries(current.threads).map(([id, state]) => [id, state.thread.updatedAt]));
      const result = await bridge.worktrees.cleanup({ sourceCwd, otherSources, spare, running, shown: current.selected, activity });
      const worktreeThreads = { ...prefsRef.current.worktreeThreads };
      for (const { thread, checkout, snapshot } of result.removed) {
        const link = worktreeThreads[thread];
        if (link?.checkout === checkout) worktreeThreads[thread] = { ...link, snapshot };
      }
      if (result.removed.length) {
        prefsRef.current = { ...prefsRef.current, worktreeThreads };
        setPrefs(prefsRef.current);
      }
      for (const error of result.errors) notice(error);
    } catch (error) {
      notice(error);
    }
  };

  /**
   * A new Ask thread: the UI names the prompt, `ragon web` sets its text, folder and sandbox. An
   * incognito one (DESKTOP_PARITY_CLAUDE §4.3) is ephemeral, so the server keeps no session file and
   * no memory of it, and its folder is marked so that leaving the question deletes it; if the mark
   * cannot be made, the question is dropped rather than kept. An incognito question joins no project.
   * One that was left before it opened is deleted like any other that is left, and nothing is sent.
   */
  const startAsk = async (incognito: boolean, front: Front, inProject = next.project): Promise<Thread> => {
    const project = projectNamed(inProject);
    if (inProject && !project && !incognito) throw new Error(PROJECT_GONE);
    const params = { model: servedModel, prompt: ASK_PROMPT, ...(incognito ? { ephemeral: true } : { ...projectFields(false, project), ...askToolFields() }) } as unknown as ParamsOf<"thread/start">;
    const started = await client.request("thread/start", params);
    if (incognito) {
      try {
        await bridge.incognito.mark(started.thread.id);
      } catch (error) {
        await client.request("thread/unsubscribe", { threadId: started.thread.id }).catch(() => {});
        throw error;
      }
      if (!front.holds()) {
        await client.request("thread/unsubscribe", { threadId: started.thread.id }).catch(() => {});
        await bridge.incognito.forget(started.thread.id);
        throw new Error("The incognito question was left before it opened: it is deleted, and nothing was sent.");
      }
      setIncognitoNext(false);
    }
    if (serverPlatform.current === "windows" && started.sandbox?.type === "readOnly" && front.holds()) {
      notice("This Ask question is read-only and cannot create documents. Run ragon sandbox setup --elevated in PowerShell, then restart Ragon and start a new question.");
    }
    showOpened(started.thread, front);
    return started.thread;
  };

  /**
   * A question asked from Quick Entry (DESKTOP_PARITY_CLAUDE §4.2): a new Ask thread with this text and
   * nothing else (no attachment waiting in the composer goes with it); when it cannot be sent, the text
   * waits in the composer of a new question instead, or over it when something else waits there.
   */
  const askNow = async (prompt: string, front: Front) => {
    const asked: Composed = { ...asComposed("ask", prompt), place: destination.current, projectName: projectNamed(windowNext.project)?.name ?? null, again: true };
    const waits = sameSince(front);
    try {
      const thread = await startAsk(false, front, windowNext.project);
      await stillTheirs(asked.tenure, thread);
      await sendMessage(client, { threadId: thread.id, activeTurnId: null, input: turnInput(prompt, []), followUp: prefs.followUp, effort, model: modelFor(thread), collaborationMode: planFor(thread.id) });
      recallLater(prompt, asked.tenure);
    } catch (error) {
      select(front, null);
      notSent(asked, waits);
      notice(error);
    }
  };

  const newQuestion = (front: Front) => {
    showCloudTask(front, null);
    select(front, null);
    setDrawer(false);
  };

  /** In the editor panel, until a place is chosen, a new chat is in the folder of the file that is active now (#6076). */
  const followEditor = async (): Promise<string | null> => {
    if (!IN_EDITOR || destination.current.turn !== AT_START.turn) return null;
    const folder = (await bridge.workTarget())?.cwd ?? null;
    // A place chosen while the editor was asked declines the answer, for a message already sent as well.
    if (destination.current.turn !== AT_START.turn) return null;
    if (folder) destination.relaunch(folder);
    return folder;
  };

  // New thread, like Ctrl+N, only clears the selection: the thread starts with its first message
  // (`sendWork`), so a click never leaves an empty "(new thread)" behind.
  const newThread = (front: Front) => {
    showCloudTask(front, null);
    select(front, null);
    setDrawer(false);
    void followEditor().catch(notice);
  };

  /** A folder chosen as where to work: a new chat there, so nothing goes on to a chat or a project left behind (#3874). */
  const newChatIn = (front: Front, folder: string, checkout = false) => {
    newThread(front);
    if (!destination.isMaking(folder)) destination.choose(front, { folder, checkout });
  };

  /** A named project chosen as where to work or ask. One with no folder has none in Work; Ask keeps the folder that was chosen for Work. */
  const placeOf = (project: Project, where: View) =>
    ({ project: project.id, folder: (where === "work" ? primaryFolder(project) : destination.known().folder) ?? "" });

  /** The same, for a new chat or question there. */
  const newChatFor = (front: Front, project: Project, where: View) => {
    destination.choose(front, placeOf(project, where));
    select(front, null);
  };

  /** A project was made or changed in `dialog`: it is listed, and that dialog closed. Says whether it was still open; a later one is left open. */
  const projectSaved = (dialog: { project: Project | null }, saved: Project): boolean => {
    keepProject(saved);
    void loadProjects();
    if (projectDialogRef.current !== dialog) return false;
    setProjectDialog(null);
    return true;
  };

  const addFiles = (files: Iterable<File>, paths: (string | null)[] = []) => {
    const added: PendingFile[] = [];
    let index = 0;
    for (const file of files) {
      const name = attachmentName(file.name, file.type, index);
      const kind = attachmentKind(file.type, name);
      added.push({ id: nextPendingId++, file, name, kind, preview: kind === "image" ? URL.createObjectURL(file) : null, path: paths[index] ?? null });
      index++;
    }
    if (added.length) setFilesFor(draftKeyRef.current, (list) => [...list, ...added]);
  };

  const removeFile = (id: number) => {
    setFilesFor(draftKeyRef.current, (list) => {
      const gone = list.find((item) => item.id === id);
      if (gone?.preview) URL.revokeObjectURL(gone.preview);
      return list.filter((item) => item.id !== id);
    });
  };

  /** Starts recording, or stops it and puts the text into the draft: read before it is sent. */
  const toggleDictation = async () => {
    if (dictation === "recording") {
      recorder.current?.stop();
      return;
    }
    if (dictation !== "idle") return;
    // The words go into the draft they were spoken for, if the thread changes before they come back.
    const key = draftKeyRef.current;
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      const media = new MediaRecorder(stream);
      const chunks: Blob[] = [];
      media.ondataavailable = (event) => {
        if (event.data.size > 0) chunks.push(event.data);
      };
      media.onstop = () => {
        stream.getTracks().forEach((track) => track.stop());
        recorder.current = null;
        const recording = new Blob(chunks, { type: media.mimeType || "audio/webm" });
        if (recording.size === 0) return setDictation("idle");
        setDictation("transcribing");
        bridge.transcribe(recording)
          .then((text) => {
            if (text) setDraftFor(key, (current) => (current.trim() ? `${current.replace(/\s+$/, "")} ${text}` : text));
          })
          .catch(notice)
          .finally(() => setDictation("idle"));
      };
      recorder.current = media;
      media.start();
      setDictation("recording");
    } catch (error) {
      notice(error);
    }
  };

  const onPaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = Array.from(event.clipboardData?.files ?? []);
    // A long paste becomes an attachment (DESKTOP_PARITY_CLAUDE §4.6), so the composer stays readable:
    // in Ask a file in the question's folder, in Work a chip whose text goes into the message.
    const pasted = files.length === 0 ? event.clipboardData?.getData("text/plain") ?? "" : "";
    if (pasted && prefsRef.current.pasteAsFile !== false && isLongPaste(pasted)) {
      event.preventDefault();
      const name = `pasted-${new Date().toISOString().replace(/[-:]/g, "").replace(/\..*$/, "").replace("T", "-")}-${nextPendingId}.txt`;
      setFilesFor(draftKeyRef.current, (list) => [...list, { id: nextPendingId++, file: new File([pasted], name, { type: "text/plain" }), name, kind: "file", preview: null, path: null, text: pasted }]);
      return;
    }
    if (files.length === 0) return;
    event.preventDefault();
    if (view === "ask") return addFiles(files);
    // Work (DESKTOP §16 B13): images attach, by their own path when they are files on this machine,
    // else written under $CODEX_HOME when sent; another file is named for the agent to read.
    workFiles(files);
  };

  /** Files picked with Work's paperclip or pasted in Work: images attach, other files on this machine become `@` mentions. */
  const workFiles = (files: File[]) => {
    const paths = files.map((file) => bridge.pathForFile(file));
    const images = files.map((file, index) => ({ file, path: paths[index] })).filter((entry) => IMAGE_TYPES.test(entry.file.type) || attachmentKind(entry.file.type, entry.file.name) === "image");
    if (images.length) addFiles(images.map((entry) => entry.file), images.map((entry) => entry.path));
    const others = files.map((file, index) => ({ file, path: paths[index] })).filter((entry) => !images.some((image) => image.file === entry.file));
    const mentions = others.filter((entry) => entry.path).map((entry) => `@${composeRoot ? mentionPath(composeRoot, entry.path as string) : entry.path}`);
    if (mentions.length) setDraft((text) => `${text}${text && !/\s$/.test(text) ? " " : ""}${mentions.join(" ")} `);
    if (others.some((entry) => !entry.path)) notice("Work attaches images; another file is named by its path, which a file from the clipboard does not have. Save it in the project, or drop it from the file manager.");
  };

  /**
   * Files dropped on the composer. Ask attaches them as it attaches picked files. In Work, Shift+drag
   * attaches images (sent by their path); a plain drop writes each file's path into the text as an
   * `@` mention, for the agent to read.
   */
  const onFiles = (files: File[], asImages: boolean) => {
    if (view === "ask") return addFiles(files);
    if (bridge.host() === "web") return notice(bridge.browserWorkAttachmentNotice);
    const paths = files.map((file) => bridge.pathForFile(file));
    if (asImages) {
      const images = files.map((file, index) => ({ file, path: paths[index] })).filter((entry) => entry.path && (IMAGE_TYPES.test(entry.file.type) || attachmentKind(entry.file.type, entry.file.name) === "image"));
      if (images.length === 0) return notice("Shift+drag attaches images that are files on this machine.");
      return addFiles(images.map((entry) => entry.file), images.map((entry) => entry.path));
    }
    const mentions = paths.filter((path): path is string => Boolean(path)).map((path) => `@${composeRoot ? mentionPath(composeRoot, path) : path}`);
    if (mentions.length) setDraft((text) => `${text}${text && !/\s$/.test(text) ? " " : ""}${mentions.join(" ")} `);
  };

  const reviewTurn = selected?.turns.at(-1);

  const effort = (() => {
    const model = pickerModels.find((entry) => entry.id === (chosenModel ?? servedModel)) ?? pickerModels[0] ?? null;
    return effortFor(model, prefs.effort);
  })();

  const startingInCloud = view === "work" && !selected && HOST === "electron" && newChoice.mode === "cloud" && Boolean(newChoice.cloudEnvironment);
  const folderlessWork = !startingInCloud && startsWithoutFolder({ view, hasThread: selected !== null, newCwd, project: startingProject });
  const sendsAsAsk = view === "ask" || (!IN_EDITOR && folderlessWork);
  const { count: contextCount } = usePromptEstimate(selected?.usage ?? null, draft, pending, effort, !sendsAsAsk);

  /** The thread's collaboration mode for its next turn: Plan when it (or, for a new thread, the composer) is in Plan mode. */
  const planFor = (threadId: string) => {
    const inPlan = planning.has(threadId) || (planning.has("") && !selected);
    if (inPlan && !planning.has(threadId)) setPlanning((set) => new Set([...[...set].filter((id) => id !== ""), threadId]));
    if (inPlan) planned.current.add(threadId);
    return collaborationMode(inPlan ? "plan" : planned.current.has(threadId) ? "default" : null, chosenModel ?? servedModel ?? pickerModels[0]?.id ?? null, effort);
  };
  const planKey = selected?.thread.id ?? "";
  const togglePlan = () => setPlanning((set) => {
    const next = new Set(set);
    if (next.has(planKey)) next.delete(planKey);
    else next.add(planKey);
    return next;
  });

  const docsSearchAvailable = useCallback(async (threadId?: string): Promise<boolean> => {
    try {
      let cursor: string | null = null;
      do {
        const status = await client.request("mcpServerStatus/list", {
          threadId, cursor, detail: "toolsAndAuthOnly",
        }) as ListMcpServerStatusResponse;
        const docs = status.data.find((entry) => entry.name === "ragon_docs");
        if (docs) return Boolean(docs.tools.docs_search) && (!docs.runtimeStatus || docs.runtimeStatus === "connected");
        cursor = status.nextCursor;
      } while (cursor);
    } catch {
      return false;
    }
    return false;
  }, [client]);

  /**
   * A project thread's turn carries the project's name, instructions and knowledge files (projects.ts)
   * on its first message and again after the project changed; `stamp` is recorded once the turn is sent.
   */
  const withProjectContext = async (thread: Thread, input: UserInput[], starting: boolean): Promise<{ input: UserInput[]; stamp: string | null }> => {
    const projectId = thread.projectId ?? (starting ? startingProject?.id ?? null : null);
    const project = projectId ? serverProjects.find((entry) => entry.id === projectId) ?? null : null;
    if (!project) return { input, stamp: null };
    const files: KnowledgeFile[] = bridge.knowledge.available() ? await bridge.knowledge.list(project.id).catch(() => []) : [];
    // Searched through ragon-docs when its collection is indexed (DESKTOP_PARITY_CLAUDE §4.7), read whole otherwise.
    const collection = knowledgeCollection(project.id);
    const indexed = files.length > 0 && await bridge.docs.status()
      .then((status) => status.collections.some((entry) => entry.name === collection && entry.counts.indexed > 0))
      .catch(() => false);
    const searchable = indexed && await docsSearchAvailable(thread.id) ? collection : null;
    const context = projectContext(project, files, searchable);
    const stamp = contextStamp(context);
    if (!context || prefsRef.current.projectContextSent[thread.id] === stamp) return { input, stamp: null };
    return { input: [...input, contextItem(context)], stamp };
  };
  const contextSent = (threadId: string, stamp: string | null) => {
    if (stamp) updatePrefs({ projectContextSent: { ...prefsRef.current.projectContextSent, [threadId]: stamp } });
  };

  /** A link's words take the place of the new chat's; while what it holds is out of sight, they come after it. */
  const fromLink = (where: View, prompt: string) => setDraftFor(keyOf(where, null), (current) => (keeping.sure || !current.trim() ? prompt : `${current}\n\n${prompt}`));
  /** The files of draft `key`, for the message being sent from it: they are that message's from now on (#3795). */
  const takeFiles = (key: string): PendingFile[] => {
    const files = attachedRef.current[key] ?? NO_FILES;
    if (files.length) setFilesFor(key, () => NO_FILES);
    return files;
  };
  /** Asked before each request that carries a message, after whatever was waited for: it goes out for its own account and into a question that is still there, or not at all. */
  const stillTheirs = async (of: number, to: Thread | null = null): Promise<void> => {
    await keeping.settled();
    const whose = keeping.whose(of, to?.id);
    if (whose !== "here") throw new Error(whose === "gone" ? goneWith(of) : keeping.sure ? ACCOUNT_LEFT : ACCOUNT_UNKNOWN);
    // And not from behind the sign-in: some of these requests are the main process's, which the client's own check does not see.
    const refused = refusal.current();
    if (refused) throw new Error(refused);
  };
  /** Why a message belongs to nobody any more. */
  const goneWith = (of: number) => (keeping.whose(of) === "gone" ? ACCOUNT_CHANGED : INCOGNITO_LEFT);
  /** A message as it is at Send, with the place it is meant for. */
  const asComposed = (where: View, words: string, files: PendingFile[] = NO_FILES, incognito = false): Composed => ({
    id: nextPendingId++, tenure: keeping.now, view: where, words, files, incognito, gone: null, again: openedMessage !== null,
    place: openedMessage?.place ?? destination.current, projectName: startingProject?.name ?? null,
    choice: where === "work" ? openedMessage?.choice ?? (modeIsKnown() ? newChoice : null) : null,
  });
  const modeIsKnown = () => HOST !== "electron" || modeKnown.current.read || modeKnown.current.picked;
  /** Asks later whether the composer is still for what it was for now: nothing newer than `front` was chosen, and no other kind of question. */
  const sameSince = (front: Front) => {
    const { turn } = destination.current;
    const switches = incognitoSwitches.current;
    return () => front.holds() && destination.current.turn === turn && incognitoSwitches.current === switches;
  };
  /** Lists a message with its own draft, and with nothing of it left anywhere else. */
  const listUnsent = ({ words, files, again: _again, ...message }: Composed) => {
    const key = unsentKeyOf(message.id, message.tenure);
    setDraftFor(key, words);
    setFilesFor(key, () => files);
    setUnsent((list) => [...list, message]);
  };
  /** The new chat's draft in `where`, when it holds anything: taken out of the composer. */
  const takeWaiting = (where: View): { words: string; files: PendingFile[] } | null => {
    const key = keyOf(where, null);
    const words = draftsRef.current[key] ?? "";
    const files = takeFiles(key);
    setDraftFor(key, "");
    return words.trim() || files.length ? { words, files } : null;
  };
  /**
   * A message that was not sent and has no chat to wait in (#3795): it is listed, with its own place. Only while the composer is
   * still for the same (`waits`) is it opened there at once, together with what was typed there since. One that did not come
   * from that draft (`again`) leaves it alone, and is listed when there is any.
   */
  const notSent = (message: Composed, waits: () => boolean) => {
    const whose = keeping.whose(message.tenure);
    if (whose === "gone") {
      forgetPreviews(message.files);
      return notice(ACCOUNT_CHANGED);
    }
    if (whose === "away") return listUnsent(message);
    const key = keyOf(message.view, null);
    const inUse = Boolean(draftsRef.current[key]?.trim() || attachedRef.current[key]?.length);
    if (message.gone || !waits() || (inUse && message.again)) return listUnsent(message);
    const since = takeWaiting(message.view);
    const typed = since && since.words.trim() && since.words.trim() !== message.words ? since.words : null;
    listUnsent({ ...message, words: [message.words, typed].filter(Boolean).join("\n\n"), files: [...message.files, ...(since?.files ?? [])] });
    setOpened({ id: message.id, turn: destination.current.turn });
  };
  /** Opens a listed message in the composer. What the new chat's composer holds is another message, and is listed in its stead. */
  const openUnsent = (message: Unsent) => {
    const front = destination.asks();
    const waiting = takeWaiting(message.view);
    if (waiting) {
      const project = projectNamed(windowNext.project);
      const folder = (project ? primaryFolder(project) : null) ?? windowNext.folder;
      listUnsent({
        id: nextPendingId++, tenure: keeping.now, view: message.view, ...waiting, place: destination.current, projectName: project?.name ?? null, gone: null, again: false,
        choice: message.view === "work" && modeIsKnown() ? modeAt(windowNext, folder, permanentWorktrees, windowChoice) : null,
        incognito: message.view === "ask" && incognitoNext,
      });
    }
    setUnsent((list) => list.map((entry) => (entry.id === message.id ? message : entry)));
    showView(front, message.view);
    newThread(front);
    setOpened({ id: message.id, turn: destination.current.turn });
  };
  /** "Put back": into the composer, for the message's own place. One whose place is missing stays listed. */
  const takeUp = (message: Unsent) => {
    if (!keeping.sure) return notice(ACCOUNT_UNKNOWN);
    const missing = missingFor(message) ?? (message.view === "work" && message.choice === null && modeKnown.current.picked ? "Whether this message was for Local or a worktree was not known yet." : null);
    if (missing) return notice(`${missing} ${USE_HERE}`);
    openUnsent({ ...message, gone: null });
  };
  /** "Use here": the only way to another place, the one the new chat's composer is for now. An incognito question stays one. */
  const useHere = (message: Unsent) => {
    if (!keeping.sure) return notice(ACCOUNT_UNKNOWN);
    const held = heldBecause() ?? (view === "work" && !newCwd ? NAME_THE_FOLDER : null);
    if (held) return notice(held);
    openUnsent({
      ...message, place: openedMessage?.place ?? destination.current, projectName: startingProject?.name ?? null, gone: null,
      choice: message.view === "work" && modeIsKnown() ? newChoice : null, incognito: message.incognito || (message.view === "ask" && incognitoOn),
    });
  };
  const dropUnsent = (message: Unsent) => {
    const key = unsentKeyOf(message.id, message.tenure);
    forgetPreviews(takeFiles(key));
    setDraftFor(key, "");
    setUnsent((list) => list.filter((entry) => entry.id !== message.id));
  };
  /** What the list shows: not the one in the composer, and none whose words and files were sent or taken out. */
  const listedUnsent = unsent.filter((message) => known && message.id !== openedMessage?.id && keeping.whose(message.tenure) === "here"
    && (drafts[unsentKeyOf(message.id, message.tenure)]?.trim() || attachedTo[unsentKeyOf(message.id, message.tenure)]?.length));

  /**
   * The one way back for messages that were not sent, in the order they were typed: into their chat's composer, in front or not,
   * before what was typed there since. One without a chat is listed (`notSent`); one that is nobody's any more is thrown away, and said to be.
   * What it returns is told whether they stay: when their chat's composer went to another window, its messages go from here again. One
   * without a chat always stays.
   */
  const putBack = (refused: Refused<Outgoing>[]): ((stays: boolean) => void) => {
    const drafts = new Map<string, Composed[]>();
    const say: (() => void)[] = [];
    const undo: (() => void)[] = [];
    for (const { message: { message, to, waits }, error } of refused) {
      const key = to && keyOf(message.view, to.id, message.tenure);
      if (key && keeping.whoseKey(key) === "gone") {
        say.push(() => { forgetPreviews(message.files); notice(goneWith(message.tenure)); });
        continue;
      }
      if (key) drafts.set(key, [...(drafts.get(key) ?? []), message]);
      else notSent(message, waits);
      if (error !== SAID) say.push(() => notice(error));
    }
    for (const [key, messages] of drafts) {
      const words = messages.map((message) => message.words).filter(Boolean).join("\n\n");
      const files = messages.flatMap((message) => message.files);
      if (words) {
        setDraftFor(key, (current) => {
          if (current.trim() === words) return current;
          const empty = !current.trim();
          const put = empty ? words : `${words}\n\n${current}`;
          // What is typed after them meanwhile stays; when it cannot be told what was typed, all of it stays.
          undo.push(() => setDraftFor(key, (now) => (
            now === put ? current
              : !empty ? (now.startsWith(put) ? now.slice(words.length + 2) : now)
              : now.startsWith(`${words}\n\n`) ? now.slice(words.length + 2)
              : now.startsWith(`${words}\n`) || now.startsWith(`${words} `) ? now.slice(words.length + 1)
              : now
          )));
          return put;
        });
      }
      if (files.length) {
        setFilesFor(key, (list) => [...files, ...list]);
        undo.push(() => setFilesFor(key, (list) => list.filter((file) => !files.includes(file))));
      }
    }
    return (stays) => (stays ? say : undo).forEach((step) => step());
  };
  const giveBack = (refused: Refused<Outgoing>[]) => putBack(refused)(true);
  const giveBackRef = useRef(giveBack);
  giveBackRef.current = giveBack;
  const putBackRef = useRef(putBack);
  putBackRef.current = putBack;
  const [appSends] = useState(() => (HOST === "electron" ? new AppSendQueue<Outgoing>(bridge.sendQueue, {
    id: clientMessageId,
    pack: ({ message, other }) => ({
      account: keeping.accountOf(message.tenure), incognito: message.incognito, message: !other, words: message.words,
      files: message.files.map(({ name, kind, file, path, text }) => ({ name, kind, mime: file.type, path, ...(text === undefined ? {} : { text }) })),
      about: { view: message.view, place: message.place, choice: message.choice, projectName: message.projectName },
    }),
    packed: ({ message }) => Promise.all(message.files.map(async ({ name, kind, file, path, text }) => ({
      name, kind, mime: file.type, path, ...(text === undefined ? {} : { text }), ...(path === null && text === undefined ? { data: await bridge.base64(file) } : {}),
    }))),
    unpack: ({ chat, account, incognito, words, files, about }) => {
      const lost = files.filter((file) => file.path === null && file.text === undefined && file.data === undefined);
      if (lost.length) notice(`Attach again: ${lost.map(({ name }) => name).join(", ")}.`);
      return {
        to: chat === null ? null : { id: chat } as Thread,
        waits: () => false,
        message: {
          ...(about as Pick<Composed, "view" | "place" | "choice" | "projectName">), id: nextPendingId++, tenure: keeping.tenureOf(account), incognito, gone: null, again: true, words,
          files: files.filter((file) => !lost.includes(file)).map(({ name, kind, mime, path, text, data }) => {
            const file = new File([text ?? (data === undefined ? "" : Uint8Array.from(atob(data), (char) => char.charCodeAt(0)))], name, { type: mime });
            return { id: nextPendingId++, file, name, kind, path, preview: kind === "image" && data !== undefined ? URL.createObjectURL(file) : null, ...(text === undefined ? {} : { text }) };
          }),
        },
      };
    },
    reason: (error) => (error === SAID ? null : reason(error)),
    error: (why) => why ?? SAID,
    giveBack: (refused) => giveBackRef.current(refused),
    putBack: (refused) => putBackRef.current(refused),
    unsure: () => notice("The agent ended before it answered. Your message comes back here if the agent does not have it."),
  }) : null));
  const [sends] = useState<Sends<Outgoing>>(() => appSends ?? new SendQueue<Outgoing>((refused) => giveBackRef.current(refused)));
  // What another window could not send, or this one before the agent ended, comes to the window that has the chat's composer now.
  // Not before it is known who is signed in here: it is somebody's.
  reconcileSendsRef.current = () => { void appSends?.reconcile(); };
  const takeReturned = () => {
    if (windowsRef.current?.returned && keeping.sure && keeping.heard) void appSends?.take().catch(notice);
  };
  const takeReturnedRef = useRef(takeReturned);
  takeReturnedRef.current = takeReturned;
  useEffect(() => takeReturnedRef.current(), [windowsState, known]);

  /** Puts a message of Work into its chat's queue. When its turn comes, its checkout is reserved for as long as `deliver` runs. */
  const sendInTurn = (entry: Outgoing, folder: string | null, front: Front, deliver: (claim: Claim) => Promise<void>) =>
    sends.send(entry.to?.id ?? null, entry, async ({ joins, ...sent }) => {
      entry.sent = sent;
      const { release, targetKnown } = await reserveUse(entry.to?.id ?? null, folder);
      try {
        // An open chat's message goes to that chat, whatever is in front by now; a new chat is started only where the user still is.
        if (!entry.to && !front.holds()) throw SAID;
        await deliver({ release, targetKnown: (thread) => {
          targetKnown(thread);
          entry.to = thread;
          joins(thread.id);
        } });
      } finally {
        await release();
      }
    });

  /** Sends `typed` to `thread` as its turn stands now that the message's own turn has come, not as it stood at Enter. */
  const sendTurn = async (thread: Thread, { message: { tenure: of }, sent }: Outgoing, typed: UserInput[], mode: "default" | "steer" | "queue", options: Partial<SendOptions>, starting: boolean | null) => {
    const { input, stamp } = starting === null ? { input: typed, stamp: null } : await withProjectContext(thread, typed, starting);
    const permissions = options.permissions ? await permissionsToSend(thread.id) : undefined;
    await stillTheirs(of, thread);
    // The turn that another window's message started is known to the queue before this window hears of it.
    if (sent?.running && newestTurn.current.get(thread.id)?.id !== sent.running) newestTurn.current.set(thread.id, { id: sent.running, spoken: false });
    const newest = newestTurn.current.get(thread.id);
    const activeTurnId = stateRef.current.threads[thread.id]?.activeTurnId ?? (newest && !newest.spoken ? newest.id : null);
    // Nothing steers a compaction.
    const compacts = activeTurnId !== null && compacting.current.has(thread.id) && compacting.current.get(thread.id) !== activeTurnId;
    const how = await sendMessage(client, {
      threadId: thread.id,
      activeTurnId,
      // The turn that runs has the project's context already.
      input: activeTurnId ? typed : input,
      followUp: compacts ? "queue" : mode === "default" ? prefs.followUp : mode,
      effort,
      model: modelFor(thread),
      collaborationMode: planFor(thread.id),
      ...options,
      permissions,
      messageId: sent?.id,
      onStarted: ({ id, status }) => {
        if (status === "inProgress" && newestTurn.current.get(thread.id)?.id !== id) newestTurn.current.set(thread.id, { id, spoken: false });
      },
    });
    if (permissions && how !== "steered") threadPermissions.confirm(thread.id, permissions);
    if (!activeTurnId) contextSent(thread.id, stamp);
  };

  /** What the editor shows, for a message that takes it along. */
  const askEditor = (message: string, files: PendingFile[], followed: Promise<string | null> | null): Promise<{ input: bridge.EditorContextInput | null } | { error: unknown }> | null => {
    // The chip speaks for the folder before the editor was asked: when the chat starts elsewhere, that one is asked whatever it shows.
    if (!IN_EDITOR || !includeEditorContext || !composeRoot || !(editorContext || followed)) return null;
    const text = withPasted(message, files);
    const asked = followed
      ? followed.then((folder) => {
        const root = folder ?? composeRoot;
        return editorContext || root !== composeRoot ? bridge.editorContextInput(root, text) : null;
      })
      : bridge.editorContextInput(composeRoot, text);
    return asked.then((input) => ({ input }), (error: unknown) => ({ error }));
  };

  /** Why Work does not take a message at all, "" when there is nothing to send, or null: asked before it is taken out of the composer. */
  const refusedByWork = (message: string, files: PendingFile[]): string | null => {
    if (IN_EDITOR && folderlessWork) return NAME_THE_FOLDER;
    if (!startingInCloud || !newChoice.cloudEnvironment) return null;
    // The task takes text only: a long paste goes into it as in a local chat, an image is refused here.
    if (files.some((item) => item.kind === "image")) return "A cloud task takes text only. Remove the image to send it.";
    return withPasted(message, files).trim() ? null : "";
  };

  /** Sends a message of Work whose turn has come. `asked`: what the editor showed at Enter, for an open chat. */
  const sendWork = async (entry: Outgoing, mode: "default" | "steer" | "queue", claim: Claim, asked: ReturnType<typeof askEditor>) => {
    const { message: composed } = entry;
    const { words: message, files } = composed;
    if (startingInCloud && newChoice.cloudEnvironment) {
      const branch = (newChoice.cloudBranch ?? newBranches?.current ?? "main").trim() || "main";
      const env = newChoice.cloudEnvironment;
      const front = destination.asks();
      entry.waits = sameSince(front);
      setSending(true);
      try {
        await stillTheirs(composed.tenure);
        const created = await bridge.cloud.create({
          environmentId: env.id,
          environmentLabel: env.label,
          branch,
          prompt: withPasted(message, files).trim(),
        });
        showCloudTask(front, created);
        recallLater(message, composed.tenure);
      } finally {
        setSending(false);
      }
      return;
    }
    const starting = !entry.to;
    // A new chat's folder is settled once: its context and its start get the same one (#6076).
    const followed = starting && IN_EDITOR && !composed.again ? followEditor() : null;
    followed?.catch(() => undefined);
    const editorInput = starting ? askEditor(message, files, followed) : asked;
    // `@Browser` in a new chat turns browser use on for that chat when only the user's own settings had it off (§10.3).
    const started = starting ? startThread(browserSwitchable && browserMentioned(message), composed, followed) : null;
    // Counted from after the start's own choice of its chat, so that it lapses with the user's next one only.
    entry.waits = sameSince(destination.watch());
    const target = entry.to ?? (await started);
    if (!target) throw SAID;
    claim.targetKnown(target);
    await stillTheirs(composed.tenure, target);
    // A pasted image has no path of its own: the main process writes it under $CODEX_HOME first (B13).
    const images = await Promise.all(files.filter((item) => item.kind === "image").map(async (item) => item.path ?? (await bridge.workAttach(item.file, "image", item.name))));
    // Long pastes go into the message itself: Work writes nothing into a project for them.
    const text = withPasted(message, files);
    const typed = [...composeInput(text, rootSkills, images), ...pluginMentions(text, plugins)];
    let fromEditor: bridge.EditorContextInput | null = null;
    if (editorInput) {
      const result = await editorInput;
      if ("error" in result) throw result.error;
      fromEditor = result.input;
      if (fromEditor) {
        const first = typed[0];
        if (first?.type === "text") first.text = fromEditor.text;
        if (fromEditor.file) typed.push({ type: "mention", ...fromEditor.file });
      }
    }
    if (typed.length === 0) throw SAID;
    const cwd = turnCwd(prefsRef.current.worktreeThreads[target.id]);
    if (starting && target.cwd && !cwd) {
      const folder = await client.request("fs/readDirectory", { path: target.cwd }).catch(() => null);
      if (folder) setDeskStart({ id: target.id, cwd: target.cwd, entries: folder.entries });
    }
    await sendTurn(target, entry, typed, mode, { permissions: profile, cwd }, starting);
    if (fromEditor?.revision != null) void bridge.editorContextUsed(fromEditor.revision).catch(() => undefined);
    recallLater(message, composed.tenure);
    forgetPreviews(files);
  };

  // Draft attachments survive a failed send. Keep each in-flight or successful upload with its
  // attachment so a retry in the same question can use it without writing another copy.
  const askUploads = useRef(new WeakMap<PendingFile, { threadId: string; path: Promise<string> }>());
  const uploadAskFile = (threadId: string, file: PendingFile): Promise<string> => {
    const cached = askUploads.current.get(file);
    if (cached?.threadId === threadId) return cached.path;
    const path = bridge.upload(threadId, file.file, file.kind, file.name).then((saved) => saved.path);
    askUploads.current.set(file, { threadId, path });
    void path.catch(() => {
      if (askUploads.current.get(file)?.path === path) askUploads.current.delete(file);
    });
    return path;
  };

  /** Sends a question, in the chat it was asked in or in a new one, which opens while `front` holds. */
  const sendAsk = async (entry: Outgoing, mode: "default" | "steer" | "queue", front: Front, joins: (chat: string) => void) => {
    const { words: message, files, tenure: of, incognito } = entry.message;
    const starting = !entry.to;
    const thread = entry.to ?? (await startAsk(incognito, front));
    entry.to = thread;
    joins(thread.id);
    await stillTheirs(of, thread);
    // Attachments go into the thread's own folder, which exists once the thread does.
    const attached: Attached[] = await Promise.all(
      files.map(async (item) => ({ kind: item.kind, name: item.name, path: await uploadAskFile(thread.id, item) })),
    );
    await sendTurn(thread, entry, [...turnInput(message, attached), ...pluginMentions(message, plugins)], mode, {}, starting);
    recallLater(message, of, thread);
    forgetPreviews(files);
  };

  /**
   * A `!` command (DESKTOP_PARITY §2.3): run in the user's own shell in the thread's folder, as the
   * Codex app runs it, its output shown in the thread. A thread is started first when none is open.
   * The policy refuses it at `/airgapped on`; the refusal is the notice.
   */
  const runShell = async (command: string, entry: Outgoing, claim: Claim) => {
    const { message: composed } = entry;
    const started = entry.to ? null : startThread(false, composed);
    entry.waits = sameSince(destination.watch());
    const target = entry.to ?? (await started);
    if (!target) throw SAID;
    claim.targetKnown(target);
    await stillTheirs(composed.tenure, target);
    await client.request("thread/shellCommand", { threadId: target.id, command });
    recallLater(composed.words, composed.tenure);
  };

  /**
   * `/init` (DESKTOP §16 B38, init.ts): a turn in the thread (one started first when none is open)
   * asking for a short AGENTS.md at the repository's root, or changes proposed to the one there. It
   * runs as any message does, under the thread's permissions, so the file is the turn's change.
   */
  const initRepo = async (words: string, entry: Outgoing, claim: Claim) => {
    const { message: composed } = entry;
    const started = entry.to ? null : startThread(false, composed);
    entry.waits = sameSince(destination.watch());
    const target = entry.to ?? (await started);
    if (!target) throw SAID;
    claim.targetKnown(target);
    const cwd = turnCwd(prefsRef.current.worktreeThreads[target.id]);
    const present = await client.request("fs/readFile", { path: agentsPath(cwd ?? target.cwd) }).then(() => true, () => false);
    await sendTurn(target, entry, turnInput(initPrompt(present ? "present" : "none", words), []), "default", { permissions: profile, cwd }, null);
    recallLater(composed.words, composed.tenure);
  };

  /** Why nothing may be sent from what is on screen yet, or null: the new chat's place is not known (#3795, #3874). It is asked of
   * the state itself and of what is on screen, so an answer that came a moment ago does not let a message go to the place before it. */
  const heldBecause = () => {
    if (!keeping.sure) return ACCOUNT_UNKNOWN;
    if (selected) return null;
    // A worktree or a cloud task starts from the folder's own branch and environments, not from those of the one before it (#4122).
    const reading = view === "work" && newChoice.mode !== "local" && !optionsRead
      ? `The branches and environments of ${newFolder} are still being read. Your message is kept: send it again in a moment.` : null;
    // An opened message is only in the composer while its own place is there.
    if (openedMessage) return reading;
    const held = view === "work" ? destination.current.held ?? next.held : null;
    return held ?? (next.project && !startingProject && !(view === "ask" && incognitoOn) ? PROJECT_GONE : null) ?? reading;
  };

  const stopping = useRef(new Set<string>());
  const movingWork = useRef(new Map<string, string[]>());
  const submittingWork = useRef(new Set<{ thread: string | null; folder: string | null }>());
  const movePending = "This chat is being handed off. Send again when the move finishes.";
  const moveOwns = (thread: string | null, folder: string | null) =>
    (thread !== null && movingWork.current.has(thread))
    || (folder !== null && [...movingWork.current.values()].some((roots) =>
      roots.some((root) => sameCheckout(checkoutKey(root), checkoutKey(folder)))));
  const reserveUse = async (thread: string | null, folder: string | null): Promise<Claim> => {
    const activity = { thread, folder };
    submittingWork.current.add(activity);
    let reservation: string | null = null;
    const release = async () => {
      submittingWork.current.delete(activity);
      if (reservation) await bridge.worktrees.release(reservation).catch(notice);
    };
    try {
      if (moveOwns(thread, folder)) throw new Error(movePending);
      if (HOST === "electron") {
        // A look-up that fails does not hold the message back: the folder itself is what is reserved then.
        const root = folder && bridge.git.available() ? await enclosingRoot(folder).catch(() => folder) : null;
        if (root) activity.folder = root;
        if (moveOwns(thread, activity.folder)) throw new Error(movePending);
        reservation = await bridge.worktrees.reserve("use", thread, root ? [root] : []);
      }
      return { release, targetKnown: ({ id }) => { activity.thread = id; } };
    } catch (error) {
      await release();
      throw error;
    }
  };
  /** A cloud task's message is between its Enter and the server's answer: `sending` says so only once the page has drawn it. */
  const startingCloudTask = useRef(false);
  const send = async (text: string, mode: "default" | "steer" | "queue") => {
    const message = text.trim();
    const threadId = selected?.thread.id ?? null;
    if (sending || (threadId && stopping.current.has(threadId))) return;
    if (view === "work" && moveOwns(threadId, workFolder)) return notice(movePending);
    // Before anything is run, written or cleared: the words and files stay in the composer.
    const refused = refusal.current();
    if (refused) return notice(refused);
    const slash = parseSlash(message);
    // `/chat` and `/project` choose another place, which is what a message that is held needs.
    const held = keeping.sure && (slash?.command.name === "chat" || slash?.command.name === "project") ? null : heldBecause();
    if (held) return notice(held);
    const from = draftKeyRef.current;
    // Enter again before the window shows that the message has gone: there is nothing more to send.
    if ((draftsRef.current[from] ?? "") !== draft) return;
    if (slash) return runCommand(slash.command, slash.args, true);
    const shell = view === "work" ? parseShell(message) : null;
    // Check the whole batch before starting a chat. Local Work uploads only images without a path.
    if (!shell && bridge.host() === "electron") {
      try {
        for (const item of pending) {
          if (sendsAsAsk || (!startingInCloud && item.kind === "image" && !item.path)) {
            checkAttachmentSize(item.file.size, item.kind);
          }
        }
      } catch (error) {
        return notice(error);
      }
    }
    const waiting = attachedRef.current[from] ?? NO_FILES;
    if (!shell && !message && !waiting.length) return;
    const to = selected?.thread ?? null;
    const question = view === "ask" || (!shell && sendsAsAsk && !(startingInCloud && newChoice.cloudEnvironment));
    const cloudTask = startingInCloud && !shell;
    if (view === "work") {
      if (!to && startingThread.current?.holds()) return;
      const unfit = shell ? null : refusedByWork(message, waiting);
      if (unfit !== null) return unfit ? notice(unfit) : undefined;
      if (cloudTask && startingCloudTask.current) return;
    }
    // Words and files leave the composer together, before anything is waited for: what is written there from now on is another message (#3795, #6311).
    const composed = asComposed(question ? "ask" : "work", shell ? `!${shell}` : message, shell ? NO_FILES : takeFiles(from),
      question && (selected ? selected.thread.ephemeral : incognitoOn && bridge.incognito.available()));
    setDraftFor(from, "");
    if (!to) setOpened(null);
    if (question) {
      // No folder to start in (APP_UI_MATCH Q1): the first message of Work runs as a chat with no workspace.
      if (view === "work") putView(destination.asks(), "ask");
      const front = to ? destination.watch() : destination.asks();
      const entry: Outgoing = { message: composed, to, waits: sameSince(front) };
      setSending(true);
      await sends.send(threadId, entry, ({ joins, ...sent }) => {
        entry.sent = sent;
        return sendAsk(entry, mode, front, joins);
      });
      return setSending(false);
    }
    const front = destination.watch();
    const entry: Outgoing = { message: composed, to, waits: sameSince(front), other: Boolean(shell) || cloudTask };
    const asked = shell || !to ? null : askEditor(message, composed.files, null);
    if (!to) startingThread.current = front;
    if (cloudTask) startingCloudTask.current = true;
    await sendInTurn(entry, startingInCloud ? null : workFolder, front, (claim) => (shell ? runShell(shell, entry, claim) : sendWork(entry, mode, claim, asked)));
    if (startingThread.current === front) startingThread.current = null;
    if (cloudTask) startingCloudTask.current = false;
  };

  const stop = () => {
    if (!selected?.activeTurnId || !composerHere) return;
    const threadId = selected.thread.id;
    if (stopping.current.has(threadId)) return;
    stopping.current.add(threadId);
    void interruptTurn(client, dispatch, threadId, selected.activeTurnId)
      .catch(notice)
      .finally(() => stopping.current.delete(threadId));
  };

  const stopSubagent = async (threadId: string) => {
    const child = stateRef.current.threads[threadId];
    if (!child || !isWorking(stateRef.current, threadId)) return;
    try {
      let turnId = child.activeTurnId;
      if (!turnId) {
        const { data: [latest] } = await client.request("thread/turns/list", { threadId, limit: 1, itemsView: "notLoaded" });
        const current = stateRef.current;
        if (!isWorking(current, threadId)) return;
        if (!latest) throw new Error("The server did not return a turn. Open the chat and try again.");
        if (latest.status !== "inProgress") return;
        const seen = current.threads[threadId]?.turns.find((turn) => turn.id === latest.id);
        if (seen && seen.status !== "inProgress") return;
        turnId = latest.id;
      }
      await interruptTurn(client, dispatch, threadId, turnId);
    } catch (error) {
      notice(`Could not stop ${child.thread.agentNickname || child.thread.name || "subagent"}: ${reason(error)}`);
    }
  };

  const setName = async (threadId: string, name: string) => {
    await client.request("thread/name/set", { threadId, name });
    const updated = { method: "thread/name/updated", params: { threadId, threadName: name } } as ServerNotification;
    dispatch({ type: "notification", notification: updated });
  };

  /** Renames a thread; Ctrl+Z puts the old name back. */
  const rename = async (threadId: string, name: string) => {
    setRenaming(null);
    const trimmed = name.trim();
    const current = state.threads[threadId]?.thread;
    // Left as it opened (a blur, Enter on the shown title): nothing to rename, and a title taken
    // from the first question does not harden into a name.
    if (!trimmed || (current && trimmed === renameStart(current))) return;
    const before = current?.name ?? null;
    try {
      await setName(threadId, trimmed);
      undoStack.push({ label: "Rename", undo: () => setName(threadId, before ?? ""), redo: () => setName(threadId, trimmed) });
    } catch (error) {
      notice(error);
    }
  };

  /** Archives a thread and starts removing its managed worktree, keeping a snapshot for Restore. */
  const archiveOne = async (threadId: string) => {
    const before = prefsRef.current.worktreeThreads[threadId];
    const claim = await reserveUse(threadId, before?.checkout ?? null);
    try {
      await client.request("thread/archive", { threadId });
      const prefsNow = prefsRef.current;
      const link = prefsNow.worktreeThreads[threadId];
      const removed = link && !(link.handedOff && link.location === "local") && bridge.git.available() && !prefsNow.permanentWorktrees.includes(link.checkout)
        ? bridge.worktrees.remove(link.sourceCwd, link.checkout, wtSettingsRef.current.root, threadId, undefined, threadId).then((snapshot) => {
            const saved = { ...link, snapshot };
            setLink(threadId, saved);
            return saved;
          }).catch((error) => { notice(error); return null; })
        : Promise.resolve(null);
      dispatch({ type: "archived", threadId });
      setFound((list) => list && { ...list, hits: list.hits.filter((result) => result.thread.id !== threadId) });
      void removed.finally(claim.release);
      return { threadId, removed };
    } catch (error) {
      await claim.release();
      throw error;
    }
  };
  type Archived = Awaited<ReturnType<typeof archiveOne>>;

  /** One undo entry for all the threads archived by a single action. */
  const archiveUndo = (label: string, archived: Archived[]) => undoStack.push({
    label,
    undo: async () => {
      for (const entry of archived) {
        const saved = await entry.removed;
        if (saved) {
          try {
            await restoreLinkedWorktree(entry.threadId, saved);
            entry.removed = Promise.resolve(null);
          } catch (error) {
            // The chat still comes back; its saved work stays with it, for Restore.
            notice(error);
          }
        }
        const answer = (await client.request("thread/unarchive", { threadId: entry.threadId })) as { thread?: Thread };
        if (answer.thread) dispatch({ type: "threads", list: [answer.thread] });
      }
    },
    redo: async () => {
      for (const entry of archived) {
        const { removed } = await archiveOne(entry.threadId);
        entry.removed = removed;
      }
    },
  });

  const archive = async (threadId: string) => {
    try {
      archiveUndo("Archive", [await archiveOne(threadId)]);
    } catch (error) {
      notice(error);
    }
  };

  /** A project's menu: Archive chats archives every thread of it (one undo brings them back). */
  const archiveProjectChats = async (project: Project) => {
    const ids = Object.values(state.threads).filter((view) => view.thread.projectId === project.id && !view.thread.ephemeral).map((view) => view.thread.id);
    if (ids.length === 0) return notice(`${project.name} has no chats to archive.`);
    if (!window.confirm(`Archive the ${ids.length} chat${ids.length === 1 ? "" : "s"} of ${project.name}? Ctrl+Z brings them back.`)) return;
    const done: Archived[] = [];
    try {
      for (const id of ids) done.push(await archiveOne(id));
    } catch (error) {
      notice(error);
    }
    if (done.length) archiveUndo(`Archive ${project.name}'s chats`, done);
  };

  /** A project made with no folder gets one of its own (Add folder), and the next thread starts there. */
  const addProjectFolder = async (project: Project) => {
    // The main process makes the folder, so the client's own check would come after it. A folder is an account's (#4288).
    const owner = whoseWindow.last();
    const refused = refusal.current() ?? (owner === null ? OTHER_ACCOUNT : null);
    if (refused) return notice(refused);
    const front = destination.asks();
    const claim = destination.begin(front, `The folder of ${project.name} is still being made. Your message is kept: send it again in a moment.`, { project: project.id });
    select(front, null);
    try {
      const folder = await giveFolder(client, project, async () => {
        if (owner === null || (await whoseWindow.read()) !== owner) throw new Error(OTHER_ACCOUNT);
      });
      keepProject({ ...project, roots: [{ path: folder }] } as Project);
      await loadProjects();
      claim.resolve({ project: project.id, folder });
    } catch (error) {
      claim.fail(`The folder of ${project.name} could not be made.`);
      notice(error instanceof bridge.ProjectFolderError ? error.message : error);
    }
  };

  /** A project's metadata changed (Remove from the sidebar, Restore), the change undoable. */
  const setProjectMetadata = async (project: Project, changes: Record<string, string | null>, label: string) => {
    try {
      const metadata = withMetadata(project.metadata, changes);
      await client.request("project/update", { projectId: project.id, metadata });
      await loadProjects();
      undoStack.push({
        label,
        undo: async () => {
          await client.request("project/update", { projectId: project.id, metadata: withMetadata(project.metadata, {}) });
          await loadProjects();
        },
        redo: async () => {
          await client.request("project/update", { projectId: project.id, metadata });
          await loadProjects();
        },
      });
    } catch (error) {
      notice(error);
    }
  };

  /** A thread moved into a project, or out of its project (`thread/metadata/update`'s `projectId`). */
  const moveToProject = async (threadId: string, projectId: string | null) => {
    try {
      const answer = (await client.request("thread/metadata/update", { threadId, projectId } as ParamsOf<"thread/metadata/update">)) as { thread?: Thread };
      if (answer.thread) dispatch({ type: "threads", list: [answer.thread] });
      else dispatch({ type: "notification", notification: { method: "thread/project/updated", params: { threadId, projectId } } as ServerNotification });
    } catch (error) {
      notice(error);
    }
  };

  /**
   * Deletes threads for good (DESKTOP §16 B36), after a confirmation naming each: `thread/delete` one
   * at a time (the server deletes the subagents' threads with it, saying `thread/deleted` for each), a
   * managed worktree removed as Archive removes it, and what the window kept about them forgotten
   * (selection.ts `forgetThreads`). No undo entry. Returns the threads deleted.
   */
  const deleteThreads = async (ids: string[]): Promise<string[]> => {
    const chosen = ids.map((id) => state.threads[id]?.thread).filter((thread): thread is Thread => Boolean(thread));
    if (chosen.length === 0) return [];
    const labels = chosen.map((thread) => (isAskThread(thread, askRoot) ? askTitle(thread) : thread.name || thread.preview || "(new chat)"));
    if (!window.confirm(deleteQuestion(labels, chosen.some((thread) => isAskThread(thread, askRoot))))) return [];
    const done: string[] = [];
    try {
      for (const thread of chosen) {
        const link = prefsRef.current.worktreeThreads[thread.id];
        const claim = await reserveUse(thread.id, link?.checkout ?? null);
        try {
          await client.request("thread/delete", { threadId: thread.id });
          done.push(thread.id);
          const removed = link && !(link.handedOff && link.location === "local") && bridge.git.available() && !permanentWorktrees.includes(link.checkout)
            ? bridge.worktrees.remove(link.sourceCwd, link.checkout, wtSettings.root, thread.id, undefined, thread.id).catch(notice)
            : Promise.resolve();
          void removed.finally(claim.release);
          dispatch({ type: "notification", notification: { method: "thread/deleted", params: { threadId: thread.id } } as ServerNotification });
          setFound((list) => list && { ...list, hits: list.hits.filter((result) => result.thread.id !== thread.id) });
        } catch (error) {
          await claim.release();
          throw error;
        }
      }
    } catch (error) {
      notice(error);
    }
    if (done.length) updatePrefs(forgetThreads(prefsRef.current, done));
    return done;
  };
  /** The choice's Archive: every chosen thread archived, one undo entry bringing them all back. */
  const archiveChosen = async (ids: string[]) => {
    const done: Archived[] = [];
    try {
      for (const id of ids) done.push(await archiveOne(id));
    } catch (error) {
      notice(error);
    }
    if (done.length) archiveUndo(done.length === 1 ? "Archive" : `Archive ${done.length} chats`, done);
    return done;
  };
  /** Runs the choice's bar action on the chosen threads still known; the choice is cleared once something was done. */
  const actOnChoice = (action: (ids: string[]) => Promise<unknown[]>) => {
    setChoiceBusy(true);
    void action(choice.ids.filter((id) => state.threads[id]))
      .then((done) => done.length && setChoice(NO_CHOICE))
      .catch(notice)
      .finally(() => setChoiceBusy(false));
  };
  /** Ctrl/Cmd- or Shift-click on a sidebar row chooses it (selection.ts): true when the click did that rather than open the thread. */
  const chooseRow = (event: { ctrlKey: boolean; metaKey: boolean; shiftKey: boolean; currentTarget: Element; preventDefault: () => void }): boolean => {
    if (!event.ctrlKey && !event.metaKey && !event.shiftKey) return false;
    const rows = [...document.querySelectorAll<HTMLElement>(".sidebar .thread-row[data-thread-id]")];
    const row = event.currentTarget.closest<HTMLElement>(".thread-row");
    const order = rows.map((entry) => entry.dataset.threadId ?? "");
    const next = clicked(present(choice, (id) => Boolean(state.threads[id])), order, row ? rows.indexOf(row) : -1, event, state.selected);
    if (!next) return false;
    event.preventDefault();
    setChoice(next);
    return true;
  };


  /** The agent's settings, read and written through the server (Settings › Memories). */
  const readConfig = useCallback(async () => ((await client.request("config/read", {})) as { config: Record<string, unknown> }).config, [client]);
  const writeConfig = useCallback(async (keyPath: string, value: unknown) => {
    await client.request("config/value/write", { keyPath, value: value as never, mergeStrategy: "upsert" });
  }, [client]);

  const memoryStatus = useCallback(async () => (await client.request("memory/status", {})) as { v2ConsolidatedThreads: number; v2Ready: boolean }, [client]);
  const resetMemories = useCallback(async () => {
    await client.request("memory/reset", undefined);
  }, [client]);

  /** Settings › Archived threads. */
  const listArchived = useCallback(async (): Promise<Thread[]> => {
    const threads = new Map<string, Thread>();
    const seen = new Set<string>();
    await readThreadPages(async (cursor) => {
      if (cursor !== null) {
        if (seen.has(cursor)) return { data: [], nextCursor: null };
        seen.add(cursor);
      }
      return (await client.request("thread/list", { archived: true, limit: 200, ...(cursor === null ? {} : { cursor }) })) as { data: Thread[]; nextCursor: string | null };
    }, (page) => {
      for (const thread of page) threads.set(thread.id, thread);
    }, Infinity);
    return [...threads.values()];
  }, [client]);
  const unarchiveThread = useCallback(async (threadId: string) => {
    const answer = (await client.request("thread/unarchive", { threadId })) as { thread?: Thread };
    if (answer.thread) dispatch({ type: "threads", list: [answer.thread] });
  }, [client]);

  // Settings › Appearance: the theme (theme.ts), then the colour and font tokens over the theme shown.
  useEffect(() => theme()?.setChoice(prefs.theme), [prefs.theme]);
  const shownTheme = useShownTheme();
  /** Dark is one click away from the Light default (owner answer 16): the avatar menu, or the header button without an account. */
  const toggleTheme = () => updatePrefsRef.current({ theme: shownTheme === "dark" ? "light" : "dark" });
  useEffect(() => {
    const root = document.documentElement;
    const chosen = appearanceFor(prefs.appearance, shownTheme);
    root.style.removeProperty("--dialog-text");
    if (chosen.text) {
      root.style.removeProperty("--text");
      const palette = getComputedStyle(root);
      const text = chosen.text.length === 4 ? chosen.text.replace(/[0-9a-f]/gi, (digit) => digit + digit) : chosen.text;
      const fallsBelowMinimum = ["--raised", "--panel", "--code-bg"].some((surface) =>
        textContrast(text, palette.getPropertyValue(surface).trim()) < minimumTextContrast);
      if (fallsBelowMinimum) root.style.setProperty("--dialog-text", palette.getPropertyValue("--text").trim());
    }
    for (const [key, token] of Object.entries(APPEARANCE_TOKENS)) {
      const value = chosen[key as keyof typeof chosen];
      if (value) root.style.setProperty(token, value);
      else root.style.removeProperty(token);
    }
  }, [prefs.appearance, shownTheme]);

  // The user's shortcuts (applied as the page renders, so a handler never sees stale keys), the text
  // size and back/forward follow the window's state.
  setOverrides(prefs.keyOverrides);
  useEffect(() => {
    const root = document.getElementById("root");
    if (root) root.style.zoom = prefs.fontScale === 1 ? "" : String(prefs.fontScale);
  }, [prefs.fontScale]);
  useEffect(() => {
    if (travelling.current) {
      travelling.current = false;
      return;
    }
    setPlaceTick((tick) => tick + 1);
    places.visit({ view, thread: state.selected, space: scheduledOpen ? "scheduled" : extensions === "explore" ? "explore" : extensions !== null ? "customize" : activityOpen ? "activity" : null });
  }, [view, state.selected, places, scheduledOpen, extensions, activityOpen]);

  /** Back or forward: the view and the thread the window showed. */
  const travel = (place: Place | null) => {
    if (!place) return;
    const front = destination.asks();
    travelling.current = true;
    setScheduledOpen(place.space === "scheduled");
    setExtensions(place.space === "explore" ? "explore" : place.space === "customize" ? "skills" : null);
    setActivityOpen(place.space === "activity");
    putView(front, place.view);
    if (typeof window !== "undefined") window.history.replaceState(null, "", place.view === "work" ? "#work" : "#");
    if (place.thread && state.threads[place.thread]) void openThread(place.thread, front);
    else select(front, null);
  };
  useEffect(() => {
    const onMouse = (event: MouseEvent) => {
      if (event.button === 3) travel(places.back());
      else if (event.button === 4) travel(places.forward());
    };
    window.addEventListener("mouseup", onMouse);
    return () => window.removeEventListener("mouseup", onMouse);
  });

  const undoAction = async (redo: boolean) => {
    try {
      const label = redo ? await undoStack.redo() : await undoStack.undo();
      if (label) dispatch({ type: "notice", message: `${redo ? "Redone" : "Undone"}: ${label.toLowerCase()}.` });
    } catch (error) {
      notice(error);
    }
  };

  /** Ctrl+W: the frontmost surface beside the thread closes (never the window); Ctrl+Shift+T opens it again. */
  const closeSurface = () => {
    // Only what this view shows: in Ask a file of the question, never one of Work's tabs behind it.
    const front = paneActive;
    if (front) {
      closeTabKey(front.key);
      closedSurfaces.close(surfaceOf(front));
    } else if (view === "work" && prefsRef.current.bottomPanel) {
      updatePrefs({ bottomPanel: false });
      closedSurfaces.close("bottomPanel");
    }
  };
  const reopenSurface = () => {
    const surface = closedSurfaces.reopen();
    if (surface === "review") openReview();
    else if (surface === "bottomPanel") updatePrefs({ bottomPanel: true });
    else if (surface?.startsWith("file:")) openFile(surface.slice(5));
    else if (surface?.startsWith("preview:")) openPreview(surface.slice(8));
    else if (surface === "prs") openPullRequests();
  };

  const openFolderDialog = async () => {
    // A link followed or a chat opened while the picker is open is the newer choice; a picker that is closed again was none (#3874).
    const front = destination.watch();
    try {
      const folder = await bridge.chooseFolder();
      if (!folder) return;
      showView(front, "work");
      newChatIn(front, folder);
    } catch (error) {
      notice(error);
    }
  };

  const chooseWelcome = (choice: WelcomeChoice) => {
    setWelcome(false);
    updatePrefs({ welcomed: true });
    if (choice === "folder") void openFolderDialog();
    else if (choice === "chat") void standaloneThread();
    else if (choice === "import") { setSettingsPage("import"); setSettingsOpen(true); }
    else if (choice === "ask") {
      showView(destination.asks(), "ask");
    }
    if (choice === "ask" || choice === "later") {
      requestAnimationFrame(() => {
        const composer = document.querySelector<HTMLTextAreaElement>(".composer:not([inert]) textarea:not(:disabled):not(.queued-edit)");
        (composer ?? document.querySelector<HTMLButtonElement>(".rail .rail-button"))?.focus();
      });
    }
  };

  const closePathMenu = useCallback(() => setPathMenu(null), []);
  const pathAction = async (action: PathAction, file: string) => {
    try {
      if (action === "copy") {
        if (await copyText(file)) dispatch({ type: "notice", message: "Copied the path." });
      } else if (action === "attach") {
        const mention = `@${composeRoot ? mentionPath(composeRoot, file) : file}`;
        setDraft((text) => `${text}${text && !/\s$/.test(text) ? " " : ""}${mention} `);
      } else if (action === "editor") {
        const slash = Math.max(file.lastIndexOf("/"), file.lastIndexOf("\\"));
        await bridge.openInEditor(parentOf(file), file.slice(slash + 1), null, prefs.editor);
      } else {
        await bridge.revealFile(file);
      }
    } catch (error) {
      notice(error);
    }
  };

  /** What the shortcuts and the command menu run, by keymap action. */
  const everyCommand: Record<string, () => void> = {
    commandMenu: () => setMenuOpen((open) => (open ? false : "all")),
    settings: () => { setSettingsPage("general"); setSettingsOpen((open) => !open); },
    shortcuts: () => { setSettingsPage("shortcuts"); setSettingsOpen(true); },
    openFolder: () => void openFolderDialog(),
    back: () => travel(places.back()),
    forward: () => travel(places.forward()),
    fontBigger: () => updatePrefs({ fontScale: nextScale(prefsRef.current.fontScale, 1) }),
    fontSmaller: () => updatePrefs({ fontScale: nextScale(prefsRef.current.fontScale, -1) }),
    fontReset: () => updatePrefs({ fontScale: 1 }),
    toggleSidebar: () => updatePrefs({ sidebarHidden: !prefsRef.current.sidebarHidden }),
    // New Window (§13): another window on this one's view, on the same app-server; the app only.
    newWindow: () => { if (bridge.windows.available()) bridge.windows.open(view).catch(notice); },
    undoAction: () => void undoAction(false),
    redoAction: () => void undoAction(true),
    closeTab: closeSurface,
    reopenTab: reopenSurface,
    closeOtherTabs: () => {
      // The tab in front stays; the others close (and reopen one by one with Ctrl+Shift+T).
      // Only among the tabs this view shows; the other view's stay as they are.
      const keep = paneActive;
      const closing = paneTabs.filter((tab) => tab !== keep);
      for (const tab of closing) closedSurfaces.close(surfaceOf(tab));
      setTabs((list) => list.filter((tab) => !closing.includes(tab)));
      if (view !== "work") return;
      if (prefsRef.current.bottomPanel) closedSurfaces.close("bottomPanel");
      updatePrefs({ bottomPanel: false });
    },
    activityView: () => setActivitySide((open) => !open),
    togglePet: () => {
      if (HOST !== "electron") return notice("The pet is the desktop app's.");
      updatePrefs({ petShown: !prefsRef.current.petShown });
    },
    previewOpen: () => {
      if (!bridge.preview.available()) return notice("The preview tab is the desktop app's: open the page in your browser.");
      openPreview("");
    },
    toggleBrowser: () => {
      // Codex's Ctrl+Shift+B: show the browser panel, or hide it when a page is already open (the desktop app's).
      if (paneTabs.some((tab) => tab.kind === "preview")) {
        setTabs((list) => list.filter((tab) => tab.kind !== "preview"));
        return;
      }
      if (!bridge.preview.available()) return notice("The preview tab is the desktop app's: open the page in your browser.");
      openPreview("");
    },
    focusMainChat: () => document.querySelector<HTMLTextAreaElement>(".composer textarea:not(.queued-edit)")?.focus(),
    searchFiles: () => {
      if (!composeRoot) return notice(view === "ask" ? "Search files looks in a question's folder: open a question first." : "Search files looks in a chat's folder: open a chat in Work, or name a project folder.");
      setFileSearch((open) => (open === null ? "" : null));
    },
    fileTree: () => {
      // In Ask, the question's own folder (DESKTOP_PARITY_CLAUDE §4.1); with no question shown, Work's tree.
      if (view === "ask" && askFolder) {
        if (prefsRef.current.layout === "chat") updatePrefs({ layout: "split" });
        setAskTree((shown) => !shown || prefsRef.current.layout === "chat");
        return;
      }
      if (view !== "work") showView(destination.asks(), "work");
      if (prefsRef.current.layout === "chat") updatePrefs({ layout: "split" });
      setTreeShown((shown) => !shown || prefsRef.current.layout === "chat");
    },
    fullScreen: () => void bridge.toggleFullScreen().catch(notice),
    quit: () => void bridge.quitApp(),
    viewAsk: () => showView(destination.asks(), "ask"),
    viewWork: () => showView(destination.asks(), "work"),
    modelPicker: () => setPicker((open) => (open === "closed" ? "open" : "closed")),
    recentModels: () => setPicker("recent"),
    reviewTab: () => toggleReviewRef.current(),
    cycleLayout: () => {
      if (!reviewOpen) setReviewOpen(true);
      const order = ["split", "tabs", "chat"] as const;
      updatePrefs({ layout: order[(order.indexOf(prefsRef.current.layout) + 1) % order.length] });
    },
    fullView: () => {
      if (!reviewOpen) setReviewOpen(true);
      updatePrefs({ layout: prefsRef.current.layout === "tabs" ? "split" : "tabs" });
    },
    chatTabsToggle: () => {
      if (!reviewOpen) setReviewOpen(true);
      updatePrefs({ layout: prefsRef.current.layout === "tabs" ? "chat" : "tabs" });
    },
    bottomPanel: () => updatePrefs({ bottomPanel: !prefsRef.current.bottomPanel }),
  };
  /** The same behind the account gate's one rule (#4314), whoever runs them; a pop-out, which draws no dialog, says why. */
  const commands: Record<string, () => void> = Object.fromEntries(Object.entries(everyCommand).map(([id, run]) =>
    [id, () => {
      const refused = refusal.current();
      return refused && !GATE_COMMANDS.has(id) ? notice(refused) : run();
    }]));

  /** The command menu's entries: the commands above, the threads, the project folders, the settings pages. */
  const menuEntries = (): MenuEntry[] => {
    const entries: MenuEntry[] = effectiveKeymap().filter((action) => commands[action.id] && action.id !== "commandMenu")
      .map((action) => {
        const words = commandText(action, language.locale);
        return { id: action.id, kind: "command", label: words.label, detail: words.group, shortcut: action.keys[0] ?? null };
      });
    for (const entry of Object.values(state.threads)) {
      const thread = entry.thread;
      if (thread.ephemeral || thread.parentThreadId) continue;
      entries.push({ id: thread.id, kind: "thread", label: thread.name || thread.preview || desktopText("unnamedChat"), detail: isAskThread(thread, askRoot) ? "Ask" : thread.cwd, shortcut: null });
    }
    for (const project of projects(state, askRoot, (thread) => projectFolder(thread, links))) {
      entries.push({ id: project.cwd, kind: "project", label: project.cwd.split(/[\\/]/).filter(Boolean).pop() ?? project.cwd, detail: project.cwd, shortcut: null });
    }
    // Every Settings page is in the palette (R17).
    for (const { pages } of settingsNavigation("", bridge.git.available(), language.locale, reviewSettings, Boolean(webProfile))) {
      for (const page of pages) entries.push({ id: page.id, kind: "settings", label: page.label, detail: desktopText("settings"), shortcut: page.id === "general" ? shortcutLabel("settings") : page.id === "shortcuts" ? shortcutLabel("shortcuts") : null });
    }
    return entries;
  };

  const runEntry = (entry: MenuEntry) => {
    if (entry.kind === "command") return commands[entry.id]?.();
    const refused = refusal.current();
    if (refused) return notice(refused);
    if (entry.kind === "thread") {
      const thread = state.threads[entry.id]?.thread;
      const front = destination.asks();
      if (thread) putView(front, isAskThread(thread, askRoot) ? "ask" : "work");
      return void openThread(entry.id, front);
    }
    if (entry.kind === "project") {
      const front = destination.asks();
      showView(front, "work");
      return newChatIn(front, entry.id);
    }
    setSettingsPage(entry.id as SettingsPage);
    setSettingsOpen(true);
  };

  // Threads (item 3): pins, sections, unread, the sidebar's order, links, pop-outs, side chats.
  const pin = (threadId: string) => {
    const before = prefsRef.current.pinnedThreads;
    const after = toggled(before, threadId);
    updatePrefs({ pinnedThreads: after });
    undoStack.push({ label: before.includes(threadId) ? "Unpin" : "Pin", undo: () => updatePrefsRef.current({ pinnedThreads: before }), redo: () => updatePrefsRef.current({ pinnedThreads: after }) });
  };
  const pinProject = (cwd: string) => updatePrefs({ pinnedProjects: toggled(prefsRef.current.pinnedProjects, cwd) });
  const markUnread = (threadId: string) => {
    if (!prefsRef.current.unreadThreads.includes(threadId)) updatePrefs({ unreadThreads: [...prefsRef.current.unreadThreads, threadId] });
    if (state.selected === threadId) select(destination.asks(), null);
  };
  /** Moves a thread into a section, a new one (named in the sidebar first), or out of its section. */
  const toSection = (threadId: string, sectionId: string | "new" | null, name?: string) => {
    if (sectionId === "new" && !name) return setNaming({ thread: threadId, name: "" });
    let sections: Section[] = prefsRef.current.sections;
    let target = sectionId;
    if (sectionId === "new" && name) {
      const id = `s${Date.now().toString(36)}`;
      sections = [...sections, { id, name: name.slice(0, 60), threads: [] }];
      target = id;
    }
    updatePrefs({ sections: moveToSection(sections, threadId, target).filter((section) => section.threads.length > 0) });
  };
  const copyLink = (threadId: string) => void copyText(threadLink(threadId)).then((done) => done && dispatch({ type: "notice", message: "Copied a link to the chat." }));

  /** A saved recap (the thread's menu; Ctrl+Alt+S's before DESKTOP §16 B37): a copy of the thread asked for a short recap, beside the running one, never interrupting it. */
  const savedRecap = async (source: Thread) => {
    // The app shows it in a window of its own, which leaves this one as it is.
    const front = bridge.host() === "electron" ? destination.watch() : destination.asks();
    try {
      const thread = await forkThread(client, source.id, servedModel);
      await client.request("thread/name/set", { threadId: thread.id, name: `Recap: ${source.name || source.preview || "thread"}`.slice(0, 120) });
      await client.request("turn/start", { threadId: thread.id, input: [{ type: "text", text: "In a few lines: where does this work stand, what was done, and what is left? Do not change anything.", text_elements: [] }] });
      if (bridge.host() === "electron") await bridge.popOut(thread.id);
      else await openThread(thread.id, front);
    } catch (error) {
      notice(error);
    }
  };

  // The side chat beside the thread (Ctrl+Alt+S, `/side`; DESKTOP §16 B37, sidechatstate.ts): an unkept
  // thread, its first message carrying the thread's recap. Closed (or the thread left), it is gone:
  // its turn stopped and the server let go of it; it had no folder of its own to delete.
  const [side, setSide] = useState<{ id: string; parent: Thread; title: string; recap: string[]; asked: boolean; keeping: boolean } | null>(null);
  const sideRef = useRef(side);
  const sideStarting = useRef(false);
  sideRef.current = side;
  const closeSide = async () => {
    const open = sideRef.current;
    if (!open) return;
    sideRef.current = null;
    setSide(null);
    const active = stateRef.current.threads[open.id]?.activeTurnId;
    if (active) await client.interruptTurn(open.id, active).catch(() => {});
    await client.request("thread/unsubscribe", { threadId: open.id }).catch(() => {});
    dispatch({ type: "archived", threadId: open.id });
  };
  /** The account was read. When it is another one, or none, nothing of the one before is in front any more; for another account it is thrown away. */
  accountIsRef.current = (key) => {
    const before = keeping.now;
    keeping.read(key);
    showKept(keeping.sure);
    takeReturnedRef.current();
    if (keeping.now === before) return;
    setTenure(keeping.now);
    if (dropGone()) notice(ACCOUNT_CHANGED);
    // What no chat keeps ends here: an incognito question is deleted as when it is left, and so is the side chat.
    if (incognitoRef.current) select(destination.asks(), null);
    void closeSide();
  };
  useEffect(() => {
    if (sideRef.current && sideRef.current.parent.id !== state.selected) void closeSide();
  }, [state.selected]); // eslint-disable-line react-hooks/exhaustive-deps
  const sideChat = async () => {
    if (!selected) return;
    if (sideRef.current) return document.querySelector<HTMLTextAreaElement>(".side-chat textarea")?.focus();
    if (selected.thread.ephemeral) return notice("An incognito question has no side chat.");
    if (sideStarting.current) return;
    sideStarting.current = true;
    const parent = selected.thread;
    const of = keeping.now;
    try {
      const started = await client.request("thread/start", sideChatParams(parent, servedModel) as unknown as ParamsOf<"thread/start">);
      await keeping.settled();
      // A late side chat belongs to the selected chat and account that asked for it.
      if (stateRef.current.selected !== parent.id || keeping.whose(of, parent.id) !== "here") {
        return void client.request("thread/unsubscribe", { threadId: started.thread.id }).catch(() => {});
      }
      // In the window's state, so its turns stream into the pane, but never the thread in front.
      dispatch({ type: "notification", notification: { method: "thread/started", params: { thread: started.thread } } as ServerNotification });
      setSide({ id: started.thread.id, parent, title: parent.name || parent.preview || "thread", recap: threadContext(selected), asked: false, keeping: false });
    } catch (error) {
      notice(error);
    } finally {
      sideStarting.current = false;
    }
  };
  /** The side chat's own queue: it belongs to its pane, in one window, and ends with it. The last one is told first, as each puts its words before the others'. */
  const [sideSends] = useState(() => new SendQueue<(sent: boolean) => void>((refused) => refused.reverse().forEach(({ message: tell }) => tell(false))));
  /** Says whether the message was sent: the pane puts one that was not back into its box. */
  const sendSide = (text: string): Promise<boolean> => new Promise((tell) => {
    const id = sideRef.current?.id;
    if (!id) return tell(false);
    const of = keeping.now;
    void sideSends.send(id, tell, async () => {
      if (!await sendSideNow(id, of, text)) throw SAID;
      tell(true);
    });
  });
  const sendSideNow = async (id: string, of: number, text: string): Promise<boolean> => {
    const open = sideRef.current;
    if (open?.id !== id) return false;
    const words = open.asked ? text : firstMessage(text, open.title, open.recap);
    setSide({ ...open, asked: true });
    sideRef.current = { ...open, asked: true };
    try {
      await stillTheirs(of);
      const newest = newestTurn.current.get(id);
      await sendMessage(client, { threadId: open.id, activeTurnId: stateRef.current.threads[id]?.activeTurnId ?? (newest && !newest.spoken ? newest.id : null), input: turnInput(words, []), followUp: prefs.followUp,
        onStarted: (turn) => { if (turn.status === "inProgress" && newestTurn.current.get(id)?.id !== turn.id) newestTurn.current.set(id, { id: turn.id, spoken: false }); } });
      return true;
    } catch (error) {
      // Not sent: the next try is the first message again, with the title and recap.
      if (sideRef.current?.id === id) sideRef.current = { ...sideRef.current, asked: open.asked };
      setSide((now) => (now && now.id === open.id ? { ...now, asked: open.asked } : now));
      notice(error);
      return false;
    }
  };
  /** Keep as a thread: a saved thread where the first one is (a new question for an Ask one), its first message what the side chat said. */
  const keepSide = async () => {
    const open = sideRef.current;
    if (!open || open.keeping) return;
    const messages = sideMessages(stateRef.current.threads[open.id] ?? null, false);
    if (!messages.length) return notice("Nothing to keep yet: say something in the side chat first.");
    setSide({ ...open, keeping: true });
    const front = destination.asks();
    const of = keeping.now;
    try {
      const params = isAskThread(open.parent, askRoot)
        ? { model: servedModel, prompt: ASK_PROMPT, ...askToolFields() }
        : { cwd: open.parent.cwd, model: servedModel, permissions: permissionsOf(open.parent.id), ...(open.parent.projectId ? { projectId: open.parent.projectId } : {}), ...windowToolFields(), ...(await commandReviewFields()) };
      await stillTheirs(of);
      const started = await client.request("thread/start", params as unknown as ParamsOf<"thread/start">);
      await client.request("thread/name/set", { threadId: started.thread.id, name: keptName(open.title) });
      await stillTheirs(of);
      await client.request("turn/start", { threadId: started.thread.id, input: turnInput(keptMessage(open.title, messages), []) });
      await closeSide();
      showOpened({ ...started.thread, name: keptName(open.title) }, front);
    } catch (error) {
      setSide((current) => (current ? { ...current, keeping: false } : current));
      notice(error);
    }
  };

  /** A thread with no project (Ctrl+Alt+O): it works in the home folder. */
  const standaloneThread = async () => {
    const front = destination.asks();
    showView(front, "work");
    newThread(front);
    const claim = destination.begin(front, "The home folder is still being looked up. Your message is kept: send it again in a moment.");
    try {
      claim.resolve({ folder: await bridge.homeFolder() });
    } catch (error) {
      const why = `The home folder could not be found: ${reason(error)}.`;
      if (claim.fail(why)) notice(why);
    }
  };

  /** What a `ragon://` link names (DESKTOP_PARITY §2.20). */
  const linkRef = useRef<(target: bridge.LinkTarget, front: Front) => void>(() => {});
  const openAutomationRun = (run: AutomationRun, automation: AutomationView | null, front: Front) => {
    if (!front.holds()) return;
    setScheduledOpen(false);
    setAutomationRun({ run, automation });
    showView(front, "work");
    if (run.thread_id) void openThread(run.thread_id, front);
  };
  /** `front` is from when the link was followed, or from when the window it was opened for began to connect. */
  linkRef.current = (target, front) => whenSignedIn.current(() => followLink(target, front), () => {
    if (target.page === "ask" && target.prompt) {
      const prompt = target.prompt;
      putView(front, "ask");
      select(front, null);
      setDraftFor(keyOf("ask", null), (draft) => draft || prompt);
    }
  });
  const followLink = (target: bridge.LinkTarget, front: Front): void => {
    if (target.thread) {
      const known = state.threads[target.thread]?.thread;
      if (known) putView(front, isAskThread(known, askRoot) ? "ask" : "work");
      void openThread(target.thread, front);
      return;
    }
    if (target.page === "pets") {
      setSettingsPage("pets");
      return setSettingsOpen(true);
    }
    // The pet's quick question and `ragon://ask`: a new Ask question with the text in the composer;
    // Quick Entry's (`send`): the question asked at once (DESKTOP_PARITY_CLAUDE §4.2).
    if (target.page === "ask") {
      showView(front, "ask");
      if (target.prompt && target.send) void askNow(target.prompt, front);
      // The new question's own draft: `setDraft` would still write the one shown before `showView`.
      else if (target.prompt) {
        setOpened(null);
        fromLink("ask", target.prompt);
      }
      return;
    }
    if (target.page === "settings") {
      const page = settingsPageOf(target.settingsPage, reviewSettings) ?? "general";
      changeSettingsPage(page);
      setConnection(target.connection);
      return setSettingsOpen(true);
    }
    if (target.page === "skills") return setExtensions("skills");
    if (target.page === "night") {
      const asked = target.automationRun;
      if (asked === undefined) return setScheduledOpen(true);
      if (!front.take()) return;
      void readUserConfig().catch(() => null).then(async (config) => {
        if (scheduledViewOn(config, HOST)) {
          const [ran, listed] = asked === null ? [null, null] : await Promise.all([bridge.automations.runs().catch(() => null), bridge.automations.list().catch(() => null)]);
          const run = ran?.runs.find((entry) => entry.run_id === asked);
          if (run && !run.read) bridge.automations.mark(run.run_id, "read", true).catch(() => {});
          // The user went on to something else while the runs were read: it stays in front.
          if (!front.holds()) return;
          if (run?.thread_id) return openAutomationRun({ ...run, read: true }, listed?.automations.find((entry) => entry.id === run.automation_id) ?? null, front);
          setAutomationAsked({ run: asked });
        }
        if (front.holds()) setScheduledOpen(true);
      });
      return;
    }
    if (target.page === "plugins") {
      setPluginFocus(target.plugin ?? null);
      return setExtensions("plugins");
    }
    showView(front, "work");
    if (target.prompt) {
      setOpened(null);
      fromLink("work", target.prompt);
    }
    // A link's folder only when it is an absolute folder that exists; a remote names the open project it belongs to. Either one is
    // where the next chat starts, not a named project that was chosen. Until it is found nothing is sent from the new chat, and
    // when it is not, a place has to be chosen first. A folder, project or link chosen meanwhile wins over the answer (#3874).
    const { cwd: asked, origin: wanted } = target;
    if (!asked && !wanted) {
      if (target.prompt) {
        linkPrompt.current = target.prompt;
        // This prompt names no folder: it does not wait for, or move to, the one an earlier link named.
        destination.withoutLink(front);
      }
      return;
    }
    if (!target.prompt) {
      // The prompt of an earlier link was for that link's folder; words the user wrote or changed stay.
      const earlier = linkPrompt.current;
      setDraftFor(keyOf("work", null), (current) => (current === earlier ? "" : current));
    }
    linkPrompt.current = target.prompt ?? null;
    const claim = destination.begin(front, `The folder the link names is still being looked up: ${asked ?? wanted}. Your message is kept: send it again in a moment.`, {}, true);
    const startIn = (folder: string) => void claim.resolve({ folder });
    const notFound = (why: string) => {
      if (claim.fail(why)) notice(destination.current.held);
    };
    void (async () => {
      if (asked) {
        const exists = /^(\/|[A-Za-z]:[\\/])/.test(asked) && await bridge.folderExists(asked).catch(() => false);
        return exists ? startIn(asked) : notFound(`The folder the link names is not there: ${asked}.`);
      }
      const folders = bridge.git.available() ? projects(state, askRoot, (thread) => projectFolder(thread, links)).map((group) => group.cwd) : [];
      for (const folder of folders) {
        const remote = await bridge.originOf(folder).catch(() => null);
        if (remote && sameRemote(remote, wanted!)) return startIn(folder);
      }
      notFound(`No open project has the remote ${wanted}.`);
    })();
  };
  openTargetRef.current = (target) => {
    const front = destination.watch();
    whenSignedIn.current(() => bridge.applyOpenTarget(target, {
      openRepos: (repo) => openRepos(front, repo),
      openWorkThread: (threadId) => {
        showView(front, "work");
        void openThread(threadId, front);
      },
      setApprovalRequested,
    }));
  };

  // The sidebar's order, which Ctrl+Tab and Ctrl+1–9 walk.
  const sidebarThreads = (): Thread[] => {
    const all = Object.values(state.threads).map((entry) => entry.thread).filter((thread) => !thread.ephemeral && !thread.parentThreadId);
    const mine = all.filter((thread) => isAskThread(thread, askRoot) === (view === "ask"));
    const pinned = prefs.pinnedThreads.map((id) => mine.find((thread) => thread.id === id)).filter((thread): thread is Thread => Boolean(thread));
    const sectioned = new Set(prefs.sections.flatMap((section) => section.threads));
    const rest = view === "ask"
      ? askThreads(mine, askRoot)
      : [
        ...prefs.sections.flatMap((section) => section.threads.map((id) => mine.find((thread) => thread.id === id)).filter((thread): thread is Thread => Boolean(thread))),
        ...pinnedFirst(projects(state, askRoot, (thread) => projectFolder(thread, links)), prefs.pinnedProjects, (project) => project.cwd).flatMap((project) => project.threads.filter((thread) => !sectioned.has(thread.id))),
      ];
    return [...pinned, ...rest.filter((thread) => !prefs.pinnedThreads.includes(thread.id))];
  };
  const goTo = (threadId: string | null) => {
    if (threadId) void openThread(threadId, destination.asks());
  };

  const threadCommands: Record<string, () => void> = {
    newChat: () => {
      if (view === "ask") return newQuestion(destination.asks());
      select(destination.asks(), null);
      void followEditor().catch(notice);
    },
    standaloneChat: () => void standaloneThread(),
    quickChat: () => { const front = destination.asks(); showView(front, "ask"); newQuestion(front); },
    // File > New Temporary Chat (Codex's Ctrl+Shift+N): an Ask question that is never saved, where the app can keep one so.
    temporaryChat: () => { const front = destination.asks(); showView(front, "ask"); newQuestion(front); setOpened(null); if (bridge.incognito.available()) { incognitoSwitches.current++; setIncognitoNext(true); } },
    // The last fenced block of an answer on screen, copied as plain text: command output is a `pre` too.
    copyLastCodeBlock: () => {
      const blocks = document.querySelectorAll<HTMLElement>(".thread-pane .turns .item.agent .markdown pre");
      const text = blocks.length ? (blocks[blocks.length - 1].innerText ?? "") : "";
      if (text) void copyText(text.replace(/\n$/, "")).then((copied) => notice(desktopText(copied ? "codeBlockCopied" : "copyFailed")));
    },
    archiveChat: () => { if (selected) void archive(selected.thread.id); },
    markUnread: () => { if (selected) markUnread(selected.thread.id); },
    pinChat: () => { if (selected) pin(selected.thread.id); },
    renameChat: () => { if (selected) setRenaming({ id: selected.thread.id, name: renameStart(selected.thread) }); },
    sideChat: () => void sideChat(),
    searchChats: () => setSearchOpen(true),
    findInChat: () => { setFindOpen(true); requestAnimationFrame(() => document.querySelector<HTMLInputElement>(".find-bar input")?.select()); },
    findNext: () => setFindAt((at) => (findCount ? (at + 1) % findCount : 0)),
    findPrevious: () => setFindAt((at) => (findCount ? (at - 1 + findCount) % findCount : 0)),
    previousChat: () => goTo(stepThread(sidebarThreads().map((thread) => thread.id), state.selected, -1)),
    nextChat: () => goTo(stepThread(sidebarThreads().map((thread) => thread.id), state.selected, 1)),
    nextAttention: () => goTo(nextAttention(sidebarThreads().map((thread) => thread.id), state.selected, new Set(state.requests.map((request) => request.threadId).filter((id): id is string => Boolean(id))), new Set(prefs.unreadThreads))),
    clearUnread: () => updatePrefs({ unreadThreads: [] }),
    projectPicker: () => setMenuOpen("projects"),
    copyDeepLink: () => { if (selected) copyLink(selected.thread.id); },
    copyConversationPath: () => { if (selected?.thread.path) void copyText(selected.thread.path); },
    copyWorkingDirectory: () => { const folder = workFolder ?? selected?.thread.cwd; if (folder) void copyText(folder); },
  };
  for (let n = 1; n <= 9; n++) threadCommands[`focusTab${n}`] = () => { const tab = paneTabs[n - 1]; if (tab) setActiveTab(tab.key); };
  for (let n = 1; n <= 9; n++) threadCommands[`goToChat${n}`] = () => goTo(sidebarThreads()[n - 1]?.id ?? null);
  for (let n = 1; n <= 6; n++) threadCommands[`recentChat${n}`] = () => goTo(recentThreads(Object.values(state.threads).map((entry) => entry.thread).filter((thread) => !thread.ephemeral && !thread.parentThreadId))[n - 1]?.id ?? null);
  Object.assign(commands, threadCommands);

  // Find in the shown thread: the matches are marked as the query or the turns change.
  useEffect(() => {
    const root = document.querySelector(".turns");
    if (!findOpen || !root) {
      mark([], 0);
      setFindCount(0);
      return;
    }
    const ranges = findRanges(root, findQuery);
    setFindCount(ranges.length);
    mark(ranges, ranges.length ? Math.min(findAt, ranges.length - 1) : 0);
  }, [findOpen, findQuery, findAt, selected?.turns, state.selected]);
  useEffect(() => setFindAt(0), [findQuery, state.selected]);

  // Where the shown thread's work is now (its worktree, or the local checkout after a hand-off), and
  // the project its environments are read from.
  const selectedLink = selected ? links[selected.thread.id] : undefined;
  const workFolder = selected ? (turnCwd(selectedLink) ?? selected.thread.cwd) : (newCwd || null);
  const envProject = view !== "work" ? null : selected ? (selectedLink?.sourceCwd ?? selected.thread.cwd) : (newCwd || null);
  setActiveChatRepoCwd(HOST === "web" && view === "work" ? workFolder : null);
  const selectedChatRepoThread = HOST === "web" && view === "work" ? checkoutThreadForCwd(workFolder) : null;
  const [remoteHandoff, setRemoteHandoff] = useState(false);
  const [handoffBusy, setHandoffBusy] = useState(false);
  /** What the main process tells of the handoffs a quit cut off: here and there until each is dismissed (tracker #2178). */
  const [cutOffHandoffs, setCutOffHandoffs] = useState<bridge.CutOffHandoff[]>([]);
  useEffect(() => {
    if (state.server !== "ready" || HOST !== "electron") return;
    let active = true;
    const dismissed = new Set<string>();
    const receive = (event: MessageEvent) => {
      if (event.origin !== "ragon-desktop" || event.data?.channel !== "handoff/dismissed") return;
      const id: unknown = event.data.payload;
      if (typeof id !== "string") return;
      dismissed.add(id);
      setCutOffHandoffs((known) => known.filter((each) => each.id !== id));
    };
    window.addEventListener("message", receive);
    void bridge.chatHandoff.enabled().then(setRemoteHandoff);
    bridge.chatHandoff.interrupted().then((told) => {
      if (active && told) setCutOffHandoffs(told.filter((each) => !dismissed.has(each.id)));
    }).catch(notice);
    return () => {
      active = false;
      window.removeEventListener("message", receive);
    };
  }, [state.server, notice]);
  const transferChat = async (direction: "send" | "receive") => {
    const refused = refusal.current();
    if (refused) return notice(refused);
    setHandoffBusy(true);
    try {
      if (direction === "send") {
        if (!selected || !workFolder) return;
        const threadId = selected.thread.id;
        const sent = await bridge.chatHandoff.send(threadId, workFolder);
        if (!sent) return;
        if (sent.archived) dispatch({ type: "archived", threadId });
        setGitTick((tick) => tick + 1);
        notice(sent.archived
          ? "Handoff saved. Open the file from Run location on the other computer."
          : "Handoff saved. This computer could not archive the original chat.");
      } else {
        const front = destination.watch();
        const threadId = await bridge.chatHandoff.receive();
        if (threadId) {
          await openThread(threadId, front);
          setGitTick((tick) => tick + 1);
        }
      }
    } catch (error) {
      notice(error);
    } finally {
      setHandoffBusy(false);
    }
  };
  const [chatRepoState, setChatRepoState] = useState<ChatRepoState | null>(null);
  const chatRepoStateFor = useRef<string | null>(null);
  useEffect(() => {
    if (HOST !== "electron" || !bridge.git.available() || !envProject || state.server !== "ready") {
      setEnvs(null);
      return;
    }
    let current = true;
    bridge.localEnvironments(envProject).then((answer) => current && setEnvs({ project: envProject, ...answer })).catch(() => current && setEnvs(null));
    return () => {
      current = false;
    };
  }, [envProject, editingEnv, state.server]);
  const shownEnvs = envs?.project === envProject ? envs : null;
  const environment = shownEnvs?.found[0] ?? null;

  // A new thread's options: its repository's branches and environments.
  const newFolder = view === "work" && !selected ? newCwd : "";
  const newBranches = branchesRead?.folder === newFolder ? branchesRead.branches : null;
  const newEnvs = envsRead?.folder === newFolder ? envsRead.found : [];
  /** Whether both were read for the folder in front, with or without a result; where there are none to read, they are. */
  const optionsRead = HOST !== "electron" || !newFolder || !bridge.git.available() || (branchesRead?.folder === newFolder && envsRead?.folder === newFolder);
  // What was chosen among them goes with the folder: the next one may have a branch or an environment file of the same name.
  const choiceFolder = useRef("");
  useEffect(() => {
    if (!newFolder) return;
    if (choiceFolder.current && choiceFolder.current !== newFolder) setNewChoice((choice) => ({ ...choice, base: null, environment: null }));
    choiceFolder.current = newFolder;
  }, [newFolder]);
  useEffect(() => {
    if (HOST !== "electron" || !newFolder || !bridge.git.available() || state.server !== "ready") {
      setBranchesRead(null);
      setEnvsRead(null);
      return;
    }
    let current = true;
    const timer = setTimeout(() => {
      // Each on its own: a repository that cannot be looked up says nothing about the folder's environments.
      bridge.git.enclosing(newFolder).then(async (place) => {
        if (!current) return;
        const branches = place ? await bridge.worktrees.branches(place.root) : null;
        if (current) setBranchesRead({ folder: newFolder, branches });
      }).catch(() => current && setBranchesRead({ folder: newFolder, branches: null }));
      bridge.localEnvironments(newFolder).then(({ found }) => current && setEnvsRead({ folder: newFolder, found }))
        .catch(() => current && setEnvsRead({ folder: newFolder, found: [] }));
    }, 300);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [newFolder, state.server]);

  const settleStartsRef = useRef(settleStarts);
  settleStartsRef.current = settleStarts;
  useEffect(() => {
    if (startsDue) void settleStartsRef.current();
  }, [startsDue]);

  // A worktree thread whose worktree was removed (archived, cleaned up): offer Restore.
  useEffect(() => {
    setMissingWorktree(null);
    if (HOST !== "electron" || !selected || !selectedLink || selectedLink.location !== "worktree" || !bridge.git.available()) return;
    let current = true;
    bridge.worktrees.list(selectedLink.sourceCwd, wtSettings.root)
      .then(async (listed) => {
        if (!current || listed.some((entry) => entry.root === selectedLink.checkout)) return;
        const roots = listed.map((entry) => entry.root);
        const same = roots.length ? await bridge.sameFolders(selectedLink.checkout, roots) : [];
        if (current && !same.length) setMissingWorktree(selected.thread.id);
      })
      .catch(() => {});
    return () => {
      current = false;
    };
  }, [selected?.thread.id, selectedLink?.checkout, selectedLink?.location, wtSettings.root]);

  /** Brings a removed worktree back from its snapshot (or a fresh one when no work was kept). */
  const restoreLinkedWorktree = async (threadId: string, link: WorktreeLink) => {
    const root = wtSettingsRef.current.root;
    const created = link.snapshot
      ? await bridge.worktrees.restore(link.sourceCwd, link.snapshot, root)
      : await bridge.worktrees.create(link.sourceCwd, null, false, root);
    await bridge.worktrees.bind(created.root, threadId).catch(() => {});
    setLink(threadId, { ...link, checkout: created.root, cwd: carry(link.cwd, link.checkout, created.root), snapshot: null });
    setMissingWorktree((shown) => (shown === threadId ? null : shown));
    if (!link.snapshot) notice("The original worktree revision is unavailable. Restore used the source checkout’s current revision.");
  };

  const restoreWorktree = async () => {
    if (!selected || !selectedLink) return;
    try {
      await restoreLinkedWorktree(selected.thread.id, selectedLink);
    } catch (error) {
      notice(error);
    }
  };

  const handOffBusy = "Stop the other chat in this checkout before handing off.";
  const [checkoutClash, setCheckoutClash] = useState<{ thread: string | null; folder: string; others: string[] } | null>(null);
  const selectedId = selected?.thread.id ?? null;
  // Streaming items do not change which chats need their checkout looked up.
  const workingFolders = JSON.stringify(workingChats(state, selectedId).map(({ thread }) => [thread.id, thread.cwd]));
  useEffect(() => {
    if (view !== "work" || HOST !== "electron" || !workFolder || selectedLink?.location === "worktree") return;
    if (workingFolders === "[]") {
      setCheckoutClash(null);
      return;
    }
    let current = true;
    const root = selectedLink?.source ? Promise.resolve(selectedLink.source) : enclosingRoot(workFolder);
    const read = () => ({ state: stateRef.current, links });
    root.then((source) => source ? busyInCheckouts(read, [source], selectedId, enclosingRoot)
      // Outside a repository a new chat still learns of work in the same folder.
      : selectedId ? [] : busyHere(stateRef.current, links, workFolder, null))
      .then((others) => { if (current) setCheckoutClash({ thread: selectedId, folder: workFolder, others }); })
      .catch(() => { if (current) setCheckoutClash(null); });
    return () => { current = false; };
  }, [view, selectedId, workFolder, selectedLink, workingFolders, links]);

  /** Hand-off (§2.6): the thread and its work move between its worktree and the local checkout. */
  const handOff = async (direction: "toLocal" | "toWorktree") => {
    if (!selected) return;
    const threadId = selected.thread.id;
    if (movingWork.current.has(threadId)) return notice(movePending);
    const sendingIn = (roots: string[]) => [...submittingWork.current].some(({ thread, folder }) =>
      thread === threadId || (folder !== null && roots.some((root) => sameCheckout(checkoutKey(root), checkoutKey(folder)))));
    if (sends.has(threadId) || sendingIn([]) || isWorking(stateRef.current, threadId)) return notice("Stop the turn before handing the chat off.");
    movingWork.current.set(threadId, []);
    let reservation: string | null = null;
    const read = () => ({ state: stateRef.current, links: prefsRef.current.worktreeThreads });
    const requireIdle = async (roots: string[]) => {
      if (isWorking(stateRef.current, threadId) || (await busyInCheckouts(read, roots, threadId, enclosingRoot)).length) {
        throw new Error(handOffBusy);
      }
    };
    const claimRoots = async (roots: string[]) => {
      const keys = new Set(roots.map(checkoutKey));
      if ([...movingWork.current].some(([id, claimed]) => id !== threadId && claimed.some((root) => keys.has(checkoutKey(root))))) {
        throw new Error("This checkout is already being handed off.");
      }
      if (sendingIn(roots)) throw new Error("Stop the turn before handing the chat off.");
      movingWork.current.set(threadId, roots);
      if (HOST === "electron") reservation = await bridge.worktrees.reserve("move", threadId, roots, reservation ?? undefined);
      await requireIdle(roots);
    };
    try {
      const link = prefsRef.current.worktreeThreads[threadId];
      if ((link?.location ?? "local") === (direction === "toLocal" ? "local" : "worktree")) return;
      const source = link?.source ?? await enclosingRoot(selected.thread.cwd);
      const checkout = link && !link.previousRemoved ? link.checkout : null;
      await claimRoots([source, checkout].filter((root): root is string => root !== null));
      const moved = await bridge.worktrees.handOff(direction, checkout, link?.sourceCwd ?? selected.thread.cwd,
        wtSettings.root, threadId, reservation ?? undefined);
      const next = { ...prefsRef.current, worktreeThreads: { ...prefsRef.current.worktreeThreads, [threadId]: moved.link } };
      prefsRef.current = next;
      setPrefs(next);
      setGitTick((tick) => tick + 1);
    } catch (error) {
      const prefix = "Git filter: ";
      notice(error instanceof Error && error.message.startsWith(prefix)
        ? desktopText("handoffFilter").replace("{path}", () => error.message.slice(prefix.length))
        : error);
    } finally {
      movingWork.current.delete(threadId);
      if (reservation) await bridge.worktrees.release(reservation).catch(notice);
    }
  };

  async function removePreviousWorktree(thread: string, link: WorktreeLink) {
    if (movingWork.current.has(thread)) return notice(movePending);
    movingWork.current.set(thread, [link.source, link.checkout]);
    let reservation: string | null = null;
    try {
      reservation = await bridge.worktrees.reserve("move", thread, [link.source, link.checkout]);
      const read = () => ({ state: stateRef.current, links: prefsRef.current.worktreeThreads });
      if (isWorking(stateRef.current, thread) || (await busyInCheckouts(read, [link.source, link.checkout], thread, enclosingRoot)).length) {
        throw Error(handOffBusy);
      }
      const current = (await bridge.readPrefs()).worktreeThreads as Record<string, WorktreeLink>;
      if (current?.[thread]?.location !== "local" || current[thread].checkout !== link.checkout) throw Error(movePending);
      const count = await bridge.worktrees.removalIgnored(link.sourceCwd, link.checkout, wtSettings.root);
      if (count && !window.confirm(desktopText("handoffConfirmIgnored").replace("{count}", String(count)))) return;
      const snapshot = await bridge.worktrees.remove(link.sourceCwd, link.checkout, wtSettings.root, thread, count);
      await setLink(thread, { ...link, previousRemoved: true, snapshot });
    } catch (error) {
      notice(error);
    } finally {
      movingWork.current.delete(thread);
      if (reservation) await bridge.worktrees.release(reservation).catch(notice);
    }
  }

  // The header's git facts for the shown thread: whether its folder is in a repository, and the branch.
  const [headerGit, setHeaderGit] = useState<{ folder: string; root: string | null; branch: string | null; head: string | null } | null>(null);
  const [gitTick, setGitTick] = useState(0);
  useEffect(() => {
    if (!selectedChatRepoThread) {
      setChatRepoState(null);
      chatRepoStateFor.current = null;
      return;
    }
    let current = true;
    // Another checkout: nothing of the last one's state stays on screen while this one's answers.
    if (chatRepoStateFor.current !== selectedChatRepoThread) setChatRepoState(null);
    chatRepoStateFor.current = selectedChatRepoThread;
    chatRepos().state(selectedChatRepoThread)
      .then((next) => { if (current) setChatRepoState(next); })
      .catch(() => { if (current) setChatRepoState(null); });
    return () => {
      current = false;
    };
  }, [selectedChatRepoThread, gitTick, selected?.activeTurnId]);
  useEffect(() => {
    if (!selected || !workFolder || !bridge.git.available() || view !== "work") {
      setHeaderGit(null);
      return;
    }
    let current = true;
    bridge.git.enclosing(workFolder).then(async (place) => {
      const root = place?.root ?? null;
      const status = root ? await bridge.git.status(root) : null;
      if (current) setHeaderGit({ folder: workFolder, root, branch: status?.branch ?? null, head: status?.head ?? null });
    }).catch(() => current && setHeaderGit({ folder: workFolder, root: null, branch: null, head: null }));
    return () => {
      current = false;
    };
  }, [selected?.thread.id, workFolder, view, gitTick, selected?.activeTurnId]);

  const deskRoot = view === "work" && selected ? workFolder : null;
  // A Windows folder whose view was saved under a name in another case: the disk says whether it is the same folder (#2803).
  const [deskNames, setDeskNames] = useState<{ folder: string; same: string[] } | null>(null);
  useEffect(() => {
    if (!deskRoot) return;
    let current = true;
    void sameNames(deskRoot).then((same) => current && setDeskNames((now) => (same.length || now ? { folder: deskRoot, same } : now)));
    return () => {
      current = false;
    };
  }, [deskRoot, prefs.folderViews]);
  const deskSame = deskNames && deskNames.folder === deskRoot ? deskNames.same : [];
  const deskMode = folderViewMode(deskRoot, prefs.folderViews, deskSame);
  const plainWork = deskMode === "files";
  const desk = deskFeatures(userConfig, plainWork, bridge.deskUndo.available() && composerHere);
  const detailsOpen = plainWork && deskDetails === selected?.thread.id;
  const showWorkspaceTabs = tabsShown && (!plainWork || detailsOpen);
  const showDeskWorkspace = plainWork && !showWorkspaceTabs;
  const reviewShown = view === "work" && showWorkspaceTabs && paneActive?.kind === "review"
    && (Boolean(POPOUT) || (!scheduledOpen && extensions === null));
  const openReview = () => {
    if (view !== "work") {
      // A pop-out holds one chat: it does not leave a question for Work.
      if (POPOUT) return;
      showView(destination.asks(), "work");
    }
    setScheduledOpen(false);
    setExtensions(null);
    setScheduledRun(null);
    setPluginFocus(null);
    if (plainWork && selected) setDeskDetails(selected.thread.id);
    if (prefsRef.current.layout === "chat") updatePrefs({ layout: "split" });
    setReviewOpen(true);
  };
  toggleReviewRef.current = () => {
    if (reviewShown) setReviewOpen(false);
    else openReview();
  };

  const createBranch = (name: string) => {
    if (!selectedLink) return;
    bridge.worktrees.branch(selectedLink.checkout, name).then(() => setGitTick((tick) => tick + 1)).catch(notice);
  };

  const openFolder = (where: "editor" | "terminal" | "folder") => {
    if (!workFolder) return;
    const opened = where === "terminal" ? bridge.openTerminal(workFolder) : where === "folder" ? bridge.openFolder(workFolder) : bridge.openEditorAt(workFolder, prefs.editor);
    opened.catch(notice);
  };

  /** Runs an action of the project's environment in the bottom panel, in the folder the thread works in. */
  const runAction = (action: bridge.EnvironmentAction) => {
    if (!workFolder || !environment || !envProject) return notice("Open a chat in a project with a local environment first.");
    // An action runs in a terminal tab of its own, under the composer's permissions (§2.6, §2.7).
    openTerminal(action.name, action.script);
  };

  const terminalPlace = () => bridge.git.available() ? prefsRef.current.terminalPlace : "tabs";

  /**
   * A new terminal tab for the shown thread, in the folder it works in, under the composer's permissions. In the app every window is
   * told of it, and of its exit, which the server answers to this window alone.
   */
  const openTerminal = (title = "Terminal", script: string | null = null, place: Prefs["terminalPlace"] = terminalPlace()) => {
    if (IN_EDITOR) return notice("Use the editor's own terminal.");
    const cwd = workFolder ?? (view === "work" ? newCwd || null : null);
    if (!cwd) return notice("Open a chat in a project, or name a project folder, to open a terminal there.");
    // A plain folder shows its terminals with the details only.
    if (plainWork && selected) setDeskDetails(selected.thread.id);
    const session = hub.start({ threadId: selected?.thread.id ?? null, cwd, profile: shownPermissions === ":approve-for-me" ? ":workspace" : shownPermissions, shell: prefs.terminalShell, title, script },
      (processId, outcome) => {
        setTerminals((list) => list.map((entry) => (entry.processId === processId ? { ...entry, ...outcome } : entry)));
        if (bridge.terminals.available()) bridge.terminals.publish({ ...session, ...outcome }).catch(() => {});
      });
    setTerminals((list) => [...list, session]);
    if (bridge.terminals.available()) bridge.terminals.publish(session).catch(notice);
    // In the tab area when Settings say so (DESKTOP §16 B28); an environment's action stays in the panel.
    if (place === "tabs" && script === null) {
      const tab = terminalTab(session.processId, title);
      setTabs((list) => withTab(list, tab));
      setActiveTab(tab.key);
      if (prefsRef.current.layout === "chat") updatePrefs({ layout: "split" });
      setFront({ id: session.processId, tick: Date.now() });
      return;
    }
    updatePrefs({ bottomPanel: true });
    setFront({ id: session.processId, tick: Date.now() });
  };

  const closeTerminal = (processId: string) => {
    setTabs((list) => list.filter((tab) => !(tab.kind === "terminal" && tab.processId === processId)));
    const session = terminals.find((entry) => entry.processId === processId);
    if (session && terminalRunning(session)) hub.terminate(processId).catch(() => {});
    hub.forget(processId);
    setTerminals((list) => list.filter((entry) => entry.processId !== processId));
    if (bridge.terminals.available()) bridge.terminals.forget(processId).catch(() => {});
  };

  windowEvents.current = {
    command: (command) => {
      // File › New thread, Open folder…, Settings… (DESKTOP §16 B20): the same as their keys.
      if (commandAllowed(command)) commands[command]?.();
    },
  };

  /** The tab's recent output into the composer: what lets the agent read a dev server's or a build's output. */
  const sendTerminal = (processId: string) => {
    const session = terminals.find((entry) => entry.processId === processId);
    const output = hub.tail(processId);
    if (!session || !output) return notice("The terminal has shown nothing yet.");
    setDraft((text) => (text.trim() ? `${text.trimEnd()}\n\n${terminalMessage(session.cwd, output)}` : terminalMessage(session.cwd, output)));
  };

  /**
   * A permanent worktree of the project: a project of its own, never cleaned up. The click leaves the
   * open chat or named project for a new chat on the project, which moves into the worktree once the
   * folder exists; until then nothing is sent from it. If it cannot be made, the chat stays on the
   * project. Whoever chose another place meanwhile is left there (#3795).
   */
  const permanentWorktree = async (project: string) => {
    if (makingPermanent.current) return notice("A permanent worktree is already being made.");
    makingPermanent.current = true;
    const front = destination.asks();
    newThread(front);
    const claim = destination.begin(front, "The new permanent worktree is still being made. Your message is kept: send it again once the worktree is there.", { folder: project, checkout: true });
    try {
      const created = await bridge.worktrees.create(project, null, false, wtSettings.root, true);
      claim.resolve({ folder: created.cwd, checkout: true });
      const made = { ...madePermanent, [created.root]: created.cwd };
      setMadePermanent(made);
      // Include worktrees whose previous preference write was refused.
      updatePrefs({
        permanentWorktrees: [...new Set([...prefsRef.current.permanentWorktrees, ...Object.keys(made)])],
        permanentWorktreeCwds: { ...prefsRef.current.permanentWorktreeCwds, ...made },
      });
    } catch (error) {
      claim.resolve({ folder: project });
      notice(error);
    } finally {
      makingPermanent.current = false;
    }
  };

  /** Writes a worktree setting into `[desktop]` of config.toml, where the codex-worktree crate reads it. */
  const writeWorktreeSetting = async (key: "git-worktree-root" | "worktree-keep-count" | "worktree-auto-cleanup-enabled" | typeof ACROSS_REPOS_KEY, value: string | number | boolean | null) => {
    try {
      await client.request("config/value/write", { keyPath: `desktop.${key}`, value, mergeStrategy: "upsert" });
      const answer = (await client.request("config/read", {})) as { config?: { desktop?: Record<string, unknown> | null } };
      setWtSettings(worktreeSettings(answer.config?.desktop));
    } catch (error) {
      notice(error);
    }
  };

  const answer = (request: PendingRequest, result: unknown) => {
    const refused = refusal.current();
    if (refused) return notice(refused);
    // What this render's card shows goes with the answer: the app's own process, or `ragon web`, holds an approval to it.
    const seen = seenOf(request);
    // Its turn is over: nothing waits for this answer, and the card goes.
    if (isApproval(request.method) && !asked.seen(request.id)) return dispatch({ type: "answered", id: request.id });
    if (isApproval(request.method) && (!mayAnswer(request.method, request.params, askedItem(seen), result as ApprovalAnswer) || asked.refusal({ id: request.id, result, seen }))) return;
    setApprovalRequested(false);
    client.respond(request.id, result, seen).then(() => dispatch({ type: "answered", id: request.id })).catch(notice);
  };

  const threadRequests = state.requests.filter((request) => request.threadId === null || request.threadId === selected?.thread.id);
  const waitingCommands = new Set(threadRequests.flatMap(({ method, params }) =>
    method === "item/commandExecution/requestApproval" && "itemId" in params ? [params.itemId] : []
  ));

  // What this render's cards show: news that came since is in `asked` alone.
  const drawn = new Map(state.requests.map((request) => {
    const seen = asked.seen(request.id);
    return [request, seen?.method === request.method && same(seen.params, request.params) ? seen : null] as const;
  }));
  const seenOf = (request: PendingRequest): Seen | null => drawn.get(request) ?? null;

  /** The item a request is about: its command or its files. */
  const askedOf = (request: PendingRequest): AskedItem => askedItem(seenOf(request));

  /** Enter or Esc on the first open approval of the shown thread. */
  const answerByKey = (key: "approve" | "decline") => {
    const request = threadRequests[0];
    // Nor one that is out of sight: whoever was typing there still types.
    if (!request || !composerHere || !known) return false;
    const result = keyAnswer(request.method, key, request.params as Record<string, unknown>);
    if (!result) return false;
    // The key gives only an answer the card's buttons could.
    if (!mayAnswer(request.method, request.params, askedOf(request), result)) return false;
    answer(request, result);
    return true;
  };

  /** Esc Esc or /edit: the last message comes back into the composer, and its turn is undone. */
  /**
   * A new thread from an earlier point (DESKTOP_PARITY §4.5 item 22): through this turn (Fork from
   * here), or before it with its message in the new thread's composer (Edit in a new thread). The
   * thread shown is left as it is; an incognito one is never copied.
   */
  const forkFrom = async (turn: TurnView, where: "through" | "before") => {
    if (!selected || selected.thread.ephemeral) return;
    const front = destination.asks();
    const of = keeping.now;
    try {
      const thread = await forkAt(client, selected.thread.id, turn.id, where, chosenModel ?? servedModel);
      // An edit keeps the message as it was sent: the fork is its next version (versions.ts, DESKTOP §16 B39).
      const index = selected.turns.findIndex((entry) => entry.id === turn.id);
      if (where === "before" && index >= 0) updatePrefs({ messageVersions: recordVersion(prefsRef.current.messageVersions, selected.thread.id, index, thread.id) });
      showOpened(thread, front);
      refreshQueue(thread.id);
      if (where === "before") {
        const inputs = turn.items.flatMap((item) => item.type === "userMessage" ? item.content : []);
        const words = inputs.flatMap((input) => input.type === "text" && !isContextText(input.text) ? [input.text] : []).join("\n");
        if (words.trim()) setDraftFor(keyOf(view, thread.id, of), words);

        const images = inputs.flatMap((input) => input.type === "localImage" ? [input.path.split(/[\\/]/).pop()] : []);
        if (images.length) notice(`Reattach images to this draft: ${images.join(", ")}`);
      }
    } catch (error) {
      notice(error);
    }
  };

  const editPrevious = async () => {
    if (!selected) return;
    // Edit keeps what came before (DESKTOP §16 B39): a new version in a fork, as Edit in a new thread;
    // an incognito question cannot be forked, and keeps nothing anyway: its message is taken back.
    const lastTurn = selected.thread.ephemeral ? null : editedTurn(selected);
    if (lastTurn) return forkFrom(lastTurn, "before");
    const front = destination.watch();
    const of = keeping.now;
    try {
      const text = await takeBack(client, selected);
      if (text === null) return;
      await openThread(selected.thread.id, front);
      setDraftFor(keyOf(view, selected.thread.id, of), text);
    } catch (error) {
      notice(error);
    }
  };

  /** `/review` (§2.5): the server reviews on the served model, inline in this thread or in a review thread of its own. */
  const startReview = async (target: ReturnType<typeof reviewTarget>) => {
    if (!selected) return notice("Open a chat to review its folder's changes.");
    const front = destination.asks();
    try {
      const answer = (await client.request("review/start", { threadId: selected.thread.id, target, delivery: prefs.reviewDelivery })) as { reviewThreadId?: string };
      if (answer.reviewThreadId && answer.reviewThreadId !== selected.thread.id) await openThread(answer.reviewThreadId, front);
    } catch (error) {
      notice(error);
    }
  };

  /** Continues an Ask question in a project (DESKTOP §16 B33, continueproject.ts): a copy there as a Work thread, opened in Work. */
  const continueQuestion = async (target: ContinueTarget) => {
    if (!continuing || continuing.busy) return;
    const asked = { ...continuing, busy: true };
    setContinuing(asked);
    // Its dialog goes, unless it was closed and another one is open by now.
    const done = () => setContinuing((now) => (now === asked ? null : now));
    const front = destination.asks();
    try {
      const thread = await continueInProject(client, continuing.thread, target, servedModel, askRoot);
      done();
      showView(front, "work");
      showOpened(thread, front);
      loader.markLoaded(thread.id);
      refreshQueue(thread.id);
    } catch (error) {
      done();
      notice(error);
    }
  };

  const fork = async () => {
    if (!selected) return;
    if (selected.thread.ephemeral) return notice("An incognito question is not copied: a fork would be saved.");
    const front = destination.asks();
    try {
      const thread = await forkThread(client, selected.thread.id, servedModel);
      showOpened(thread, front);
      refreshQueue(thread.id);
    } catch (error) {
      notice(error);
    }
  };

  const pickModel = (model: string, chosenEffort: string | null) => {
    setModelChoice(model === servedModel ? null : model);
    setPicker("closed");
    updatePrefs({ effort: chosenEffort, recentModels: rememberModel(prefs.recentModels, model) });
  };

  /**
   * Shown at once, then saved; a refused write puts the stored values back. Reads the latest values
   * through prefsRef, so calls made after an await (a new worktree thread) do not undo each other.
   */
  const updatePrefs = (values: Partial<Prefs>, keepOnFailure = false) => {
    const before = prefsRef.current;
    const next = { ...before, ...values };
    prefsRef.current = next;
    setPrefs(next);
    return savePrefs(before, values, webPrefsScope.current).then(() => true, (error) => {
      if (!keepOnFailure && prefsRef.current === next) {
        prefsRef.current = before;
        setPrefs(before);
      }
      notice(error);
      return false;
    });
  };  updatePrefsRef.current = updatePrefs;


  const runCommand = async (command: SlashCommand, args = "", fromComposer = false): Promise<void> => {
    const threadId = selected?.thread.id ?? null;
    // Keep the draft if this window already knows it cannot run the command.
    if (command.name === "rename" && !threadId) return notice("Open a chat to rename it.");
    if (command.name === "goal" && !threadId) return notice("Open a chat to set its goal.");
    if (command.name === "plan" && !planAvailable) return notice("The server offers no Plan mode.");
    const nightTask = command.name === "night" ? args.match(/^add\s+([\s\S]+)$/) : null;
    const nightFolder = workFolder ?? composeRoot;
    if (nightTask && !nightFolder) return notice("Open a chat in a project to queue a task for it.");
    if (command.name === "init" && view !== "work") return notice("/init is Work's: open a chat in a project.");
    // A command picked in the completion menu does not pass Send; reserve the checkout here too.
    const tells = command.name === "init" || command.name === "review" || (args !== "" && (command.name === "goal" || command.name === "night"));
    const held = tells ? heldBecause() : null;
    const typed = `/${command.name}${args ? ` ${args}` : ""}`;
    if (held) {
      if (!fromComposer) setDraft(typed);
      return notice(held);
    }
    const front = destination.watch();
    const from = draftKeyRef.current;
    // `entry` and `claim`: of a command that goes through its chat's queue. It throws when the command was not carried out.
    // Run with the right to choose that was taken before its turn was waited for (selection.test.ts).
    const perform = async (entry: Outgoing | null, claim: Claim | null): Promise<void> => {
    try {
      switch (command.name) {
        case "new":
          return view === "ask" ? newQuestion(destination.asks()) : select(destination.asks(), null);
        case "fork":
          return fork();
        case "compact":
          if (threadId) await startCompaction(threadId);
          return;
        case "edit":
          return editPrevious();
        case "rename":
          if (threadId && args) return rename(threadId, args);
          if (threadId) setRenaming({ id: threadId, name: renameStart(state.threads[threadId]?.thread ?? { name: null, preview: "" }) });
          return;
        case "archive":
          if (threadId) return archive(threadId);
          return;
        case "model":
          return setPicker("open");
        case "goal":
          if (args) {
            if (!await setGoal({ objective: args, status: "active" })) throw SAID;
            return;
          }
          return setGoalEditing(true);
        case "plan":
          if (args) {
            setPlanning((set) => new Set([...set, planKey]));
            setDraft(args);
            return;
          }
          return togglePlan();
        case "permissions":
          return setInfo({ title: desktopText("permissions"), body: <PermissionsInfo choices={choices} profile={shownPermissions} onChoose={(id) => { chooseProfile(id); setInfo(null); }} /> });
        case "status": {
          const chosen = choices.find((choice) => choice.id === shownPermissions);
          return setInfo({ title: desktopText("status"), body: <StatusInfo model={chosenModel ?? servedModel} effort={effort} hasEffort={hasEffortLevels(models.find((entry) => entry.id === (chosenModel ?? servedModel)) ?? models[0] ?? null)} advisor={advisorLine(advisor, advising || Object.values(state.advisorRuns).includes(threadId ?? ""), desktopText)} profile={chosen ? permissionText(chosen, desktopText).label : shownPermissions} cwd={selected?.thread.cwd ?? composeRoot} airgap={airgap} usage={contextUse(selected?.usage ?? null)} threadId={threadId} followUp={prefs.followUp} /> });
        }
        case "skills":
          return setExtensions("skills");
        case "apps":
          return setExtensions("apps");
        case "mention":
          return setDraft((text) => `${text}${text && !/\s$/.test(text) ? " " : ""}@`);
        case "mcp":
          return setExtensions("mcp");
        case "diff": {
          if (!composeRoot) return;
          const diff = (await client.request("gitDiffToRemote", { cwd: composeRoot })) as { sha?: string; diff?: string };
          return setInfo({ title: `Against ${diff.sha?.slice(0, 10) ?? "the remote"}`, body: diff.diff ? <Diff text={diff.diff} /> : <p className="empty small">No differences.</p> });
        }
        case "copy": {
          const last = [...(selected?.turns ?? [])].reverse().flatMap((turn) => [...turn.items].reverse()).find((item) => item.type === "agentMessage");
          if (last && last.type === "agentMessage" && !(await copyText(last.text))) notice(desktopText("copyFailed"));
          return;
        }
        case "resume":
          setDrawer(true);
          setSearchOpen(true);
          return;
        case "memories": {
          if (!threadId) return;
          const mode = args === "on" ? "enabled" : args === "off" ? "disabled" : (memoryModes[threadId] ?? "enabled") === "enabled" ? "disabled" : "enabled";
          await client.request("thread/memoryMode/set", { threadId, mode });
          setMemoryModes((modes) => ({ ...modes, [threadId]: mode }));
          return setInfo({ title: "Memories", body: <p>Memories are {mode === "enabled" ? "on" : "off"} for this thread: it {mode === "enabled" ? "uses and adds to" : "neither uses nor adds to"} them.</p> });
        }
        case "agents":
          setAgentsHidden(false);
          if (selected && subagents(state, selected.thread.id).length === 0) setInfo({ title: "Subagents", body: <p className="empty small">This chat has started no subagents.</p> });
          return;
        case "review":
          return await startReview(reviewTarget(args));
        case "night": {
          if (nightTask && nightFolder) {
            // From a thread, the task carries what was said there (tonight.ts; the owner's decision 7).
            const task = selected ? withThreadContext(nightTask[1], workLabel(selected.thread), threadContext(selected)) : nightTask[1];
            const said = await bridge.night.add(nightFolder, task, null);
            // The task shows in the Work thread it was queued from, as a card (nightthread.ts, DESKTOP §16 B40).
            if (selected && view === "work") updatePrefs({ nightThreads: tieTask(prefsRef.current.nightThreads, said, selected.thread.id) });
            return setInfo({ title: "Night Shift", body: <pre className="info-pre">{said}</pre> });
          }
          return setScheduledOpen(true);
        }
        case "side":
          return commands.sideChat();
        case "init":
          if (entry && claim) await initRepo(args, entry, claim);
          return;
        case "pin":
          return commands.pinChat();
        case "pet":
          return commands.togglePet();
        case "project":
          return commands.projectPicker();
        case "chat":
          return commands.standaloneChat();
        case "worktree":
        case "local": {
          if (!selected) return notice(`Open a chat to hand it off to ${command.name === "worktree" ? "a worktree" : "the local checkout"}.`);
          const at = links[selected.thread.id]?.location ?? "local";
          if (command.name === "local" && at === "local") return notice("This chat already works in the local checkout.");
          if (command.name === "worktree" && at === "worktree") return notice("This chat already works in its worktree.");
          return handOff(command.name === "worktree" ? "toWorktree" : "toLocal");
        }
        case "reasoning": {
          const model = pickerModels.find((entry) => entry.id === (chosenModel ?? servedModel)) ?? pickerModels[0] ?? null;
          const { efforts, preferred } = effortChoices(model);
          const wanted = args.trim().toLowerCase();
          if (!wanted) return setPicker("open");
          if (!hasEffortLevels(model) || !efforts.includes(wanted)) return notice(hasEffortLevels(model) ? `The model takes one of: ${efforts.join(", ")}.` : "The served model offers no choice of effort.");
          updatePrefs({ effort: wanted === preferred ? null : wanted });
          return setInfo({ title: "Reasoning", body: <p>The model thinks at <strong>{wanted}</strong> effort from the next message.</p> });
        }
        case "plugins":
          return setExtensions("plugins");
        case "hooks":
          setSettingsPage("hooks");
          return setSettingsOpen(true);
        case "advisor": {
          if (!args) return setInfo({ title: desktopText("advisor"), body: <p>{withParts(desktopText("advisorHow"), { command: <code>/advisor &lt;question&gt;</code>, state: advisorLine(advisor, false, desktopText).text })}</p> });
          setAdvising(true);
          try {
            const answer = await bridge.advise(args, composeRoot, threadId);
            // A refusal or an unreachable advisor comes back as a line, not a throw: the question goes back to the composer too.
            if (!answer.ok) setDraftFor(from, (current) => current || `/advisor ${args}`);
            return setInfo({ title: desktopText("advisor"), body: answer.ok ? <pre className="info-pre">{answer.text}</pre> : <p>{answer.reason}</p> });
          } finally {
            setAdvising(false);
            bridge.advisorStatus(composeRoot, threadId).then(setAdvisor).catch(() => setAdvisor(null));
          }
        }
        case "airgapped": {
          const words = args.split(/\s+/).filter(Boolean);
          if (words[0] === "default" && (words[1] === "on" || words[1] === "off")) {
            const lines = await bridge.airgappedDefault(words[1]);
            setAirgap(await bridge.airgapped(threadId));
            return setInfo({ title: desktopText("airgapped"), body: <pre className="info-pre">{lines}</pre> });
          }
          if (words.length) return setInfo({ title: desktopText("airgapped"), body: <p>{withParts(desktopText("airgappedHow"), { on: <code>/airgapped default on</code>, off: <code>off</code>, ragon: <code>ragon</code> })}</p> });
          const level = await bridge.airgapped(threadId);
          setAirgap(level);
          return setInfo({ title: desktopText("airgapped"), body: <p>{withParts(desktopText("airgappedLevel"), { level: <strong>{level.level}</strong>, source: level.source })}</p> });
        }
      }
    } catch (error) {
      if (claim) throw error;
      // /advisor was cleared from the composer when Send was pressed: the words come back unless something new was typed.
      if (args && command.name === "advisor") setDraftFor(from, (current) => current || `/${command.name} ${args}`);
      notice(error);
    }
    };
    const starts = command.name === "init" && !selected;
    if (starts && startingThread.current?.holds()) {
      if (!fromComposer) setDraft(typed);
      return;
    }
    if (fromComposer) {
      setDraft("");
      if (!selected) setOpened(null);
    }
    if (!tells) return perform(null, null);
    const entry: Outgoing = { message: asComposed(view, typed), to: selected?.thread ?? null, waits: sameSince(front), other: command.name !== "init" };
    if (starts) startingThread.current = front;
    await sendInTurn(entry, workFolder, front, async (claim) => {
      // Only /init is a message; the others show something in front, and come back when the user has gone elsewhere.
      if (command.name !== "init" && !front.holds()) throw SAID;
      await perform(entry, claim);
    });
    if (starts && startingThread.current === front) startingThread.current = null;
  };

  const escapeLayerOpen =
    picker !== "closed" ||
    settingsOpen ||
    info !== null ||
    menuOpen !== false ||
    findOpen ||
    rowMenu !== null ||
    extensions !== null ||
    scheduledOpen ||
    fileSearch !== null ||
    activityOpen ||
    boardOpen;
  const dialogOpen =
    escapeLayerOpen ||
    continuing !== null ||
    linkAsked !== null ||
    syncedOpen ||
    askFilesOpen ||
    pathMenu !== null ||
    exporting !== null ||
    projectDialog !== null ||
    sshProjectOpen ||
    editingEnv;
  const closeEscapeLayers = () => {
    // What has words in it that are out of sight stays: they would go with it.
    if (known) {
      setScheduledOpen(false);
      setSettingsOpen(false);
    }
    setFileSearch(null);
    setBoardOpen(false);
    setActivityOpen(false);
    setExtensions(null);
    setPicker("closed");
    setMenuOpen(false);
    setFindOpen(false);
    setRowMenu(null);
    setInfo(null);
  };
  const closeDialogLayers = () => {
    closeEscapeLayers();
    if (known) {
      setSyncedOpen(false);
      setProjectDialog(null);
      setSshProjectTenure(null);
    }
    setScheduledRun(null);
    setPluginFocus(null);
    setContinuing(null);
    setLinkAsked(null);
    setAskFilesOpen(false);
    setPathMenu(null);
    setExporting(null);
    setEditingEnv(false);
  };
  const activeBackTarget = backTarget({
    outputTarget: outputTarget !== null,
    reposOpen,
    dialogOpen,
    sheetOpen: tabsShown,
    drawer,
    threadSelected: selected !== null,
    narrow,
  });
  const onTelegramBackRef = useRef<() => void>(() => {});
  onTelegramBackRef.current = () => {
    switch (activeBackTarget) {
      case "output":
        setOutputTarget(null);
        return;
      case "repos":
        setReposOpen(false);
        return;
      case "dialog":
        closeDialogLayers();
        return;
      case "sheet":
        if (paneActive) {
          closeSurface();
        } else if (paneTree) {
          setTreeShown(false);
          setAskTree(false);
        } else {
          updatePrefs({ layout: "chat" });
        }
        return;
      case "drawer":
        setDrawer(false);
        return;
      case "thread":
        select(destination.asks(), null);
        return;
    }
  };
  useEffect(() => {
    bridge.telegram.setBackButton(activeBackTarget !== null);
  }, [activeBackTarget]);
  useEffect(() => {
    return bridge.telegram.onBack(() => onTelegramBackRef.current());
  }, []);

  // Shortcuts that work anywhere in the window: the model picker, recent models, settings, and Enter
  // and Esc on an open approval when no text field has focus.
  const keys = useRef<(event: KeyboardEvent) => void>(() => {});
  keys.current = (event: KeyboardEvent) => {
    // A field that already acted on the key (the composer's menus, its approval keys) has the last word.
    if (event.defaultPrevented || isImeKey(event) || (adminOpen && allowed)) return;
    // Shell commands from the keymap; Ctrl+Z and Ctrl+Shift+Z belong to a text field when one has focus.
    const typing = (() => {
      const element = document.activeElement as HTMLElement | null;
      return element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement || Boolean(element?.isContentEditable);
    })();
    const shellKeys: [ReturnType<typeof keyAction>, string][] = [
      [keyAction("commandMenu"), "commandMenu"],
      [keyAction("newWindow"), "newWindow"],
      [keyAction("shortcuts"), "shortcuts"],
      [keyAction("openFolder"), "openFolder"],
      [keyAction("back"), "back"],
      [keyAction("forward"), "forward"],
      [keyAction("fontBigger"), "fontBigger"],
      [keyAction("fontSmaller"), "fontSmaller"],
      [keyAction("fontReset"), "fontReset"],
      [keyAction("toggleSidebar"), "toggleSidebar"],
      [keyAction("undoAction"), "undoAction"],
      [keyAction("redoAction"), "redoAction"],
      [keyAction("closeTab"), "closeTab"],
      [keyAction("reopenTab"), "reopenTab"],
      [keyAction("closeOtherTabs"), "closeOtherTabs"],
      [keyAction("fullScreen"), "fullScreen"],
      [keyAction("quit"), "quit"],
      [keyAction("viewAsk"), "viewAsk"],
      [keyAction("viewWork"), "viewWork"],
      [keyAction("cycleLayout"), "cycleLayout"],
      [keyAction("toggleBrowser"), "toggleBrowser"],
      [keyAction("focusMainChat"), "focusMainChat"],
      [keyAction("focusTab1"), "focusTab1"],
      [keyAction("focusTab2"), "focusTab2"],
      [keyAction("focusTab3"), "focusTab3"],
      [keyAction("focusTab4"), "focusTab4"],
      [keyAction("focusTab5"), "focusTab5"],
      [keyAction("focusTab6"), "focusTab6"],
      [keyAction("focusTab7"), "focusTab7"],
      [keyAction("focusTab8"), "focusTab8"],
      [keyAction("focusTab9"), "focusTab9"],
      [keyAction("fullView"), "fullView"],
      [keyAction("chatTabsToggle"), "chatTabsToggle"],
      [keyAction("newChat"), "newChat"],
      [keyAction("standaloneChat"), "standaloneChat"],
      [keyAction("quickChat"), "quickChat"],
      [keyAction("temporaryChat"), "temporaryChat"],
      [keyAction("copyLastCodeBlock"), "copyLastCodeBlock"],
      [keyAction("archiveChat"), "archiveChat"],
      [keyAction("markUnread"), "markUnread"],
      [keyAction("pinChat"), "pinChat"],
      [keyAction("renameChat"), "renameChat"],
      [keyAction("sideChat"), "sideChat"],
      [keyAction("searchChats"), "searchChats"],
      [keyAction("findInChat"), "findInChat"],
      [keyAction("findNext"), "findNext"],
      [keyAction("findPrevious"), "findPrevious"],
      [keyAction("previousChat"), "previousChat"],
      [keyAction("nextChat"), "nextChat"],
      [keyAction("nextAttention"), "nextAttention"],
      [keyAction("clearUnread"), "clearUnread"],
      [keyAction("projectPicker"), "projectPicker"],
      [keyAction("copyDeepLink"), "copyDeepLink"],
      [keyAction("copyConversationPath"), "copyConversationPath"],
      [keyAction("copyWorkingDirectory"), "copyWorkingDirectory"],
      [keyAction("goToChat1"), "goToChat1"],
      [keyAction("goToChat2"), "goToChat2"],
      [keyAction("goToChat3"), "goToChat3"],
      [keyAction("goToChat4"), "goToChat4"],
      [keyAction("goToChat5"), "goToChat5"],
      [keyAction("goToChat6"), "goToChat6"],
      [keyAction("goToChat7"), "goToChat7"],
      [keyAction("goToChat8"), "goToChat8"],
      [keyAction("goToChat9"), "goToChat9"],
      [keyAction("recentChat1"), "recentChat1"],
      [keyAction("recentChat2"), "recentChat2"],
      [keyAction("recentChat3"), "recentChat3"],
      [keyAction("recentChat4"), "recentChat4"],
      [keyAction("recentChat5"), "recentChat5"],
      [keyAction("recentChat6"), "recentChat6"],
      [keyAction("fileTree"), "fileTree"],
      [keyAction("searchFiles"), "searchFiles"],
      [keyAction("previewOpen"), "previewOpen"],
      [keyAction("activityView"), "activityView"],
      [keyAction("togglePet"), "togglePet"],
    ];
    // With a preview tab in front, Ctrl+Shift+C copies the page's address (the preview's own key, PreviewTab.tsx).
    const previewInFront = tabsShown && paneActive?.kind === "preview";
    // In a text field, match the typed symbol itself. The empty composer still allows sidebar chat
    // navigation through the physical digit, but reserves other Option symbols for typing.
    const pressed = typedInField(event)
      ? { key: event.key, ctrlKey: event.ctrlKey, shiftKey: event.shiftKey, altKey: event.altKey, metaKey: event.metaKey }
      : event;
    const allowMacOptionSymbol = !typedInField(event, true);
    const matchesShortcut = (action: ReturnType<typeof keyAction>) => matches(pressed, action, allowMacOptionSymbol);
    for (const [action, id] of shellKeys) {
      if ((id === "undoAction" || id === "redoAction") && typing) continue;
      if (id === "copyWorkingDirectory" && previewInFront) continue;
      if (matchesShortcut(action)) {
        event.preventDefault();
        if (commandAllowed(id)) commands[id]();
        return;
      }
    }
    if (accountGate) return;
    // Go to line (Ctrl+L) when a file tab is in front; the terminal's Ctrl+L (clear) is the terminal's own.
    const frontTab = paneActive;
    // The keys below run no command of the table; a pop-out has no dialog to stop them.
    const refused = refusal.current();
    // The composer and its Stop key are out of sight while the account is not known; stopping a turn needs no account.
    if (!known && composerHere && selected?.activeTurnId && matches(event, keyAction("stopTurn"))
        && !document.querySelector('[aria-modal="true"], [role="menu"]')) {
      event.preventDefault();
      stop();
      return;
    }
    if (refused) {
      if (!typedInField(event) && threadRequests.length && (matches(event, keyAction("approve")) || matches(event, keyAction("decline")))) {
        event.preventDefault();
        notice(refused);
      }
      return;
    }
    if (matchesShortcut(keyAction("goToLine")) && tabsShown && frontTab?.kind === "file" && !(document.activeElement as HTMLElement | null)?.closest(".terminal-host, .xterm")) {
      event.preventDefault();
      setFileSearch(":");
      return;
    }
    // Dictation (Ctrl+Shift+V, DESKTOP §16 B7), except in a terminal, where the same keys paste.
    if (matchesShortcut(keyAction("voice")) && canDictate && !(document.activeElement as HTMLElement | null)?.closest(".terminal-host, .xterm")) {
      event.preventDefault();
      void toggleDictation();
      return;
    }
    if (matchesShortcut(keyAction("modelPicker"))) {
      event.preventDefault();
      setPicker((open) => (open === "closed" ? "open" : "closed"));
    } else if (matchesShortcut(keyAction("recentModels"))) {
      event.preventDefault();
      setPicker("recent");
    } else if (matchesShortcut(keyAction("terminal")) && view === "work" && terminalPlace() === "tabs") {
      // Terminals in the tab area (DESKTOP §16 B28): the latest one in front, or a new one.
      event.preventDefault();
      const tabbed = tabs.filter((tab) => tab.kind === "terminal");
      if (tabbed.length) setActiveTab(tabbed[tabbed.length - 1].key);
      else openTerminal();
    } else if (matchesShortcut(keyAction("terminal")) && view === "work") {
      event.preventDefault();
      const mine = terminals.filter((entry) => entry.threadId === (selected?.thread.id ?? null) && terminalRunning(entry));
      if (mine.length === 0) openTerminal();
      else if (!prefsRef.current.bottomPanel) {
        updatePrefs({ bottomPanel: true });
        setFront({ id: mine[mine.length - 1].processId, tick: Date.now() });
      } else updatePrefs({ bottomPanel: false });
    } else if (matchesShortcut(keyAction("bottomPanel"))) {
      event.preventDefault();
      updatePrefs({ bottomPanel: !prefsRef.current.bottomPanel });
    } else if (matchesShortcut(keyAction("environmentAction1"))) {
      event.preventDefault();
      if (environment?.actions[0]) runAction(environment.actions[0]);
    } else if (matchesShortcut(keyAction("reviewTab"))) {
      event.preventDefault();
      toggleReviewRef.current();
    } else if (matchesShortcut(keyAction("settings"))) {
      event.preventDefault();
      setSettingsPage("general");
      setSettingsOpen((open) => !open);
    } else if (event.key === "Escape" && event.defaultPrevented) {
      // A menu over the page took it: the page stays.
    } else if (event.key === "Escape" && escapeLayerOpen) {
      closeEscapeLayers();
    } else if (event.key === "Escape" && choice.ids.length) {
      setChoice(NO_CHOICE);
    } else if (event.key === "Escape" && drawer && !dialogOpen && drawerTrigger.current?.getClientRects().length) {
      event.preventDefault();
      dismissDrawer();
    } else if (!typedInField(event) && threadRequests.length > 0) {
      if (matches(event, keyAction("approve")) && answerByKey("approve")) event.preventDefault();
      else if (matches(event, keyAction("decline")) && answerByKey("decline")) event.preventDefault();
    }
  };
  useEffect(() => {
    const listener = (event: KeyboardEvent) => keys.current(event);
    window.addEventListener("keydown", listener);
    return () => window.removeEventListener("keydown", listener);
  }, []);
  // A citation of the user's documents (markdown.ts) opens the document, wherever it is rendered.
  useEffect(() => {
    const open = (event: Event) => {
      if (event instanceof KeyboardEvent && event.key !== "Enter") return;
      const link = (event.target as Element | null)?.closest?.(".doc-link");
      const doc = link?.getAttribute("data-doc");
      if (!doc) return;
      event.preventDefault();
      const page = link?.getAttribute("data-page");
      bridge.openDocument(doc, page ? Number(page) : null).catch((error: unknown) => notice(`The document could not be opened: ${error instanceof Error ? error.message : String(error)}`));
    };
    document.addEventListener("click", open);
    document.addEventListener("keydown", open);
    return () => {
      document.removeEventListener("click", open);
      document.removeEventListener("keydown", open);
    };
  }, [notice]);
  // A web address in an answer (markdown.ts `webLink`): the dialog shows it in full before anything opens.
  useEffect(() => {
    const ask = (event: Event) => {
      if (event instanceof KeyboardEvent && event.key !== "Enter") return;
      const url = (event.target as Element | null)?.closest?.(".web-link")?.getAttribute("data-url");
      if (!url) return;
      event.preventDefault();
      // The level as it is now, for the thread in front (the TUI's /airgapped may have changed it).
      const thread = selectedRef.current;
      bridge.airgapped(thread)
        .then((level) => setLinkAsked({ url, thread, airgappedOn: level.level === "on" }))
        .catch(() => setLinkAsked({ url, thread, airgappedOn: true }));
    };
    document.addEventListener("click", ask);
    document.addEventListener("keydown", ask);
    return () => {
      document.removeEventListener("click", ask);
      document.removeEventListener("keydown", ask);
    };
  }, []);

  const lost = state.server !== "ready" && everReady.current;
  // Hooks stay above the start-up page's early return: one after it ends the page with React error 310 once the server is ready.
  /** The primary the user asked to sign in at instead, and what stopped with the sign-in it replaced. */
  const [primaryAsked, setPrimaryAsked] = useState<{ choice: string; kind: PrimaryKind } | null>(null);
  const [primaryPicking, setPrimaryPicking] = useState(false);
  /** The reading whose question was answered: it still asks until the account is read again. */
  const [primaryAnswered, setPrimaryAnswered] = useState<AccountState | null>(null);
  const [primaryTaken, setPrimaryTaken] = useState<PrimaryTaken | null>(null);
  /** Asked for when the location menu opens: nothing asks the primary for its cloud at start-up. */
  const findCloud = () => {
    if (HOST !== "electron") return;
    void Promise.all([
      bridge.cloud.environments().catch((error) => ({ enabled: true, environments: [], error: reason(error) })),
      bridge.cloud.tasks().catch((error) => ({ enabled: true, ...NO_CLOUD_TASKS, error: reason(error) })),
    ]).then(([envs, tasks]) => {
      setCloudEnvs(envs.enabled ? envs.environments : []);
      setCloudTasks(tasks.enabled ? tasks : NO_CLOUD_TASKS);
      setCloudError(
        envs.enabled && envs.error ? `Cloud is not available: ${envs.error}` : tasks.enabled && tasks.error ? `Earlier cloud tasks could not be read: ${tasks.error}` : null,
      );
      if (!envs.enabled) {
        setNewChoice((current) => (current.mode === "cloud" ? { ...current, mode: "local", cloudEnvironment: null } : current));
      }
    });
  };
  const olderCloudTasks = (cursor: string) => {
    const failed = (reason: string) => setCloudError(`Earlier cloud tasks could not be read: ${reason}`);
    bridge.cloud.tasks(cursor).then((more) => {
      if (more.error) return failed(more.error);
      setCloudError(null);
      setCloudTasks((list) => (more.enabled ? withOlderTasks(list, cursor, more) : NO_CLOUD_TASKS));
    }).catch((error) => failed(error instanceof Error ? error.message : String(error)));
  };
  /** Opens an earlier cloud task: read first, so the view never shows an empty answer for a finished one. */
  const openCloudTask = (row: bridge.CloudTaskRow) => {
    const front = destination.asks();
    bridge.cloud.task({ id: row.id, environmentId: "", environmentLabel: row.environmentLabel, branch: "", prompt: row.title }).then((task) => showCloudTask(front, task)).catch(notice);
  };
  // Keep the sidebar data stable as turn content streams into the active chat.
  const allThreads = threadMetadata(state.threads);
  const listedProjects = useMemo(() => ordered(shownProjects(serverProjects), (project) => `project:${project.id}`, prefs.projectOrder), [serverProjects, prefs.projectOrder]);
  const folderGroups = useMemo(() => ordered(projectFolders(allThreads, askRoot, (thread) => projectFolder(thread, links)), (group) => `folder:${group.cwd}`, prefs.projectOrder), [allThreads, askRoot, links, prefs.projectOrder]);
  const knownProjects = useMemo(() => new Set(serverProjects.map((project) => project.id)), [serverProjects]);
  const inProject = useCallback((thread: Thread) => Boolean(thread.projectId && knownProjects.has(thread.projectId)), [knownProjects]);
  const standaloneFolders = useMemo(() => folderGroups.map((group) => ({ ...group, threads: group.threads.filter((thread) => !inProject(thread)) })), [folderGroups, inProject]);
  const workThreads = useMemo(() => allThreads.filter((thread) => !thread.ephemeral && !thread.parentThreadId && !isAskThread(thread, askRoot)), [allThreads, askRoot]);
  const sectioned = useMemo(() => new Set(prefs.sections.flatMap((section) => section.threads)), [prefs.sections]);
  const workByProject = useMemo(() => {
    const pinned = new Set(prefs.pinnedThreads);
    const byProject = new Map<string, Thread[]>();
    for (const thread of workThreads) {
      const projectId = thread.projectId;
      if (!projectId || pinned.has(thread.id) || sectioned.has(thread.id)) continue;
      const chats = byProject.get(projectId);
      if (chats) chats.push(thread);
      else byProject.set(projectId, [thread]);
    }
    return byProject;
  }, [workThreads, prefs.pinnedThreads, sectioned]);

  if (adminOpen && webSignInRequired) {
    return <WebSignIn back={() => navigateAdmin(null)} />;
  }
  if (adminOpen && allowed) {
    const modes = <ModeSwitch view="admin" admin select={selectMode} />;
    if (!adminTransport) {
      return <AdminConnecting failed={adminTransport === null} modes={modes} browserOnly={adminInBrowser}
        failure={adminTransport === null ? connectedAdmin?.failure : undefined}
        state={adminTransport === null ? connectedAdmin?.state : null} signIn={bridge.account.adminSignIn}
        lastSuccess={connectedAdmin?.principal === principal ? connectedAdmin?.lastSuccess : undefined}
        retry={() => setConnectAttempt(attempt => attempt + 1)} />;
    }
    return <AdminShell key={principal} session={adminSession} transport={adminTransport} modes={modes} ask={adminAsk} />;
  }

  // One question about a primary at a time: the one the user asked for, else the one the launcher's status asks.
  // An answered one is not asked again before the account is read anew.
  const primaryQuestion: { choice: string; kind: PrimaryKind; own: boolean } | null = primaryAsked ? { ...primaryAsked, own: true }
    : account === primaryAnswered ? null
    : accountGate && accountFace.kind === "replaced" ? { choice: accountFace.id, kind: "changed", own: false }
      : accountGate && accountFace.kind === "firstTrust" ? { choice: accountFace.id, kind: "first", own: false } : null;
  const askPrimary = (choice: string) => {
    setPrimaryPicking(false);
    setPrimaryAsked({ choice, kind: account?.fingerprint ? "there" : "first" });
  };
  const gateStopTurn: GateStopTurn | undefined =
    accountGate && (accountFace.kind === "unreachable" || accountFace.kind === "replaced")
      && !known && composerHere && selected?.activeTurnId ? {
        label: sharedText("admin.sidecars.sidecarsText.stop"),
        run: stop,
        onKeyDown: (event) => {
          if (event.defaultPrevented || isImeKey(event.nativeEvent) || !matches(event, keyAction("stopTurn"))) return;
          event.preventDefault();
          stop();
        },
      } : undefined;
  const primaryDialog = primaryQuestion ? (
    <PrimaryDialog key={`${primaryQuestion.kind} ${primaryQuestion.choice}`} state={account} choice={primaryQuestion.choice} kind={primaryQuestion.kind} calls={PRIMARY_CALLS} stopTurn={gateStopTurn}
      onTaken={(taken) => {
        setPrimaryAsked(null);
        setPrimaryAnswered(account);
        setPrimaryTaken(taken.unlinked.length ? taken : null);
        void accountChanged();
        void connect();
      }}
      onDismiss={() => { if (primaryQuestion.own) setPrimaryAsked(null); else putAway(true); }} />
  ) : primaryTaken ? <UnlinkedDialog text={account?.text ?? {}} taken={primaryTaken} onDismiss={() => setPrimaryTaken(null)} />
    : primaryPicking ? (
      <NoteDialog title={say(account?.text ?? {}, "SignInElsewhereAction")} body={null} busy={false} error={null} action={null}
        dismissLabel={say(account?.text ?? {}, "NotNowAction")} onDismiss={() => setPrimaryPicking(false)}>
        <NodePicker onPick={askPrimary} elsewhere />
      </NoteDialog>
    ) : null;
  /** Another primary in place of the one that does not answer; the app and the editor, as a browser is at its primary already. */
  const elsewhere = HOST !== "web" && !POPOUT ? () => setPrimaryPicking(true) : undefined;
  if (state.server !== "ready" && !lost) {
    return <>
      <StartupScreen state={state.server} stderr={state.stderr} protocolErrors={state.protocolErrors} notices={state.notices}
        onRetry={() => { void readAccount(); void connect(); }} onPrimary={askPrimary}
        elsewhere={elsewhere ? { label: say(account?.text ?? {}, "SignInElsewhereAction"), open: elsewhere, away: account !== null && !account.reachable && account.error !== null } : null}
        modes={canOpenAdmin ? <ModeSwitch view={view} admin select={selectMode} /> : null} />
      {primaryDialog}
    </>;
  }

  // The latest /review's findings, shown on their lines in the review pane (DESKTOP §16 B12).
  const reviewFindings = latestFindings(selected?.turns ?? []);
  const usage = contextUse(selected?.usage ?? null);
  const otherRequests = state.requests.length - threadRequests.length;
  // Projects (projects.ts): the shown ones, and every thread that belongs to a project the server knows
  // (shown or removed), which leaves the folder groups and the plain question list.
  // Threads waiting for the user or unread, counted on the sidebar's Activity row (item 17).
  const attentionCount = new Set([...state.requests.map((request) => request.threadId).filter((id): id is string => Boolean(id)), ...prefs.unreadThreads.filter((id) => state.threads[id] && !state.threads[id].thread.ephemeral)]).size;
  /** Dragging a project or folder header onto another puts it just before that one, kept in the window's preferences. */
  const dragHeader = (key: string) => ({
    draggable: true,
    onDragStart: (event: DragEvent) => {
      draggedHeader.current = key;
      event.dataTransfer.effectAllowed = "move";
    },
    onDragOver: (event: DragEvent) => {
      if (draggedHeader.current && draggedHeader.current !== key) event.preventDefault();
    },
    onDrop: (event: DragEvent) => {
      event.preventDefault();
      const moved = draggedHeader.current;
      draggedHeader.current = null;
      if (!moved || moved === key) return;
      const shownKeys = [...listedProjects.map((project) => `project:${project.id}`), ...folderGroups.map((group) => `folder:${group.cwd}`)];
      updatePrefs({ projectOrder: movedBefore(shownKeys, prefsRef.current.projectOrder, moved, key) });
    },
  });
  const asks = askThreads(allThreads, askRoot).filter((thread) => !inProject(thread));
  const askOfProject = (projectId: string) => askThreads(allThreads, askRoot).filter((thread) => thread.projectId === projectId);
  /** Summaries of finished chats (DESKTOP §16 B43): shown while Settings has them on. */
  const summaryShown = (thread: Thread) => (prefs.summarizeThreads ? summaryOf(prefs.threadSummaries, thread) : null);
  const queue: QueuedSubmission[] = selected ? state.queues[selected.thread.id] ?? [] : [];
  /** Picks permissions: the next new chat's, or the open chat's, whose waiting messages take them too once the server did (#1048). */
  const chooseProfile = (id: string) => {
    if (view !== "work" || !selected) return setProfile(id);
    const waiting = desktopText("permissionsWaiting");
    const late = window.setTimeout(() => notice(waiting), 2000);
    threadPermissions.pick(selected.thread.id, id, (reason) => desktopLine("permissionsRefused", language.locale, { reason })).catch(notice).finally(() => {
      window.clearTimeout(late);
      dispatch({ type: "dropNotice", message: waiting });
    });
  };
  // The served model may read text only (`inputModalities`): an image chip says it will not be seen (B13).
  const servedEntry = pickerModels.find((entry) => entry.id === (chosenModel ?? servedModel)) ?? pickerModels[0] ?? null;
  const textOnly = servedEntry !== null && !(servedEntry.inputModalities ?? []).includes("image");
  const attachments: ComposerAttachment[] = pending.map((item) => ({
    id: item.id, name: item.text !== undefined ? pasteLabel(item.text) : item.name, preview: item.preview, title: item.text?.slice(0, 600),
    warning: item.kind === "image" && textOnly ? "The served model reads text only: it will not see this image." : undefined,
  }));

  const unread = new Set(prefs.unreadThreads);
  const chosen = new Set(present(choice, (id) => Boolean(state.threads[id])).ids);
  const waiting = new Set(state.requests.map((request) => request.threadId).filter((id): id is string => Boolean(id)));
  const pinnedHere = prefs.pinnedThreads.map((id) => state.threads[id]?.thread).filter((thread): thread is Thread => Boolean(thread) && !thread!.ephemeral && isAskThread(thread!, askRoot) === (view === "ask"));
  const workLabel = (thread: Thread) => thread.name || thread.preview || "(new chat)";
  const folderName = (folder: string) => folder.split(/[\\/]/).filter(Boolean).pop() ?? folder;
  /** Where a chat is: its project's name, or its folder's; an Ask chat outside a project is just in Ask. */
  const chatPlace = (thread: Thread) => serverProjects.find((project) => project.id === thread.projectId)?.name ?? (isAskThread(thread, askRoot) ? "Ask" : folderName(projectFolder(thread, links)));
  /** A heading of the sidebar that folds what is under it. */
  const foldedHead = (name: string, open: boolean, toggle: () => void) => (
    <h2 className="section-label"><button className="section-toggle" aria-expanded={open} onClick={toggle}>{name}<Icon name={open ? "chevronDown" : "chevronRight"} size={14} /></button></h2>
  );
  const projectsHead = foldedHead(desktopText("projects"), prefs.projectsOpen, () => updatePrefs({ projectsOpen: !prefs.projectsOpen }));
  /** The outline of a list still being read. */
  const readingRows = chatsRead ? null : <div className="skeleton-rows" aria-hidden="true">{[70, 52, 84].map((width) => <span key={width} style={{ width: `${width}%` }} />)}</div>;

  const projectOfStart = (start: bridge.CutOffStart) => listedProjects.find((project) => project.roots.some((root) => root.path === start.sourceCwd))?.id;
  const startRows = (starts: bridge.CutOffStart[]) => starts.map((start) => {
    const folder = start.checkout.split(/[\\/]/).slice(-2).join("/");
    const setupReady = start.setup && start.owner && links[start.owner]?.checkout === start.checkout;
    if (setupReady) return (
      <button key={start.checkout} className="thread" title={start.checkout} onClick={() => void runRecoveredSetup(start)}>
        <span className="thread-label"><Icon name="gitFork" size={12} /> Run setup for {folder} · Setup has not run</span>
      </button>
    );
    return (
      <button key={start.checkout} className="thread" title={`${start.checkout}\nThis worktree's start was cut off. Recover opens a chat in it, with its files as they are.`}
        onClick={() => void recoverStart(start, destination.asks())}>
        <span className="thread-label"><Icon name="gitFork" size={12} /> Recover worktree {folder}{start.setup ? " · Setup has not run" : ""}</span>
      </button>
    );
  });
  // By date no project is listed, so each of these folders is, for its checkouts alone.
  const byDate = prefs.threadOrder === "chronological";
  const folderStarts = (folder: string) => cutOffStarts.filter((start) => start.sourceCwd === folder && (byDate || !projectOfStart(start)));
  const sidebarFolders = [...(byDate ? [] : standaloneFolders),
    ...[...new Set(cutOffStarts.map((start) => start.sourceCwd))].filter((cwd) => byDate || !standaloneFolders.some((group) => group.cwd === cwd)).map((cwd) => ({ cwd, threads: [] as Thread[] }))];

  /** A project in the sidebar: its name (a click makes it where the next thread or question starts), its menu, its threads. */
  const projectSection = (project: Project, threads: Thread[], where: "ask" | "work") => (
    <section key={`project-${project.id}`} className={`project server-project${next.project === project.id ? " starting" : ""}`}>
      <h2 title={[project.name, ...project.roots.map((root) => root.path)].join("\n")} {...dragHeader(`project:${project.id}`)} onClick={() => newChatFor(destination.asks(), project, where)}>
        <Icon name="folderTree" size={14} />{project.name}
        {needsFolder(project, where) ? <span className="planned-note" title="This project has no folder: Add folder, in its menu, gives it one."> no folder</span> : null}
        <span className="menu-anchor">
          <button className="icon project-action" title="Project" aria-label={`Project ${project.name}`} aria-haspopup="menu"
            onClick={(event) => { event.stopPropagation(); setProjectMenu(projectMenu === project.id ? null : project.id); }}><Icon name="more" size={12} /></button>
          {projectMenu === project.id ? (
            <span className="menu" role="menu" aria-label={`Project ${project.name}`} onClick={(event) => { event.stopPropagation(); setProjectMenu(null); }}>
              <button role="menuitem" onClick={() => newChatFor(destination.asks(), project, where)}>{where === "ask" ? "New question in this project" : "New chat in this project"}</button>
              <button role="menuitem" onClick={() => setProjectDialog({ project })}>Edit project…</button>
              {needsFolder(project, where) ? <button role="menuitem" onClick={() => void addProjectFolder(project)}>Add folder</button> : null}
              <button role="menuitem" onClick={() => void archiveProjectChats(project)}>Archive chats</button>
              <button role="menuitem" onClick={() => { if (windowNext.project === project.id) destination.leaveProject(destination.asks()); void setProjectMetadata(project, { [REMOVED_KEY]: "1" }, `Remove ${project.name}`); }}>Remove from the sidebar</button>
            </span>
          ) : null}
        </span>
      </h2>
      {threads.map((thread) => threadRow(thread, where === "ask" ? askTitle(thread) : workLabel(thread)))}
      {where === "work" ? startRows(cutOffStarts.filter((start) => projectOfStart(start) === project.id)) : null}
    </section>
  );

  const threadRow = (thread: Thread, label: string) => (
    renaming?.id === thread.id ? (
      <input key={thread.id} className="rename" autoFocus value={renaming.name} aria-label="Chat name"
        onChange={(event) => setRenaming({ id: thread.id, name: event.target.value })}
        onBlur={() => void rename(thread.id, renaming.name)}
        onKeyDown={(event) => {
          if (event.key === "Enter") void rename(thread.id, renaming.name);
          if (event.key === "Escape") setRenaming(null);
        }} />
    ) : (
      <div key={thread.id} data-thread-id={thread.id} className={`thread-row${thread.id === state.selected ? " selected" : ""}${unread.has(thread.id) ? " unread" : ""}${chosen.has(thread.id) ? " chosen" : ""}`}
        onContextMenu={(event) => { event.preventDefault(); event.stopPropagation(); setRowMenu(rowMenu === thread.id ? null : thread.id); }}>
        <button className="thread" onClick={(event) => { if (chooseRow(event)) return; if (chosen.size) setChoice(NO_CHOICE); void openThread(thread.id, destination.asks()); }} >
          <span className="thread-label">{prefs.pinnedThreads.includes(thread.id) ? <Icon name="pin" size={12} /> : null}{label}</span>
        </button>
        {waiting.has(thread.id) ? <span className="attention" aria-label="waiting for you" title="An approval or a question is waiting">!</span> : null}
        {unread.has(thread.id) && !waiting.has(thread.id) ? <span className="unread-dot" aria-label="unread" /> : null}
        {subagents(state, thread.id).filter((agent) => isWorking(state, agent.id)).slice(0, 3).map((agent) => <AgentMark key={agent.id} id={agent.id} label={`Subagent ${agent.agentNickname || agent.name || ""} working`.replace("  ", " ")} />)}
        <RowMark view={state.threads[thread.id]} listed={thread} />
        <span className="row-actions">
          <button className="icon" title={prefs.pinnedThreads.includes(thread.id) ? "Unpin" : "Pin"} aria-label={prefs.pinnedThreads.includes(thread.id) ? "Unpin" : "Pin"} onClick={() => pin(thread.id)}><Icon name="pin" size={14} /></button>
          <button className="icon" title="Archive" aria-label="Archive" onClick={() => void archive(thread.id)}><Icon name="archive" size={14} /></button>
        </span>
        <RowPreview title={label} age={age(thread.updatedAt, language.locale)} when={new Date(thread.updatedAt * 1000).toLocaleString(language.locale ?? undefined)} place={chatPlace(thread)} summary={summaryShown(thread)} />
      {rowMenu === thread.id ? (
        <span className="menu" role="menu" aria-label="Chat" onClick={() => setRowMenu(null)}>
          <button role="menuitem" onClick={() => setRenaming({ id: thread.id, name: renameStart(thread) })}>Rename</button>
          <button role="menuitem" onClick={() => markUnread(thread.id)}>Mark unread</button>
          {HOST === "electron" ? <button role="menuitem" onClick={() => void bridge.popOut(thread.id).catch(notice)}>Open in a window of its own</button> : null}
          <button role="menuitem" onClick={() => copyLink(thread.id)}>Copy link</button>
          <button role="menuitem" onClick={() => void savedRecap(thread)} title="A saved copy of the chat, asked where the work stands">Recap in a saved copy</button>
          <button role="menuitem" onClick={(event) => {
            const opener = event.currentTarget.closest(".thread-row")?.querySelector<HTMLButtonElement>("button.thread") ?? null;
            void bridge.homeFolder().catch(() => null).then((home) => setExporting({ thread, title: label, home, opener }));
          }}>Export…</button>
          {view === "ask" && !thread.ephemeral ? <button role="menuitem" onClick={() => setContinuing({ thread, label, busy: false })}>Continue in a project…</button> : null}
          {view === "work" ? (
            <>
              {prefs.sections.map((section) => <button key={section.id} role="menuitem" onClick={() => toSection(thread.id, section.id)}>Move to {section.name}</button>)}
              <button role="menuitem" onClick={() => toSection(thread.id, "new")}>Move to a new section…</button>
              {prefs.sections.some((section) => section.threads.includes(thread.id)) ? <button role="menuitem" onClick={() => toSection(thread.id, null)}>Out of its section</button> : null}
            </>
          ) : null}
          {listedProjects.filter((project) => project.id !== thread.projectId).map((project) => (
            <button key={project.id} role="menuitem" onClick={() => void moveToProject(thread.id, project.id)}>Move to project {project.name}</button>
          ))}
          {thread.projectId && knownProjects.has(thread.projectId) ? <button role="menuitem" onClick={() => void moveToProject(thread.id, null)}>Out of its project</button> : null}
          <button role="menuitem" className="danger-item" onClick={() => void deleteThreads([thread.id])}>Delete for good…</button>
        </span>
      ) : null}
      </div>
    )
  );

  // Navigation (APP_UI_MATCH stage 2): the attention list the bell shows, the rail's spaces, Home, sign-out, the foot's node line.
  const attentionEntries = attentionList(Object.values(state.threads).map((entry) => entry.thread), {
    waiting: new Set(state.requests.map((request) => request.threadId).filter((id): id is string => Boolean(id))),
    running: new Set(Object.values(state.threads).filter((entry) => entry.activeTurnId).map((entry) => entry.thread.id)),
    unread: new Set(prefs.unreadThreads),
    pinned: new Set(prefs.pinnedThreads),
    isAsk: (thread) => isAskThread(thread, askRoot),
  });
  const markAllRead = () => {
    // Every unread mark, and Night Shift's finished tasks counted as seen now.
    updatePrefs({ unreadThreads: [], ...(nightUnseen ? { nightSeen: new Date().toISOString(), nightRead: [] } : {}) });
    setNightUnseen(0);
    if (automationsUnread.length) {
      setAutomationsUnread([]);
      void Promise.all(automationsUnread.map((run) => bridge.automations.mark(run.run_id, "read", true))).catch(notice);
    }
  };
  const scheduledUnread = nightUnseen + automationsUnread.length;
  /** The rail's places: each one closes the others, so Back returns to where the window was. */
  const pageOpen = !POPOUT && (scheduledOpen || extensions !== null);
  const openSpace = (space: "scheduled" | "customize" | "activity" | null) => {
    setScheduledOpen(space === "scheduled");
    setActivityOpen(space === "activity");
    setExtensions(space === "customize" ? "skills" : null);
    setSettingsOpen(false);
  };
  const openExplore = () => { openSpace(null); setExtensions("explore"); };
  /** Explore's Start chat: a new chat on that side with the words in its composer, after what was typed there. Nothing is sent. */
  const startFromExplore = (where: View, text: string) => {
    openSpace(null);
    const front = destination.asks();
    showView(front, where);
    if (where === "ask") newQuestion(front);
    else newThread(front);
    setDraftFor(keyOf(where, null), (current) => (current.trim() ? `${current.trimEnd()}\n\n${text}` : text));
  };
  const goHome = () => {
    openSpace(null);
    setActivitySide(false);
    if (view === "ask") newQuestion(destination.asks());
    else newThread(destination.asks());
  };
  const signOutNow = () => {
    if (webProfile) {
      window.location.assign(publicPage ? "/auth/signout" : "/account#signout");
      return;
    }
    setSigningOut(true);
    keeping.changing();
    showKept(false);
    void bridge.account.signOut().then((done) => { if (!done.ok && done.message) notice(new Error(done.message)); })
      .catch(notice).finally(() => { setSigningOut(false); void accountChanged(); });
  };
  const spaces: Space[] = [
    ...(!POPOUT ? [{ id: "activity", label: desktopText("activity"), icon: "activity" as const, open: () => openSpace("activity"), badge: attentionCount }] : []),
    ...(!POPOUT ? [{ id: "askfiles", label: desktopText("filesFromAnswers"), icon: "file" as const, open: () => setAskFilesOpen(true) }] : []),
    ...(!POPOUT ? [{ id: "explore", label: desktopText("explore"), icon: "search" as const, open: openExplore }] : []),
    ...(!POPOUT && board.on && HOST === "electron" ? [{ id: "board", label: desktopText("messageBoard"), icon: "messageSquare" as const, open: () => setBoardOpen(true) }] : []),
    ...(!POPOUT && synced.status ? [{ id: "synced", label: "Other devices", icon: "monitor" as const, open: () => setSyncedOpen(true), badge: synced.count }] : []),
    ...(HOST === "web" ? [{ id: "repos", label: "Repositories", icon: "gitFork" as const, group: "code" as const, open: () => openRepos(destination.asks(), selectedRepo) }] : []),
    ...(forge ? [{ id: "forge", label: "Code", icon: "code" as const, group: "code" as const, open: () => { window.location.href = "/forge/"; } }] : []),
  ].map((space) => ({ ...space, open: () => { setSettingsOpen(false); space.open(); } }));
  const newTab: NewTabChoices = { terminal: view === "work" ? () => openTerminal("Terminal", null, "tabs") : null, preview: bridge.preview.available() ? () => openPreview("") : null };
  const nodeLine = (() => {
    const load = workingCount(state);
    const slower = slowerModeLabel(slowerMode, language.locale && language.locale !== "en" ? desktopText : undefined);
    const parts = [monitor && monitor.state !== "unknown" && monitor.state !== "off" ? desktopText(monitor.state === "ok" ? "nodeOk" : monitor.state === "degraded" ? "nodeDegraded" : "nodeDown") : null, servedModel, slower?.text ?? null, load ? desktopText("workingCount").replace("{count}", String(load)) : monitor || servedModel ? desktopText("idle") : null].filter((part): part is string => Boolean(part));
    if (!parts.length) return null;
    return { text: parts.join(" · "), tone: (!monitor || monitor.state === "ok" || monitor.state === "unknown" || monitor.state === "off" ? "ok" : "warn") as "ok" | "warn", detail: [monitor?.lines.join("\n") || desktopText("nodeOfWindow"), slower?.detail].filter(Boolean).join("\n") };
  })();

  /** A dialog over the whole window: a preview's view (drawn above the page) hides under it. */
  const overlayOpen = settingsOpen || menuOpen !== false || fileSearch !== null || scheduledOpen || extensions !== null || editingEnv || activityOpen || boardOpen || linkAsked !== null || continuing !== null || outputTarget !== null;
  const title = incognitoShown ? "Incognito question" : selected ? selected.thread.name || selected.thread.preview || (view === "ask" ? desktopText("newQuestion") : desktopText("newChat")) : view === "ask" ? (incognitoNext ? "New incognito question" : desktopText("newQuestion")) : "Ragon";
  /** What the header says: an open chat's name. The home screens have none, except that incognito always says so. */
  const headerTitle = selected || (view === "ask" && incognitoOn) ? title : null;
  const canCompose = canComposeHere({ view, hasThread: selected !== null, newCwd, project: startingProject });
  const placeholder = selected?.activeTurnId
    ? desktopText(prefs.followUp === "queue" ? "queueFollowUp" : "steerTurn")
    : view === "ask" ? desktopText("askPlaceholder") : desktopText("workPlaceholder");

  /** The desktop app's main windows have a row of their own over everything (TitleRow.tsx); a pop-out, a browser and the phone keep these in the header. */
  const titleRow = HOST === "electron" && !POPOUT;
  const navButtons = (
    <>
      {settingsOpen ? null : <button className="icon sidebar-toggle" aria-label={desktopText(prefs.sidebarHidden ? "showSidebar" : "hideSidebar")} title={`${desktopText(prefs.sidebarHidden ? "showSidebar" : "hideSidebar")} (${shortcutLabel("toggleSidebar")})`} onClick={commands.toggleSidebar}><Icon name="panelLeft" size={16} /></button>}
      <button className="icon nav-button" aria-label={desktopText("back")} title={`${desktopText("back")} (${shortcutLabel("back")})`} disabled={!places.canGoBack} onClick={commands.back}><Icon name="chevronLeft" size={16} /></button>
      <button className="icon nav-button" aria-label={desktopText("forward")} title={`${desktopText("forward")} (${shortcutLabel("forward")})`} disabled={!places.canGoForward} onClick={commands.forward}><Icon name="chevronRight" size={16} /></button>
    </>
  );

  return (
    <AccountKnown.Provider value={known}>
    <DesktopLanguage.Provider value={language.locale}>
    {titleRow ? (
      <TitleRow mac={macKeys()} onMenu={(name, x, y) => void bridge.appMenu(name, x, y).catch(notice)} onMaximize={() => void bridge.windowControl("maximize").catch(() => {})}>
        {navButtons}
      </TitleRow>
    ) : null}
    <div {...(language.locale ? adminLocaleAttributes(language.locale) : {})} className={`work view-${view}${POPOUT ? " popout sidebar-hidden" : ""}${drawer ? " drawer-open" : ""}${showWorkspaceTabs ? (prefs.layout === "tabs" ? " review-open tabs-full" : " review-open") : ""}${prefs.sidebarHidden ? " sidebar-hidden" : ""}${showDeskWorkspace ? " plain-work" : ""}`} data-selected-repo={selectedRepo ?? undefined} data-approval-requested={approvalRequested ? "1" : undefined} onContextMenu={(event) => {
      // In the desktop app the context menu is native, drawn by the main process
      // (desktop/electron/src/shell.ts); a browser keeps its own, which a phone needs to copy.
      // A file's path (DESKTOP §16 B14): one menu wherever it appears, in the app and in a browser.
      const named = pathOf(event.target);
      if (named && !window.getSelection()?.toString()) {
        event.preventDefault();
        setPathMenu({ x: event.clientX, y: event.clientY, path: named });
        return;
      }
      if (HOST !== "electron") return;
      event.preventDefault();
      const target = event.target as HTMLElement;
      const editable = target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement || target.isContentEditable;
      bridge.contextMenu(event.clientX, event.clientY, editable, window.getSelection()?.toString() ?? "").catch(() => {});
    }}>
      <aside className="sidebar" ref={chatsDrawer} tabIndex={-1} aria-label={desktopText("chats")}>
        {IN_EDITOR ? null : <SpaceRail spaces={spaces} onReview={!POPOUT && HOST === "electron" ? () => { setSettingsOpen(false); toggleReviewRef.current(); } : undefined} reviewActive={reviewShown && !settingsOpen} pinned={prefs.pinnedSpaces} homeActive={!settingsOpen && !scheduledOpen && extensions === null && !activityOpen} scheduledActive={!settingsOpen && scheduledOpen} customizeActive={!settingsOpen && !scheduledOpen && extensions !== null && extensions !== "explore"}
          onPin={(id) => updatePrefs({ pinnedSpaces: prefs.pinnedSpaces.includes(id) ? prefs.pinnedSpaces.filter((entry) => entry !== id) : [...prefs.pinnedSpaces, id] })}
          onHome={goHome} onScheduled={() => openSpace("scheduled")} onCustomize={() => openSpace("customize")} scheduledBadge={scheduledUnread}
          avatar={POPOUT ? null : (
            <AvatarMenu label={sharedText("admin.shell.en.name")} initial={profileFace?.name.slice(0, 1).toUpperCase() || "R"}
              name={profileFace?.name ?? desktopText("notSignedIn")}
              line={webProfile?.line ?? (account && accountFace.kind === "signedIn" && accountFace.role ? profileFace?.line ?? null : null)} primary={account ? primaryLine(account) : null}
              settingsKey={shortcutLabel("settings")} shortcutsKey={shortcutLabel("shortcuts")}
              onSettings={() => setSettingsOpen(true)} onShortcuts={commands.shortcuts} busy={signingOut} shownTheme={shownTheme} onToggleTheme={toggleTheme}
              onWhatsNew={() => window.open(`${DOCS_URL}releases/release-notes/`, "_blank", "noopener")} onGuide={() => window.open(DOCS_URL, "_blank", "noopener")}
              onElsewhere={account && !account.reachable && elsewhere ? { label: say(account.text, "SignInElsewhereAction"), open: elsewhere } : null}
              onLogOut={profileFace ? signOutNow : null} />
          )} />}
        {pageOpen ? <div className="sidebar-body" ref={setPageSide} /> : null}
        <div className="sidebar-body" hidden={pageOpen}>
        <div className="sidebar-header">
          {IN_EDITOR ? null : <AskWorkSwitch view={view} onPick={(next) => showView(destination.asks(), next)} keys={{ ask: shortcutLabel("viewAsk"), work: shortcutLabel("viewWork") }} />}
          {canOpenAdmin ? <button className="admin-enter" onClick={() => selectMode("admin")}>{sharedText("mode.admin")}</button> : null}
          <span className="spacer" />
          <TipButton label={desktopText(activitySide ? "hideActivity" : "viewActivity")} keys={shortcutLabel("activityView")} pressed={activitySide} icon="bell" className="bell-button" onClick={commands.activityView} />
          <TipButton label={sharedText("admin.audit.auditText.search")} keys={shortcutLabel("searchChats")} icon="search" onClick={() => setSearchOpen(true)} />
        </div>
        {POPOUT || IN_EDITOR ? null : <button className="nav-row explore-entry" onClick={() => { setDrawer(false); openExplore(); }}><Icon name="search" />{desktopText("explore")}</button>}
        {chosen.size ? (
          <SelectionBar count={chosen.size} projects={listedProjects} busy={choiceBusy}
            inProject={[...chosen].some((id) => Boolean(state.threads[id]?.thread.projectId && knownProjects.has(state.threads[id].thread.projectId!)))}
            onArchive={() => actOnChoice(archiveChosen)} onDelete={() => actOnChoice(deleteThreads)} onClear={() => setChoice(NO_CHOICE)}
            onMove={(projectId) => actOnChoice(async (ids) => {
              for (const id of ids) await moveToProject(id, projectId);
              return ids;
            })} />
        ) : null}
        {activitySide ? (
          <>
            <button className="nav-row new-thread-button" onClick={() => (view === "ask" ? newQuestion : newThread)(destination.asks())}><Icon name="squarePen" />{view === "ask" ? desktopText("newQuestion") : desktopText("newChat")}</button>
            <ActivitySidebar entries={attentionEntries} pinned={workThreads.filter((thread) => prefs.pinnedThreads.includes(thread.id))} scheduled={scheduledUnread} hidden={prefs.activityHidden}
              label={(thread) => (isAskThread(thread, askRoot) ? askTitle(thread) : workLabel(thread))}
              onToggleSection={(id) => updatePrefs({ activityHidden: prefs.activityHidden.includes(id) ? prefs.activityHidden.filter((entry) => entry !== id) : [...prefs.activityHidden, id] })}
              onOpen={(threadId) => {
                const thread = state.threads[threadId]?.thread;
                const front = destination.asks();
                if (thread) putView(front, isAskThread(thread, askRoot) ? "ask" : "work");
                void openThread(threadId, front);
              }}
              onOpenScheduled={() => openSpace("scheduled")} onMarkAllRead={markAllRead}
              onArchiveRead={() => void archiveChosen(attentionEntries.filter((entry) => entry.states.every((state) => state === "unread")).map((entry) => entry.thread.id))} />
          </>
        ) : view === "ask" ? (
          <>
            <div className="nav-line">
              <button className="nav-row new-question" onClick={() => newQuestion(destination.asks())}><Icon name="squarePen" />{desktopText("newQuestion")}</button>
              {bridge.incognito.available() ? <button className="icon quick-ask" aria-label={desktopText("askNotKept")} title={`${desktopText("askNotKept")} (${shortcutLabel("temporaryChat")})`} onClick={commands.temporaryChat}><Icon name="eyeOff" size={16} /></button> : null}
            </div>
            {pinnedHere.length ? (
              <>
                <h2 className="section-label">{desktopText("pinned")}</h2>
                {pinnedHere.map((thread) => threadRow(thread, askTitle(thread)))}
              </>
            ) : null}
            <h2 className="section-label">{desktopText("questions")}</h2>
            {readingRows}
            {chatsRead && asks.length === 0 ? <p className="empty small">{desktopText("noQuestions")}</p> : null}
            {asks.filter((thread) => !prefs.pinnedThreads.includes(thread.id)).map((thread) => threadRow(thread, askTitle(thread)))}
            <div className="section-head">
              {projectsHead}
              <button className="icon new-project-button" aria-label={sharedText("app.projectText.newTitle")} title={sharedText("app.projectText.newTitle")} onClick={() => setProjectDialog({ project: null })}><Icon name="plus" size={14} /></button>
            </div>
            {prefs.projectsOpen && listedProjects.length === 0 ? <p className="empty no-projects">{desktopText("noProjects")}</p> : null}
            {!prefs.projectsOpen ? null : listedProjects.map((project) => projectSection(project, askOfProject(project.id).filter((thread) => !prefs.pinnedThreads.includes(thread.id)), "ask"))}
          </>
        ) : (
          <>
            <div className="nav-line">
              <button className="nav-row new-thread-button" onClick={() => newThread(destination.asks())}><Icon name="squarePen" />{desktopText("newChat")}</button>
              <button className="icon quick-ask" aria-label={desktopText("quickQuestion")} title={`${desktopText("quickQuestion")} (${shortcutLabel("quickChat")})`} onClick={commands.quickChat}><Icon name="messageSquare" size={16} /></button>
            </div>
            <DrawerFiles
              host={HOST}
              open={drawer && narrow}
              view={view}
              cwd={selected ? workFolder : null}
              client={client}
              listen={listen}
              selected={paneActive?.kind === "file" ? paneActive.key.slice(5) : null}
              onOpen={(path) => openFile(path)}
              onClose={() => setDrawer(false)}
            />
            {pinnedHere.length ? (
              <section className="project pinned">
                <h2>{desktopText("pinned")}</h2>
                {pinnedHere.map((thread) => threadRow(thread, workLabel(thread)))}
              </section>
            ) : null}
            {naming ? (
              <input className="rename section-name" autoFocus value={naming.name} placeholder="The new section's name" aria-label="Section name"
                onChange={(event) => setNaming({ ...naming, name: event.target.value })}
                onBlur={() => setNaming(null)}
                onKeyDown={(event) => {
                  if (event.key === "Enter" && naming.name.trim()) {
                    toSection(naming.thread, "new", naming.name.trim());
                    setNaming(null);
                  }
                  if (event.key === "Escape") setNaming(null);
                }} />
            ) : null}
            {prefs.sections.map((section) => (
              <section key={section.id} className="project user-section">
                <h2>{section.name}</h2>
                {section.threads.map((id) => state.threads[id]?.thread).filter((thread): thread is Thread => Boolean(thread) && !prefs.pinnedThreads.includes(thread!.id)).map((thread) => threadRow(thread, workLabel(thread)))}
              </section>
            ))}
            {prefs.threadOrder === "chronological" ? (
              <section className="project chronological">
                <h2>{desktopText("byDate")}</h2>
                {chronological(workThreads.filter((thread) => !prefs.pinnedThreads.includes(thread.id) && !sectioned.has(thread.id))).map((thread) => threadRow(thread, `${workLabel(thread)} · ${folderName(projectFolder(thread, links))}`))}
              </section>
            ) : null}
            <div className="section-head">
              {projectsHead}
              <button className={`icon order-toggle${prefs.threadOrder === "chronological" ? " on" : ""}`} aria-pressed={prefs.threadOrder === "chronological"} aria-label={desktopText("chronological")}
                title={desktopText(prefs.threadOrder === "chronological" ? "listByProject" : "listByDate")}
                onClick={() => updatePrefs({ threadOrder: prefs.threadOrder === "chronological" ? "projects" : "chronological" })}><Icon name="clock" size={14} /></button>
              <button className="icon" aria-label={desktopText("addProject")} title={desktopText("addProject")} onClick={() => setProjectDialog({ project: null })}><Icon name="plus" size={14} /></button>
            </div>
            {readingRows}
            {sshProjectsEnabled ? (
              <button className="nav-row new-project-button" onClick={() => setSshProjectTenure(keeping.now)}><Icon name="folderTree" />Open SSH project</button>
            ) : null}
            {!prefs.projectsOpen || prefs.threadOrder === "chronological" ? null : listedProjects.map((project) => projectSection(project, workByProject.get(project.id) ?? [], "work"))}
            {!prefs.projectsOpen ? null : pinnedFirst(sidebarFolders, prefs.pinnedProjects, (project) => project.cwd)
              .filter((project) => project.threads.some((thread) => !prefs.pinnedThreads.includes(thread.id) && !sectioned.has(thread.id)) || folderStarts(project.cwd).length > 0 || (!byDate && prefs.pinnedProjects.includes(project.cwd))).map((project) => (
              <section key={project.cwd} className="project">
                <h2 title={project.cwd} {...dragHeader(`folder:${project.cwd}`)} onClick={() => newChatIn(destination.asks(), project.cwd)}>
                  <Icon name="folder" size={14} />{project.cwd.split(/[\\/]/).filter(Boolean).pop() ?? project.cwd}
                  <button className={`icon project-action${prefs.pinnedProjects.includes(project.cwd) ? " on" : ""}`} title={prefs.pinnedProjects.includes(project.cwd) ? "Unpin the project" : "Pin the project"} aria-label={prefs.pinnedProjects.includes(project.cwd) ? "Unpin the project" : "Pin the project"}
                    onClick={(event) => { event.stopPropagation(); pinProject(project.cwd); }}><Icon name="pin" size={12} /></button>
                  {HOST === "electron" && bridge.git.available() ? <button className="icon project-action" title="New permanent worktree: a project of its own, never cleaned up" aria-label="New permanent worktree"
                    onClick={(event) => { event.stopPropagation(); void permanentWorktree(project.cwd); }}><Icon name="gitFork" size={12} /></button> : null}
                </h2>
                {project.threads.filter((thread) => !prefs.pinnedThreads.includes(thread.id) && !sectioned.has(thread.id)).map((thread) => threadRow(thread, workLabel(thread)))}
                {startRows(folderStarts(project.cwd))}
              </section>
            ))}
            <section className="project recents">
              <div className="section-head">
                <h2 title={desktopText("recentsHint")}>
                  <button className="section-toggle" aria-expanded={prefs.recentsOpen} onClick={() => updatePrefs({ recentsOpen: !prefs.recentsOpen })}>
                    {desktopText("recents")}<Icon name={prefs.recentsOpen ? "chevronDown" : "chevronRight"} size={14} />
                  </button>
                </h2>
                <button className="icon" aria-label={desktopText("addChat")} title={desktopText("addChat")} onClick={() => newThread(destination.asks())}><Icon name="plus" size={14} /></button>
              </div>
              {prefs.recentsOpen ? recentThreads(workThreads, 5).map((thread) => threadRow(thread, workLabel(thread))) : null}
            </section>
          </>
        )}
        {view === "work" && permanentWorktrees.length > 0 ? (
          <section className="project permanent">
            <h2>Permanent worktrees</h2>
            {permanentWorktrees.map((checkout) => {
              const cwd = madePermanent[checkout] ?? prefs.permanentWorktreeCwds[checkout];
              return (
                <button key={checkout} className="thread" title={checkout} onClick={() => newChatIn(destination.asks(), typeof cwd === "string" ? cwd : checkout, true)}>
                  <span className="thread-label"><Icon name="gitFork" size={12} /> {checkout.split(/[\\/]/).slice(-2).join("/")}</span>
                </button>
              );
            })}
          </section>
        ) : null}
        <span className="sidebar-spacer" />
        {chatsRead && !POPOUT ? (
          <FirstSteps hidden={prefs.firstStepsHidden} collapsed={prefs.firstStepsCollapsed} settled={allThreads.length >= 5} onCollapse={(firstStepsCollapsed) => updatePrefs({ firstStepsCollapsed })} onClose={() => updatePrefs({ firstStepsHidden: true })} steps={[
            { id: "node", label: desktopText("stepNode"), done: servedModel !== null || monitor?.state === "ok" || monitor?.state === "degraded", run: () => { setSettingsPage(HOST === "electron" ? "connections" : "general"); setSettingsOpen(true); } },
            { id: "project", label: desktopText("stepProject"), done: serverProjects.length > 0, run: () => setProjectDialog({ project: null }) },
            { id: "ask", label: desktopText("stepAsk"), done: allThreads.some((thread) => isAskThread(thread, askRoot)), run: () => { const front = destination.asks(); showView(front, "ask"); newQuestion(front); } },
            { id: "work", label: desktopText("stepWork"), done: workThreads.length > 0, run: () => { const front = destination.asks(); showView(front, "work"); newThread(front); } },
          ]} />
        ) : null}
        <SidebarFoot node={nodeLine} airgapped={airgap ? { level: airgap.level, source: airgap.source } : null} advisor={advisor ? advisorLine(advisor, advising || Object.values(state.advisorRuns).includes(state.selected ?? ""), desktopText) : null}>
          <StatusButton lines={statusLines({
            working: workingCount(state), monitor: monitor ?? null, airgap: airgap ? { level: airgap.level, source: airgap.source } : null, usage,
            nextPrompt: contextCount,
            onCompress: selected ? () => startCompaction(selected.thread.id).catch(notice) : null,
          })} />
        </SidebarFoot>
        </div>
      </aside>
      <div className="backdrop" onClick={dismissDrawer} />

      <main className={`thread-pane${!selected && canCompose ? " home" : ""}${incognitoShown || (view === "ask" && !selected && incognitoOn) ? " incognito" : ""}`}>
        <header className="bar" onDoubleClick={() => HOST === "electron" && bridge.windowControl("maximize").catch(() => {})}>
          <button className="icon menu-toggle" ref={drawerTrigger} aria-label={desktopText("chats")} aria-expanded={drawer}
            onClick={() => drawer ? dismissDrawer() : setDrawer(true)}><Icon name="panelLeft" size={20} /></button>
          {titleRow ? null : navButtons}
          {selected && !incognitoShown ? <span className="title-icon" title={view === "work" ? selected.thread.cwd || undefined : undefined}><Icon name="folder" size={16} /></span> : null}
          {headerTitle ? <span className="title">{headerTitle}</span> : null}
          <span className="spacer" />
          {POPOUT ? <button className={`icon bar-action${onTop ? " active" : ""}`} aria-pressed={onTop} title="Keep this window above the others" aria-label="Always on top" onClick={() => void bridge.alwaysOnTop(!onTop).then(setOnTop).catch(notice)}><Icon name="pin" size={16} /></button> : null}
          {askFolder ? (
            // What the question made, beside the answer (DESKTOP_PARITY_CLAUDE §4.1): its folder's files.
            <button className={`icon bar-action ask-files${paneTree && tabsShown ? " active" : ""}`} aria-pressed={paneTree && tabsShown} aria-label="Files"
              title={`This question's files (${shortcutLabel("fileTree")})`} onClick={commands.fileTree}><Icon name="folderTree" size={16} /></button>
          ) : null}
          {askFolder && HOST === "electron" ? (
            <button className="icon bar-action ask-folder" aria-label="Open the folder" title="Open this question's folder in the file manager"
              onClick={() => void bridge.openFolder(askFolder).catch(notice)}><Icon name="folder" size={16} /></button>
          ) : null}
          {deskRoot ? (
            <DeskHeaderSwitch mode={deskMode} onToggle={() => updatePrefs({
              folderViews: withFolderView(prefsRef.current.folderViews, deskRoot, plainWork ? "code" : "files", deskSame),
            })} />
          ) : null}
          {plainWork && showWorkspaceTabs ? (
            <button type="button" className="link-button" onClick={() => setDeskDetails(null)}>Hide details</button>
          ) : null}
          {selected && view === "work" && (!plainWork || detailsOpen) && bridge.git.available(workFolder) ? (
            <WorktreeHeader link={selectedLink} branch={headerGit?.branch ?? null} head={headerGit?.head ?? null} inGit={Boolean(headerGit?.root)}
              canHandOff={!selected.activeTurnId} environment={environment}
              onCreateBranch={createBranch} branchPrefix={prefs.branchPrefix} onHandOff={(direction) => void handOff(direction)} onOpen={openFolder} onAction={runAction}
              chatRepo={chatRepoState} />
          ) : null}
          {view === "work" && !plainWork && prefs.pullRequests && bridge.prs.available() && composeRoot ? <button className={`icon bar-action${tabs.some((tab) => tab.kind === "prs") ? " active" : ""}`} title="Pull requests, through your GitHub CLI" aria-label="Pull requests" onClick={openPullRequests}><Icon name="gitPullRequest" size={16} /></button> : null}
          {selected && !incognitoShown ? (
            <ChatMenu keyOf={shortcutLabel} entries={chatMenuEntries({
              pinned: prefs.pinnedThreads.includes(selected.thread.id), cwd: selected.thread.cwd || null, canPopOut: HOST === "electron" && !POPOUT,
              canContinue: view === "ask" && !selected.thread.ephemeral,
              sections: view === "work" ? prefs.sections.map((section) => ({ id: section.id, name: section.name })) : [],
              inSection: prefs.sections.some((section) => section.threads.includes(selected.thread.id)),
              projects: listedProjects.filter((project) => project.id !== selected.thread.projectId).map((project) => ({ id: project.id, name: project.name })),
              inProject: Boolean(selected.thread.projectId && knownProjects.has(selected.thread.projectId)),
              on: {
                rename: () => setRenaming({ id: selected.thread.id, name: renameStart(selected.thread) }),
                pin: () => pin(selected.thread.id), sideChat: () => void sideChat(), fork: () => void fork(), schedule: () => setScheduledOpen(true),
                copyLink: () => copyLink(selected.thread.id),
                copyFolder: () => void copyText(selected.thread.cwd).then((done) => done && dispatch({ type: "notice", message: "Copied the working directory." })),
                copyId: () => void copyText(selected.thread.id).then((done) => done && dispatch({ type: "notice", message: "Copied the chat's ID." })),
                openWindow: () => void bridge.popOut(selected.thread.id).catch(notice), archive: () => void archive(selected.thread.id),
                markUnread: () => markUnread(selected.thread.id), recap: () => void savedRecap(selected.thread),
                export: (opener) => void bridge.homeFolder().catch(() => null).then((home) => setExporting({ thread: selected.thread, title, home, opener: opener ?? null })),
                continueInProject: () => setContinuing({ thread: selected.thread, label: title, busy: false }),
                toSection: (id) => toSection(selected.thread.id, id), toProject: (id) => void moveToProject(selected.thread.id, id),
                remove: () => void deleteThreads([selected.thread.id]),
              },
            })} />
          ) : null}
          {view === "work" && !plainWork ? <button className={`icon bar-action${reviewShown ? " active" : ""}`} title={`${desktopText("reviewHint")} (${shortcutLabel("reviewTab")})`} aria-label={desktopText("review")} aria-pressed={reviewShown} onClick={() => toggleReviewRef.current()}><Icon name="fileDiff" size={16} /></button> : null}
          {!selected && canCompose && !incognitoShown && !showWorkspaceTabs && !POPOUT && !IN_EDITOR ? <NewTabMenu {...newTab} iconSize={16} /> : null}
        </header>
        {HOST === "web" && view === "work" && selectedChatRepoThread && chatRepoState ? (
          <GitBar key={selectedChatRepoThread} thread={selectedChatRepoThread} cwd={workFolder} state={chatRepoState}
            onStateChange={(next) => { setChatRepoState(next); setGitTick((tick) => tick + 1); }} />
        ) : null}
        {lost ? (
          <div className="unreachable" role="alert">
            <Icon name="info" size={14} />
            <span>{state.server === "starting" ? primaryWait(state.stderr) ?? "Reconnecting to the node…" : "Can't reach the node. Your chats are kept; they come back when it answers."}</span>
            {state.server === "exited" ? <button className="link-button" onClick={() => void connect()}>Try again</button> : null}
            {elsewhere ? <button className="link-button" onClick={elsewhere}>{say(account?.text ?? {}, "SignInElsewhereAction")}</button> : null}
          </div>
        ) : null}
        {view === "work" ? (
          <ApprovalStrip
            host={HOST}
            approvalRequested={approvalRequested}
            requests={state.requests}
            threads={state.threads}
            selectedThreadId={selected?.thread.id ?? null}
            openThread={(threadId) => openThread(threadId, destination.asks())}
          />
        ) : null}

        {HOST === "electron" && updateVersion && !POPOUT ? (
          <div className="notice restore-notice" role="status">
            {withParts(desktopLine("updateAvailable", language.locale, { version: updateVersion }), { command: <code>ragon update</code> })}
            <button type="button" className="link-button" onClick={() => void copyText("ragon update").then((copied) => {
              notice(desktopText(copied ? "updateCommandCopied" : "copyFailed"));
            })}>{desktopText("copyUpdateCommand")}</button>
          </div>
        ) : null}
        <Toasts messages={state.notices} onDismiss={(index) => dispatch({ type: "dismissNotice", index })}
          kept={cutOffHandoffs} onDismissKept={(id) => {
            bridge.chatHandoff.dismiss(id)
              .then(() => setCutOffHandoffs((known) => known.filter((each) => each.id !== id)))
              .catch(notice);
          }} />
        {state.protocolErrors.length > 0 ? <div className="notice">The agent's server wrote something that is not a protocol message: {state.protocolErrors[state.protocolErrors.length - 1]}</div> : null}

        {selected && selectedLink?.handedOff && !selectedLink.previousRemoved ? (
          <div className="notice restore-notice" role="status">
            <span>{withParts(desktopText("handoffCopied"), {
              from: <code>{selectedLink.location === "local" ? selectedLink.cwd : selectedLink.sourceCwd}</code>,
              to: <code>{selectedLink.location === "local" ? selectedLink.sourceCwd : selectedLink.cwd}</code>,
            })}</span>
            {selectedLink.ignoredLeft !== undefined && <span>{desktopText("handoffIgnored").replace("{count}", String(selectedLink.ignoredLeft))}</span>}
            {selectedLink.keptFolder && <span>{withParts(desktopText("handoffKept"), { folder: <code>{selectedLink.keptFolder}</code> })}</span>}
            {selectedLink.location === "local" ? <button className="link-button" onClick={() => void removePreviousWorktree(selected.thread.id, selectedLink)}>
              {desktopText("removePreviousWorktree")}
            </button> : null}
          </div>
        ) : null}
        {missingWorktree && missingWorktree === selected?.thread.id ? (
          <div className="notice restore-notice">
            This thread's worktree was removed{selectedLink?.snapshot ? "; a snapshot of its work was kept" : ""}.
            <button className="link-button" onClick={() => void restoreWorktree()}>Restore</button>
          </div>
        ) : null}
        {findOpen ? (
          <div className="find-bar" role="search">
            <Icon name="search" size={14} />
            <input autoFocus value={findQuery} placeholder="Find in this chat" aria-label="Find in this chat" onChange={(event) => setFindQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") { event.preventDefault(); (event.shiftKey ? commands.findPrevious : commands.findNext)(); }
                if (event.key === "Escape") { event.preventDefault(); setFindOpen(false); }
              }} />
            <span className="find-count">{findQuery ? (findCount ? `${Math.min(findAt, findCount - 1) + 1} of ${findCount}${findCount === FIND_MATCH_LIMIT ? " (limit reached)" : ""}` : "none") : ""}</span>
            <button className="icon" aria-label="Previous match" onClick={commands.findPrevious}><Icon name="chevronLeft" size={14} /></button>
            <button className="icon" aria-label="Next match" onClick={commands.findNext}><Icon name="chevronRight" size={14} /></button>
            <button className="icon" aria-label="Close find" onClick={() => setFindOpen(false)}><Icon name="x" size={14} /></button>
          </div>
        ) : null}
        {rewind ? (
          <dialog className="dialog rewind-thread" aria-label="Rewind chat" aria-describedby="rewind-thread-detail"
            ref={(dialog) => { if (dialog && !dialog.open) dialog.showModal(); }}
            onCancel={() => setRewind(null)}>
            <header><h2>Rewind chat?</h2></header>
            <p id="rewind-thread-detail">Remove this turn from the conversation history.</p>
            <footer>
              <button type="button" onClick={() => setRewind(null)}>Cancel</button>
              <button type="button" className="primary" onClick={() => {
                setRewind(null);
                void rewindThread(rewind).catch(notice);
              }}>Rewind chat</button>
            </footer>
          </dialog>
        ) : null}
        <OpenFileContext.Provider value={view === "work" ? {
          open: (path, line) => {
            if (plainWork && selected) setDeskDetails(selected.thread.id);
            openFile(path, line);
          },
          cwd: selected?.thread.cwd ?? null,
          ask: false,
          viewChanges: openReview,
          ...(HOST !== "web" ? {
            browserModes: selected ? threadBrowserModes(selected.turns, airgap?.level === "on") : new Map<string, BrowserModeState>(),
            airgappedOn: airgap?.level === "on",
            codexHome: askRoot ? askRoot.replace(/[\\/]+ask[\\/]*$/, "") : null,
            scopeBucket: selected?.thread.id ?? null,
            readShot: async (rawPath: string) => {
              const codexHome = askRoot ? askRoot.replace(/[\\/]+ask[\\/]*$/, "") : null;
              if (!codexHome) return null;
              const vetted = vettedBrowserShotPath(rawPath, { codexHome, scopeBucket: selected?.thread.id ?? null });
              if (!vetted) return null;
              const answer = await client.request("fs/readFile", { path: vetted });
              return answer.dataBase64;
            },
          } : {}),
        } : askFolder ? {
          open: (path, line) => {
            if (insideFolder(path, askFolder)) openFile(path, line);
            else notice("Ask can only open files in this question’s folder.");
          },
          cwd: askFolder,
          ask: true,
        } : null}>
        <div className="turns" ref={turnsRef} onScroll={onTurnsScroll}>
          {incognitoShown || (view === "ask" && !selected && incognitoOn) ? (
            <div className="incognito-banner" role="note">
              <Icon name="eyeOff" size={16} />
              <span><strong>Incognito.</strong> This question is not saved: it stays out of your history, your memories and later searches. When you leave it (another question, a new one, Work, or closing Ragon), the question, its answers and its folder with every file in it are <strong>deleted for good</strong>; nothing can bring them back.</span>
            </div>
          ) : null}
          {info ? (
            <section className="info-panel" aria-label={info.title}>
              <header><strong>{info.title}</strong><button className="icon" aria-label={desktopText("close")} onClick={() => setInfo(null)}><Icon name="x" size={14} /></button></header>
              {info.body}
            </section>
          ) : null}
          {HOST === "web" && view === "work" && reposOpen ? (
            <ReposView
              selectedRepo={selectedRepo}
              onSelectRepo={setSelectedRepo}
              onClose={() => setReposOpen(false)}
              onOpenRepo={async (repo) => {
                // The repository is the place from the click on; one that opens after another place or chat was chosen is only listed.
                const front = destination.asks();
                const claim = destination.begin(front, `The repository ${repo} is still being opened. Your message is kept: send it again in a moment.`);
                select(front, null);
                try {
                  const { opened, thread } = await openRepoForWork(repo, {
                    servedModel,
                    existingThreads: Object.values(stateRef.current.threads).map((entry) => entry.thread),
                    request: (method, params) => client.request(method, (method === "thread/start" ? { ...params, ...windowToolFields() } : params) as never) as Promise<{ thread: Thread }>,
                  });
                  loader.markLoaded(thread.id);
                  const counted = claim.resolve({ folder: opened.cwd });
                  if (counted) setReposOpen(false);
                  showOpened(thread, front);
                  setGitTick((tick) => tick + 1);
                } catch (error) {
                  claim.fail(`The repository ${repo} could not be opened.`);
                  throw error;
                }
              }}
            />
          ) : null}
          {!known && incognitoShown ? null : selected ? selected.turns.map((turn, index) => (
            <Turn key={turn.id} turn={turn} waitingCommands={waitingCommands} last={index === selected.turns.length - 1} commandOutput={plainWork && detailsOpen ? "running" : prefs.commandOutput} plain={plainWork && !detailsOpen}
              onFork={selected.thread.ephemeral ? null : (where) => void forkFrom(turn, where)}
              onRevert={composerHere && (!IN_EDITOR || !selected.activeTurnId) ? () => {
                if (IN_EDITOR) setRewind({ threadId: selected.thread.id, turnId: turn.id });
                else void revertTurn(turn).catch(notice);
              } : null}
              onUndo={IN_EDITOR && composerHere && !selected.activeTurnId
                ? () => void bridge.undoEditorFiles(selected.thread.id, turn.id).catch(notice) : undefined}
              onEdit={!selected.activeTurnId && index === selected.turns.length - 1 ? () => void editPrevious() : null}
              onOpenOutput={(itemId) => setOutputTarget({ threadId: selected.thread.id, itemId })}
              versions={versionsAt(prefs.messageVersions, selected.thread.id, index)} onVersion={(threadId) => void openThread(threadId, destination.asks())} />
          )) : view === "ask" ? (
            startingProject ? (
              <ProjectPage key={startingProject.id} project={startingProject} title={askTitle} notice={notice} knowledgeChanges={knowledgeChanges} docsSearchAvailable={docsSearchAvailable}
                questions={askThreads(Object.values(state.threads).map((entry) => entry.thread), askRoot).filter((thread) => thread.projectId === startingProject.id)}
                onOpen={(id) => void openThread(id, destination.asks())} onEdit={() => setProjectDialog({ project: startingProject })} onLeave={() => destination.leaveProject(destination.asks())} />
            ) : <div className="empty ask-empty">
              <RagonMark size={56} />
              <h1 title={desktopText(airgap?.level === "on" ? "askWithoutProjectOffline" : "askWithoutProject")}>{sharedText("admin.ask.title")}</h1>
            </div>
          ) : activeCloudTask ? (
            <CloudTaskView
              task={activeCloudTask}
              onUpdate={updateCloudTask}
              onNewChat={() => newThread(destination.asks())}
              notice={notice}
            />
          ) : (
            <div className="empty ask-empty work-empty">
              <RagonMark size={56} />
              <h1>{desktopText("workWelcome")}</h1>
              {startingProject ? <p>{startingProject.name}{primaryFolder(startingProject) ? ` (${primaryFolder(startingProject)})` : ""}</p> : newCwd ? <p>{newCwd}</p> : null}
            </div>
          )}
          {automationRun && view === "work" && selected?.thread.id === automationRun.run.thread_id ? (
            <AutomationRunBanner key={automationRun.run.run_id} run={automationRun.run} automation={automationRun.automation} cwd={workFolder} notice={notice}
              onRunUpdated={(run) => setAutomationRun((shown) => (shown?.run.run_id === run.run_id ? { ...shown, run } : shown))}
              onOpenScheduled={() => setScheduledOpen(true)} onDismiss={() => setAutomationRun(null)} />
          ) : null}
          {selected && view === "work" && bridge.host() === "electron" ? (
            <NightCards key={selected.thread.id} ids={tasksOf(prefs.nightThreads, selected.thread.id)} cwd={workFolder} notice={notice}
              onOpenResult={(id) => { setScheduledRun(id); setScheduledOpen(true); }} />
          ) : null}
          {selected && !agentsHidden ? (
            <SubagentsPanel agents={subagents(state, selected.thread.id)} working={(id) => isWorking(state, id)}
              onOpen={(id) => void openThread(id, destination.asks())} onStop={(id) => void stopSubagent(id)}
              onClose={() => setAgentsHidden(true)} />
          ) : null}
          <PauseLine view={selected ?? undefined} />
          {otherRequests > 0 ? <div className="notice">{otherRequests} other chat(s) are waiting for an answer.</div> : null}
        </div>
        {/* Approvals sit above the composer, outside the scrolling stream (spec R27), where the reader is looking. */}
        {threadRequests.map((request) => {
          // The plain view words Codex's own command and file approvals; every other request keeps the developer card.
          const phoneRepo = HOST === "web" && isChatRepoCwd(state.threads[request.threadId ?? ""]?.thread.cwd ?? selected?.thread.cwd ?? null);
          // A phone checkout keeps the developer card: it offers only once-only answers there.
          // So does a request the shared list cannot show whole: that card says so and offers no Allow.
          const item = askedOf(request);
          const plain = desk.approvals && deskRoot && !phoneRepo ? plainApproval(request.method, request.params, deskRoot, fileChangePaths(seenOf(request)), airgap?.level === "on", { item, undoCovered: false, offerDeny: prefs.shellApprovalDeny }) : null;
          return (
            // Mirrored read-only while another window holds the thread's composer: that window answers.
            <div key={`${tenure}/${JSON.stringify(request.id)}`} className={composerHere ? "approval-host" : "approval-host mirrored"} inert={!composerHere} {...(known ? {} : outOfSight)}>
              {plain ? <DeskApprovalCard view={plain} onAnswer={(decision) => answer(request, { decision })} /> : (
                <Approval
                  request={request}
                  item={item}
                  airgappedOn={airgap?.level === "on"}
                  defaultCwd={state.threads[request.threadId ?? ""]?.thread.cwd ?? selected?.thread.cwd ?? null}
                  userConfig={userConfig}
                  requirements={configRequirements}
                  phoneRepo={phoneRepo}
                  browserCards={HOST !== "web" && view !== "ask"}
                  offerDeny={prefs.shellApprovalDeny}
                  onAnswer={(result) => answer(request, result)}
                />
              )}
            </div>
          );
        })}
        <PositionRail container={turnsRef} count={selected ? selected.turns.reduce((sum, turn) => sum + turn.items.filter((item) => item.type === "userMessage").length, 0) : 0} chat={selected?.thread.id ?? null} />
        </OpenFileContext.Provider>

        {view === "work" && !selected && !activeCloudTask && HOST === "electron" ? (
          newChoice.mode === "worktree" && newBranches && bridge.git.available() ? (
            <NewThreadOptions hideMode choice={newChoice} onChange={pickChoice} branches={newBranches} environments={newEnvs} />
          ) : newChoice.mode === "cloud" ? (
            <NewThreadOptions hideMode choice={newChoice} onChange={pickChoice} branches={newBranches} environments={newEnvs} cloudEnvironments={cloudEnvs} />
          ) : null
        ) : null}
        {(() => {
          const live = selected?.activeTurnId ? selected.turns.find((turn) => turn.id === selected.activeTurnId)?.checklist : null;
          return live && !plainWork ? <LiveChecklist checklist={live} /> : null;
        })()}
        {(() => {
          // Name the other thread working in this checkout and let the user open it.
          if (view !== "work" || HOST !== "electron" || !bridge.git.available()) return null;
          const others = (checkoutClash && checkoutClash.thread === selectedId && checkoutClash.folder === workFolder ? checkoutClash.others : [])
            .filter((id) => state.threads[id] && isWorking(state, id));
          if (!others.length) return null;
          const inWorktree = selected ? selectedLink?.location === "worktree" : newChoice.mode === "worktree" || newChoice.mode === "cloud";
          if (inWorktree) return null;
          const first = state.threads[others[0]].thread;
          return (
            <div className="checkout-clash" role="status">
              <Icon name="info" size={14} />
              <span>{others.length === 1 ? <>Another chat is working in this checkout: <strong>{workLabel(first)}</strong>.</> : <>{others.length} other chats are working in this checkout, among them <strong>{workLabel(first)}</strong>.</>} Two chats changing the same files can undo each other's work.</span>
              <span className="spacer" />
              <button className="link-button" onClick={() => void openThread(first.id, destination.asks())}>Open it</button>
              {selected ? (
                <button disabled title={handOffBusy}>Hand off to a worktree</button>
              ) : (
                <button onClick={() => pickChoice((choice) => ({ ...choice, mode: "worktree" }))}>Start it in a worktree</button>
              )}
            </div>
          );
        })()}
        {selected ? (
          <GoalRow key={`${tenure}/${selected.thread.id}`} goal={state.goals[selected.thread.id] ?? null} editing={goalEditing} setEditing={setGoalEditing}
            onSet={(objective) => setGoal({ objective, status: "active" })} onStatus={(status) => setGoal({ status })} onClear={clearGoal} />
        ) : null}
        {view === "work" && browserCard ? (
          <BrowserFirstRunCard note={browserCard} onDismiss={() => updatePrefs({ browserFirstRunSeen: withSeen(prefs.browserFirstRunSeen, browserCard.key) })} />
        ) : null}
        {canCompose && !selected && !(view === "work" && activeCloudTask) ? (
          <StartRow
            mode={view === "work" && !selected && HOST === "electron" && (Boolean(newBranches && bridge.git.available()) || cloudEnvs.length > 0 || newChoice.mode === "cloud" || !optionsRead) ? newChoice.mode : null}
            worktree={Boolean(view === "work" && !selected && newBranches && HOST === "electron" && bridge.git.available())}
            onMode={(mode) => pickChoice({ ...newChoice, mode, cloudEnvironment: null })}
            cloudEnvironments={view === "work" && HOST === "electron" ? cloudEnvs : []}
            cloudEnvironment={newChoice.mode === "cloud" ? newChoice.cloudEnvironment ?? null : null}
            cloudTasks={view === "work" && HOST === "electron" ? cloudTasks.tasks : []}
            onCloudTask={openCloudTask}
            onMoreCloudTasks={view === "work" && HOST === "electron" && cloudTasks.cursor !== null ? () => olderCloudTasks(cloudTasks.cursor!) : null}
            cloudError={view === "work" && HOST === "electron" ? cloudError : null}
            onCloudEnvironment={(env) =>
              pickChoice((current) => ({
                ...current,
                mode: "cloud",
                cloudEnvironment: env,
              }))
            }
            onLocation={findCloud}
            projects={listedProjects.map((project) => ({ id: project.id, name: project.name, hasFolder: primaryFolder(project) !== null }))}
            project={startingProject ? { id: startingProject.id, name: startingProject.name, hasFolder: primaryFolder(startingProject) !== null } : null}
            folder={view === "work" ? newCwd : ""}
            onChoose={(id) => {
              const chosen = listedProjects.find((project) => project.id === id);
              if (chosen) destination.choose(destination.asks(), placeOf(chosen, view));
            }}
            onNewProject={() => setProjectDialog({ project: null })}
            onNewTaskInFolder={view === "work" && bridge.git.available() ? () => setTaskFolderOpen(true) : undefined}
            needsFiles={looksLikeFilesTask(draft)}
            onAddFolder={() => {
              if (startingProject) void addProjectFolder(startingProject);
              // Only the desktop app has a folder chooser, and choosing one moves to Work: elsewhere a new project brings the folder.
              else if (HOST === "electron" && view === "work") void openFolderDialog();
              else setProjectDialog({ project: null });
            }} />
        ) : null}
        {canCompose && fallbackLine ? <p className="turn-note model-fallback" role="status">{fallbackLine}</p> : null}
        {canCompose && listedUnsent.length > 0 ? (
          <div className="queue unsent" role="group" aria-label="Messages that were not sent">
            {listedUnsent.map((message) => <UnsentRow key={message.id} message={message} words={drafts[unsentKeyOf(message.id, message.tenure)] ?? ""} files={attachedTo[unsentKeyOf(message.id, message.tenure)] ?? NO_FILES}
              project={serverProjects.find((project) => project.id === message.place.project)?.name ?? message.projectName} missing={message.gone ?? missingFor(message)}
              onTakeUp={() => takeUp(message)} onDrop={() => dropUnsent(message)}
              onUseHere={!selected && view === message.view && !(view === "work" && activeCloudTask) ? () => useHere(message) : null} />)}
          </div>
        ) : null}
        {known ? null : (
          <div className="composer-mirror" role="status">
            <span>{ACCOUNT_HIDDEN}</span>
            <span className="spacer" />
            {composerHere && selected?.activeTurnId ? <button className="link-button" onClick={stop}>{sharedText("admin.sidecars.sidecarsText.stop")}</button> : null}
            <button className="link-button" onClick={() => void readAccount(true)}>Try again</button>
          </div>
        )}
        {canCompose && !composerHere && selected ? (
          // Another window holds this thread's composer (several windows, §13): this one follows the thread read-only.
          <div className="composer-mirror" role="status">
            <span>This chat's composer is in another window. This one follows the chat, read-only.</span>
            <span className="spacer" />
            <button className="link-button" onClick={() => void bridge.windows.showThread(selected.thread.id).catch(notice)}>Go to that window</button>
            <button className="primary" onClick={() => void bridge.windows.take(selected.thread.id).then(onWindowsState).catch(notice)}>Use the composer here</button>
          </div>
        ) : canCompose && !(view === "work" && !selected && activeCloudTask) ? (
          <Composer key={tenure} away={!known}
            draft={draft} setDraft={setDraft} placeholder={placeholder}
            prediction={known && selected && !selected.activeTurnId ? suggestions[selected.thread.id]?.[0] ?? null : null}
            running={Boolean(selected?.activeTurnId)} sending={sending}
            enterBehaviour={prefs.enterBehaviour} followUp={compactTurn ? "queue" : prefs.followUp} queueOnly={compactTurn}
            root={view === "work" ? composeRoot : null}
            browser={view === "work" && browserComposer !== null ? browserState(browserNote !== null && browserComposer === false, browserSwitchable, selected?.thread.id ?? null, browserChats, sendsAsAsk, browserComposer === true && airgap !== null && airgap.level !== "off") : null}
            context={{ view, hasThread: selected !== null }} contextCount={contextCount}
            history={known ? promptHistory : NOT_RECALLED} threadTexts={known ? userTexts(selected) : []}
            attachments={attachments} onRemoveAttachment={removeFile}
            queue={queue}
            onSteerQueued={(item) => selected && steerQueued(client, selected.thread.id, selected.activeTurnId, item).then(() => refreshQueue(selected.thread.id)).catch(notice)}
            onDropQueued={(item) => selected && dropQueued(client, selected.thread.id, item).then(() => refreshQueue(selected.thread.id)).catch(notice)}
            onEditQueued={async (item, text) => {
              if (!selected) return;
              try {
                await updateQueued(client, selected.thread.id, item, text);
                refreshQueue(selected.thread.id);
              } catch (error) {
                notice(error);
                throw error;
              }
            }}
            onMoveQueued={(item, by) => {
              const order = selected ? movedQueue(queue.map((entry) => entry.id), item.id, by) : null;
              if (selected && order) reorderQueued(client, selected.thread.id, order).then(() => refreshQueue(selected.thread.id)).catch(notice);
            }}
            approvalOpen={threadRequests.length > 0} onApprovalKey={(key) => void answerByKey(key)}
            onSend={(text, mode) => void send(text, mode)} onStop={stop} onEditPrevious={() => void editPrevious()}
            onCommand={(command) => {
              const refused = refusal.current();
              if (!refused) return void runCommand(command);
              // The composer has let go of the typed command: it comes back.
              setDraft(draft);
              notice(refused);
            }}
            onFiles={onFiles} onPaste={onPaste}
            searchFiles={searchFiles} skills={rootSkills}
            leading={<>
            {editorContext && (
              <button type="button" className="chip editor-context-chip" aria-label="Editor context" aria-pressed={includeEditorContext}
                onClick={() => setIncludeEditorContext((shown) => !shown)}>
                {[chipSummary(editorContext), editorContext.file].filter(Boolean).join(" · ")}
              </button>
            )}
            {remoteHandoff && view === "work" ? (
              <details className="composer-run-location">
                <summary>Run location</summary>
                <div className="menu" aria-label="Run location">
                  <button type="button" disabled={handoffBusy || !selected || selected.thread.ephemeral || !headerGit?.root}
                    onClick={() => void transferChat("send")}>Hand off</button>
                  <button type="button" disabled={handoffBusy} onClick={() => void transferChat("receive")}>Open handoff</button>
                </div>
              </details>
            ) : null}
            <input ref={fileInput} type="file" multiple hidden onChange={(event) => {
              const picked = Array.from(event.target.files ?? []);
              if (view === "ask") addFiles(picked);
              else workFiles(picked);
              event.target.value = "";
            }} />
            {view === "ask" ? null : (
              <PermissionPicker choices={choices} value={shownPermissions} onChange={chooseProfile}
                onLearn={() => setInfo({ title: desktopText("permissions"), body: <PermissionsInfo choices={choices} profile={shownPermissions} onChoose={(id) => { chooseProfile(id); setInfo(null); }} /> })} />
            )}
            </>}
            incognito={view === "ask" && !selected && bridge.incognito.available() ? { on: incognitoOn, toggle: switchIncognito } : null}
            onAttach={() => fileInput.current?.click()}
            plugins={plugins.map((plugin) => ({ id: plugin.id, label: plugin.label, onPick: () => setDraft((text) => `${text}${text && !/\s$/.test(text) ? " " : ""}@${plugin.token} `) }))}
            onWorkInProject={() => setProjectDialog({ project: null })}
            trailing={<>
            {canDictate ? (
              <button className={`icon mic${dictation === "recording" ? " recording" : ""}`} onClick={() => void toggleDictation()}
                disabled={dictation === "transcribing"} aria-pressed={dictation === "recording"}
                title={dictation === "recording" ? desktopText("dictationStop") : dictation === "transcribing" ? desktopText("writingDown") : desktopText("dictateHint")}
                aria-label={dictation === "recording" ? desktopText("stopDictation") : desktopText("dictate")}>{dictation === "transcribing" ? "…" : <Icon name="mic" size={18} strokeWidth={2.25} />}</button>
            ) : null}
            </>}
            onVoice={canDictate && dictation === "idle" ? () => void toggleDictation() : null}
            models={pickerModels} model={chosenModel ?? servedModel} effort={effort} recentModels={prefs.recentModels}
            picker={picker} setPicker={setPicker} onPick={pickModel}
            plan={planAvailable ? planning.has(planKey) : null} onTogglePlan={togglePlan}
          />
        ) : null}
        {prefs.bottomPanel && (!plainWork || detailsOpen) && view === "work" && HOST === "electron" && bridge.git.available() ? (
          <BottomPanel tasks={tasks} environment={environment} problems={shownEnvs?.problems ?? []} project={envProject}
            terminals={terminals.filter((entry) => entry.threadId === (selected?.thread.id ?? null) && !tabbedTerminals(tabs).has(entry.processId))} hub={hub} front={front}
            onNewTerminal={() => openTerminal()} onCloseTerminal={closeTerminal} onSendToThread={sendTerminal}
            onRun={runAction} onStop={(id) => void bridge.stopTask(id).catch(notice)}
            onClose={(id) => setTasks((list) => list.filter((task) => task.id !== id))}
            onEdit={() => setEditingEnv(true)} onHide={() => updatePrefs({ bottomPanel: false })}
          />
        ) : null}
        {side ? (
          <SideChat title={side.title} recapped={side.recap.length} messages={sideMessages(state.threads[side.id] ?? null)} running={Boolean(state.threads[side.id]?.activeTurnId)}
            keepDisabled={side.keeping} onSend={sendSide} onKeep={() => void keepSide()} onClose={() => void closeSide()} />
        ) : null}
      </main>
      {editingEnv && envProject ? (
        <EnvironmentEditor project={envProject} initial={environment} onClose={() => setEditingEnv(false)}
          onSave={(edited) => bridge.writeEnvironment(envProject, edited).then(() => setEditingEnv(false)).catch(notice)} />
      ) : null}
      {showDeskWorkspace && deskRoot && selected ? (
        <DeskWorkspace key={JSON.stringify([selected.thread.id, deskRoot])} root={deskRoot} turns={selected.turns}
          initialEntries={deskStart?.id === selected.thread.id && deskStart.cwd === deskRoot ? deskStart.entries : undefined}
          turnDiff={lastTurnDiff(selected)} client={client} listen={listen} editor={prefs.editor} notice={notice}
          detailsOpen={detailsOpen} onToggleDetails={() => {
            if (!detailsOpen && prefs.layout === "tabs") updatePrefs({ layout: "split" });
            setDeskDetails(detailsOpen ? null : selected.thread.id);
          }}
          onMention={(path) => setDraft((text) => `${text}${text && !text.endsWith(" ") ? " " : ""}@${path} `)}
          undoAvailable={desk.undo && !selected.activeTurnId}
          onOpenTerminal={bridge.git.available() ? () => openTerminal("Terminal", null, "panel") : null} />
      ) : null}
      {taskFolderOpen && view === "work" && !selected ? (
        <TaskFolderDialog client={client} notice={notice} onClose={() => setTaskFolderOpen(false)}
          onAsk={(useDefault) => useDefault
            ? destination.begin(destination.asks(), "The folder for this task is still being made. Your message is kept: send it again in a moment.")
            : destination.offer(destination.watch())}
          onPick={(folder, claim) => {
            setTaskFolderOpen(false);
            // A place chosen while the folder was made or picked stays, and so does its mode (#3874).
            if (!claim.resolve({ folder })) return;
            modeKnown.current.picked = true;
            setNewChoice((choice) => ({ ...choice, mode: "local", cloudEnvironment: null }));
            document.querySelector<HTMLTextAreaElement>(".composer textarea:not(.queued-edit)")?.focus();
          }} />
      ) : null}
      {showWorkspaceTabs ? (
        <TabArea tabs={paneTabs} active={paneActive?.key ?? null} onSelect={setActiveTab} onClose={(key) => {
          const tab = tabs.find((entry) => entry.key === key);
          if (tab) closedSurfaces.close(surfaceOf(tab));
          if (tab?.kind === "terminal") closeTerminal(tab.processId);
          closeTabKey(key);
        }}
          onNewTab={newTab}
          workspaceLayout={prefs.layout} setWorkspaceLayout={(layout) => updatePrefs({ layout })}
          treeShown={paneTree} onToggleTree={composeRoot ? () => (view === "ask" ? setAskTree : setTreeShown)((shown) => !shown) : null}
          tree={paneTree && composeRoot ? (
            <FileTree root={composeRoot} client={client} listen={listen} selected={paneActive?.kind === "file" ? paneActive.key.slice(5) : null}
              onOpen={(path) => openFile(path)} onClose={() => (view === "ask" ? setAskTree : setTreeShown)(false)} />
          ) : null}
          render={(tab) => tab.kind === "terminal" ? (
            <TerminalSurface session={terminals.find((entry) => entry.processId === tab.processId)} hub={hub} processId={tab.processId} visible={paneActive?.key === tab.key} focus={front?.id === tab.processId ? front.tick : 0} />
          ) : tab.kind === "prs" ? (
            <Kept key={tenure}><PullRequestsTab root={composeRoot} thread={selected?.thread.id ?? null} notice={notice} airgapOn={airgap?.level === "on"} draftDefault={prefs.draftPullRequests}
              describe={(root, title, diff) => pullRequestDescription(client, listen, root, chosenModel ?? servedModel, diff, title, prefs.pullRequestPrompt ?? undefined)}
              onCompose={(text) => setDraft((draft) => (draft.trim() ? `${draft.trimEnd()}\n\n${text}` : text))} /></Kept>
          ) : tab.kind === "preview" ? (
            <Kept key={tenure}><PreviewTab id={tab.id} url={tab.url} thread={selected?.thread.id ?? null} cwd={composeRoot} devTools={prefs.previewDevTools}
              visible={known && tabsShown && tab.key === paneActive?.key && !overlayOpen}
              layoutKey={`${prefs.layout}|${prefs.sidebarHidden}|${prefs.fontScale}|${treeShown}|${prefs.bottomPanel}|${tabs.length}`}
              onTitle={(title, url) => setTabs((list) => list.map((entry) => (entry.key === tab.key && entry.kind === "preview" ? { ...entry, title, url: url || entry.url } : entry)))}
              onAlways={(site, choice) => updatePrefs({ previewSites: { ...prefsRef.current.previewSites, [site]: choice } })}
              onComment={(text) => setDraft((draft) => (draft.trim() ? `${draft.trimEnd()}\n\n${text}` : text))}
              onShortcut={(action) => commands[action === "closeTab" ? "closeTab" : action === "previewOpen" ? "previewOpen" : ""]?.()}
              notice={notice} /></Kept>
          ) : tab.kind === "review" ? (
            <Kept key={tenure}><ReviewPane
              cwd={composeRoot} threadId={selected?.thread.id ?? null}
              turnDiff={reviewTurn?.diff ?? null} findings={reviewFindings}
              turnDiffUnavailable={reviewTurn?.items.some((item) => item.type === "commandExecution")}
              airgapOn={airgap?.level === "on"}
              layout={prefs.diffLayout} setLayout={(diffLayout) => updatePrefs({ diffLayout })}
              editor={prefs.editor} setEditor={(editor) => updatePrefs({ editor })}
              refreshKey={turnsDone(selected)}
              onRefresh={selectedChatRepoThread ? () => setGitTick((tick) => tick + 1) : undefined}
              onComments={(comments) => setDraft((text) => (text.trim() ? `${text.trimEnd()}\n\n${comments}` : comments))}
              onRevertTurn={!IN_EDITOR && composerHere && selected && selected.turns.length > 0 && !selected.activeTurnId ? () => {
                void revertTurn(selected.turns[selected.turns.length - 1]).catch(notice);
              } : null}
              generateMessage={(root, diff) => commitMessage(client, listen, root, chosenModel ?? servedModel, diff, prefs.commitPrompt ?? undefined)}
              forcePushDefault={prefs.forcePush}
              notice={notice}
              onOpenFile={openFile}
            /></Kept>
          ) : (
            artifactKind(tab.path) && !tab.line ? (
              <ArtifactView path={tab.path} line={tab.line} root={composeRoot} client={client} listen={listen} editor={prefs.editor} notice={notice}
                downloadHref={HOST === "web" && view === "ask" && selected && !selected.thread.ephemeral && airgap?.level !== "on" ? askDownloadHref(selected.thread, tab.path) : undefined}
                onMention={(path) => setDraft((text) => `${text}${text && !text.endsWith(" ") ? " " : ""}@${path} `)} onOpenFile={(path) => openFile(path)}
                onPreview={bridge.preview.available() ? (path) => openPreview(path) : undefined} />
            ) : (
              <FileView path={tab.path} line={tab.line} root={composeRoot} client={client} listen={listen} editor={prefs.editor} notice={notice}
                downloadHref={HOST === "web" && view === "ask" && selected && !selected.thread.ephemeral && airgap?.level !== "on" ? askDownloadHref(selected.thread, tab.path) : undefined}
                onMention={(path) => setDraft((text) => `${text}${text && !text.endsWith(" ") ? " " : ""}@${path} `)} />
            )
          )}
        />
      ) : null}
      {continuing ? (
        <ContinueDialog question={continuing.label} targets={continueTargets(serverProjects)} busy={continuing.busy} onPick={(target) => void continueQuestion(target)} onClose={() => { destination.asks(); setContinuing(null); }} />
      ) : null}
      {linkAsked ? (
        <LinkDialog url={linkAsked.url} airgappedOn={linkAsked.airgappedOn} notice={notice} onClose={() => setLinkAsked(null)}
          onOpen={() => {
            const { url, thread } = linkAsked;
            setLinkAsked(null);
            bridge.openWebLink(url, thread).catch((error: unknown) => notice(`The link was not opened: ${error instanceof Error ? error.message : String(error)}`));
          }} />
      ) : null}
      {settingsOpen ? <SettingsDialog key={tenure} account={account} onPrimary={(choice, kind) => setPrimaryAsked({ choice, kind })} projectFolders={projects(state, askRoot, (thread) => projectFolder(thread, links)).map((project) => project.cwd).filter(Boolean)} profile={profileFace} reviewSettings={reviewSettings} language={language.locale ? language : undefined} customize={{ client, listen, cwd: composeRoot, airgapped: airgap?.level === "on" }} page={settingsPage} setPage={setSettingsPage} connection={connection} setConnection={setConnection} prefs={prefs} onChange={updatePrefs} onClose={() => { setConnection(undefined); setSettingsOpen(false); }} worktrees={wtSettings} onWorktree={(key, value) => void writeWorktreeSetting(key, value)}
        listArchived={listArchived} unarchive={unarchiveThread} notice={notice}
        removedProjects={serverProjects.filter(isRemoved)} restoreProject={(project) => void setProjectMetadata(project, { [REMOVED_KEY]: null }, `Restore ${project.name}`)}
        readConfig={readConfig} writeConfig={async (keyPath, value) => {
          await writeConfig(keyPath, value);
          if (keyPath === "features.desk_work") readConfig().then(setUserConfig).catch(() => setUserConfig(null));
          if (keyPath === "features.agent_message_board" || keyPath === "features.multi_agent_v2") readConfig().then((config) => setBoard({ on: boardOn(config), sqliteHome: sqliteHome(config) })).catch(() => {});
        }}
        memoryStatus={memoryStatus} resetMemories={resetMemories} /> : null}
      {scheduledOpen ? (
        <ScheduledView key={tenure} sidebar={pageSide} projects={projects(state, askRoot, (thread) => projectFolder(thread, links)).map((project) => project.cwd)} defaultProject={workFolder ?? null}
          seen={prefs.nightSeen} onSeen={(at) => { updatePrefs({ nightSeen: at, nightRead: [] }); setNightUnseen(0); }}
          read={prefs.nightRead} onRead={(id) => { if (!prefsRef.current.nightRead.includes(id)) updatePrefs({ nightRead: markRead(prefsRef.current.nightRead, id) }); }} onClose={() => { setScheduledOpen(false); setScheduledRun(null); }} notice={notice}
          fromThread={selected && view === "work" ? { title: workLabel(selected.thread), context: threadContext(selected) } : null}
          onOpenThread={(threadId) => { const front = destination.asks(); showView(front, "work"); void openThread(threadId, front); }}
          automations={scheduledView ? (
            <Kept note><AutomationsPanel key={automationAsked ? `asked-${automationAsked.run ?? ""}` : "panel"} projects={projects(state, askRoot, (thread) => projectFolder(thread, links)).map((project) => project.cwd)}
              defaultProject={workFolder ?? null} openCreate={automationAsked?.run === null} openRun={automationAsked?.run}
              permissions={automationPermissions} onOpenRun={(run, automation) => openAutomationRun(run, automation, destination.asks())} onRuns={automationRunsChanged} notice={notice} /></Kept>
          ) : /Linux/.test(navigator.userAgent) ? null : <SavedAutomationsNote />}
          openRun={scheduledRun} onQueued={(said) => { if (selected && view === "work") updatePrefs({ nightThreads: tieTask(prefsRef.current.nightThreads, said, selected.thread.id) }); }} />
      ) : null}
      {syncedOpen && synced.status ? <Kept key={tenure}><SyncedView status={synced.status} onClose={() => setSyncedOpen(false)} onChanged={synced.refresh} notice={notice} /></Kept> : null}
      {askFilesOpen ? (
        <AskFiles client={client} questions={Object.values(state.threads).map((entry) => entry.thread).filter((thread) => isAskThread(thread, askRoot))} titleOf={askTitle}
          onClose={() => setAskFilesOpen(false)}
          onOpen={(thread, path) => {
            setAskFilesOpen(false);
            const front = destination.asks();
            showView(front, "ask");
            void openThread(thread, front).then(() => { if (front.holds()) openFile(path); });
          }} />
      ) : null}
      {primaryDialog}
      {accountGate && !primaryDialog && account !== primaryAnswered ? (
        <AccountGate key={accountFace.kind} state={accountGate} view={accountFace} submit={bridge.account.signIn}
          company={HOST === "electron" ? { start: bridge.account.companyStart, cancel: bridge.account.companyCancel } : undefined} companyEnded={companyEnded}
          replacePassword={HOST !== "web" ? bridge.account.replacePassword : undefined}
          onSignedIn={() => void accountChanged()} onRetry={() => void readAccount()} onDismiss={() => putAway(true)} onElsewhere={elsewhere} stopTurn={gateStopTurn} />
      ) : null}
      {!accountGate && installAsk ? (
        <InstallQuestionPage question={installAsk} list={bridge.nodes.list}
          save={(kind) => bridge.nodes.saveInstallKind(kind).then(() => undefined, notice)}
          onDone={() => { setInstallAsk(null); if (prefs.installJoin) updatePrefs({ installJoin: false }); }}
          onJoin={() => { installPutOff.current = true; setInstallAsk(null); updatePrefs({ installJoin: true }); }} />
      ) : null}
      {welcome && !accountGate && !installAsk ? <WelcomeDialog quickShortcut={keyLabel(prefs.quickEntryShortcut)} model={account ? { node: nodeName(account) || null, here: account.local } : undefined} onChoose={chooseWelcome} /> : null}
      {pathMenu ? (
        <PathMenu menu={pathMenu} canAttach={view === "work" && canCompose} canReveal={HOST === "electron"} onClose={closePathMenu}
          onAction={(action) => void pathAction(action, pathMenu.path)} />
      ) : null}
      {exporting ? <ExportDialog client={client} thread={exporting.thread} title={exporting.title} home={exporting.home} opener={exporting.opener} notice={notice} onClose={() => setExporting(null)} /> : null}
      {sshProjectOpen ? (
        <div key={sshProjectTenure} {...(sshProjectOwner === "here" ? { style: { display: "contents" } } : outOfSight)}>
          <SshProjectDialog onClose={() => setSshProjectTenure(null)} accountRefusal={accountRefusal} />
        </div>
      ) : null}
      {projectDialog ? (
        <Kept key={tenure}><ProjectDialog client={client} account={whoseWindow} project={projectDialog.project} names={serverProjects.map((each) => each.name)} notice={notice} onClose={() => setProjectDialog(null)}
          onKnowledgeChange={() => setKnowledgeChanges((count) => count + 1)}
          onSaved={(saved) => void projectSaved(projectDialog, saved)}
          onCreate={() => {
            // This creation's own: another one, begun while this is still being made, has its own as well (#3874).
            const { turn } = destination.current;
            const front = destination.watch();
            return (saved) => {
              // Closed while it was being made: the place is as it was left.
              if (!projectSaved(projectDialog, saved)) return;
              // A new project is where the next thread (or question) starts, unless a place was chosen while it was being made.
              // A chat opened meanwhile stays in front, and the project is where the next new one starts.
              if (turn !== destination.current.turn) return;
              if (front.holds()) newChatFor(front, saved, "work");
              else destination.chooseBehind(turn, placeOf(saved, "work"));
            };
          }} /></Kept>
      ) : null}
      {searchOpen ? (
        <SearchPalette loading={olderChatsLoading}
          chats={sidebarThreads().map((chat, index) => ({ id: chat.id, title: isAskThread(chat, askRoot) ? askTitle(chat) : workLabel(chat), key: index < 9 ? shortcutLabel(`goToChat${index + 1}`) : null, summary: summaryShown(chat) || undefined, project: chatPlace(chat) }))}
          onQuery={setSearch}
          found={(found && found.term === search.trim() ? found.hits : []).map(({ thread, snippet }) => ({ id: thread.id, title: isAskThread(thread, askRoot) ? askTitle(thread) : workLabel(thread), key: null, summary: snippet || summaryShown(thread) || undefined, project: chatPlace(thread) }))}
          actions={[
            { id: "newChat", label: "New chat", icon: "squarePen", key: shortcutLabel("newChat"), run: goHome },
            ...(HOST === "electron" || HOST === "web" ? [{ id: "openFolder", label: "Open folder", icon: "folder" as const, key: shortcutLabel("openFolder"), run: () => void openFolderDialog() }] : []),
            { id: "activity", label: "Activity", icon: "activity", key: shortcutLabel("activityView"), run: () => openSpace("activity") },
          ]}
          onOpenChat={(threadId) => {
            const thread = state.threads[threadId]?.thread;
            const front = destination.asks();
            if (thread) putView(front, isAskThread(thread, askRoot) ? "ask" : "work");
            void openThread(threadId, front);
          }}
          onSettings={() => setSettingsOpen(true)} onClose={() => { setSearchOpen(false); setSearch(""); }} />
      ) : null}
      {extensions === "explore" ? (
        <ExploreView sidebar={scheduledOpen ? null : pageSide} client={client} cwd={composeRoot} thread={selected?.thread.id ?? null} onStart={startFromExplore}
          onFiles={() => { openSpace(null); setAskFilesOpen(true); }} onCustomize={setExtensions} onClose={() => setExtensions(null)} />
      ) : extensions ? <ExtensionsView onExplore={POPOUT || IN_EDITOR ? undefined : openExplore} sidebar={scheduledOpen ? null : pageSide} thread={selected?.thread.id ?? null} airgapped={airgap?.level === "on"} client={client} listen={listen} cwd={composeRoot} tab={extensions} setTab={setExtensions} onImport={HOST === "electron" ? () => { setSettingsPage("import"); setSettingsOpen(true); } : undefined}
        noteHidden={prefs.skillsNoteHidden} onHideNote={() => updatePrefs({ skillsNoteHidden: true })} onClose={() => { setExtensions(null); setPluginFocus(null); }} notice={notice} focusPlugin={pluginFocus} /> : null}
      {fileSearch !== null && composeRoot ? (
        <FileSearch root={composeRoot} search={searchFiles} initial={fileSearch}
          front={paneActive?.kind === "file" && tabsShown ? paneActive.path : null}
          onOpen={(path, line) => openFile(path, line)} onClose={() => setFileSearch(null)} />
      ) : null}
      {boardOpen ? (
        <MessageBoardView sqliteHome={board.sqliteHome} threads={Object.fromEntries(Object.entries(state.threads).map(([id, entry]) => [id, entry.thread]))} notice={notice}
          onOpen={(threadId) => void openThread(threadId, destination.asks())} onClose={() => setBoardOpen(false)} />
      ) : null}
      {activityOpen ? (
        <ActivityView client={client} threads={Object.values(state.threads).map((entry) => entry.thread)}
          projects={projects(state, askRoot, (thread) => projectFolder(thread, links)).map((project) => project.cwd)}
          needs={{
            entries: attentionList(Object.values(state.threads).map((entry) => entry.thread), {
              waiting: new Set(state.requests.map((request) => request.threadId).filter((id): id is string => Boolean(id))),
              running: new Set(Object.values(state.threads).filter((entry) => entry.activeTurnId).map((entry) => entry.thread.id)),
              unread: new Set(prefs.unreadThreads),
              pinned: new Set(prefs.pinnedThreads),
              isAsk: (thread) => isAskThread(thread, askRoot),
            }),
            scheduled: scheduledUnread,
            label: (thread) => (isAskThread(thread, askRoot) ? askTitle(thread) : workLabel(thread)),
            onMarkAllRead: markAllRead,
            onOpenScheduled: () => setScheduledOpen(true),
          }}
          onOpen={(threadId) => {
            const thread = state.threads[threadId]?.thread;
            const front = destination.asks();
            if (thread) putView(front, isAskThread(thread, askRoot) ? "ask" : "work");
            void openThread(threadId, front);
          }} onClose={() => setActivityOpen(false)} />
      ) : null}
      {menuOpen ? <CommandMenu entries={menuOpen === "projects" ? menuEntries().filter((entry) => entry.kind === "project") : menuEntries()} onRun={runEntry} onClose={() => setMenuOpen(false)} /> : null}
      {outputTarget ? (
        <OutputView
          threads={state.threads}
          threadId={outputTarget.threadId}
          itemId={outputTarget.itemId}
          onClose={() => setOutputTarget(null)}
        />
      ) : null}
    </div>
    </DesktopLanguage.Provider>
    </AccountKnown.Provider>
  );
}

/** The diff of the shown thread's last turn that changed files, for the review pane's Last turn scope. */
function lastTurnDiff(view: ThreadView | null): string | null {
  if (!view) return null;
  for (let index = view.turns.length - 1; index >= 0; index--) if (view.turns[index].diff) return view.turns[index].diff;
  return null;
}

/** How many of the shown thread's turns have ended: the review pane reads the repository again when it grows. */
function turnsDone(view: ThreadView | null): number {
  return view ? view.turns.filter((turn) => turn.status !== "inProgress").length : 0;
}

/**
 * Whether a key was pressed in a text field, where Enter and Esc belong to the field: only the composer's own box gives
 * them up while it is empty. The event's target says so also when the field closed on this key and is gone by now.
 */
function typedInField(event: KeyboardEvent, includeEmptyComposer = false): boolean {
  const element = event.target instanceof HTMLElement ? event.target : document.activeElement as HTMLElement | null;
  if (!element) return false;
  if (element instanceof HTMLTextAreaElement) return includeEmptyComposer || element.value.trim() !== "" || !element.closest(".composer-card");
  return element instanceof HTMLInputElement || element instanceof HTMLSelectElement || element.isContentEditable;
}

function PermissionsInfo(props: { choices: ReturnType<typeof permissionChoices>; profile: string; onChoose: (id: string) => void }) {
  const { text } = useDesktopText();
  return (
    <div className="info-list">
      {props.choices.map((choice) => {
        const { label, reason } = permissionText(choice, text);
        return (
          <button key={choice.id} disabled={choice.disabled} className={choice.id === props.profile ? "selected" : ""} title={reason ?? undefined} onClick={() => props.onChoose(choice.id)}>
            {label}{choice.id === props.profile ? ` (${text("inUse")})` : ""}{reason ? ` — ${reason}` : ""}
          </button>
        );
      })}
    </div>
  );
}

export function StatusInfo(props: { model: string | null; effort: string | null; hasEffort?: boolean; profile: string; cwd: string | null; airgap: bridge.Airgapped | null; advisor: { state: string; text: string }; usage: ReturnType<typeof contextUse>; threadId: string | null; followUp: string }) {
  const { locale, text } = useDesktopText();
  const rows: [string, string][] = [
    [text("model"), props.model ?? text("unknown")],
    ...(props.hasEffort === false ? [] : [[text("reasoningEffort"), props.effort ?? text("modelDefault")] as [string, string]]),
    [text("permissions"), props.profile],
    [text("folder"), props.cwd ?? text("noneYet")],
    [text("airgapped"), props.airgap ? `${props.airgap.level} (${props.airgap.source})` : text("unknown")],
    [text("advisor"), props.advisor.text],
    [text("contextWindow"), props.usage ? text("contextTokens").replace("{percent}", String(props.usage.percent)).replace("{used}", desktopNumber(props.usage.used, locale)).replace("{window}", desktopNumber(props.usage.window, locale)) : text("noTurnYet")],
    [text("followUps"), text(props.followUp === "queue" ? "followUpQueue" : "followUpSteer")],
    [text("chat"), props.threadId ?? text("noneYet")],
  ];
  return <dl className="info-rows">{rows.map(([label, value]) => <div key={label}><dt>{label}</dt><dd>{value}</dd></div>)}</dl>;
}

/** A button that copies `text`, with the fallback a plain-HTTP page needs (clipboard.ts). */
function CopyButton({ text: value }: { text: string }) {
  const [state, setState] = useState<"idle" | "copied" | "failed">("idle");
  return (
    <button className="icon copy" title="Copy" aria-label={state === "copied" ? "copied" : state === "failed" ? "could not copy" : "copy"} onClick={() => {
      void copyText(value).then((copied) => {
        setState(copied ? "copied" : "failed");
        setTimeout(() => setState("idle"), 1500);
      });
    }}><Icon name={state === "copied" ? "check" : "copy"} size={14} />{state === "failed" ? "could not copy" : null}</button>
  );
}


/**
 * Recoverable errors and short confirmations as toasts (spec R22): they leave on their own, or by a click.
 * A `kept` one holds a path or a name to copy: it stays, its text can be marked, and its button alone dismisses it.
 */
function Toasts(props: { messages: string[]; onDismiss: (index: number) => void; kept: bridge.CutOffHandoff[]; onDismissKept: (id: string) => void }) {
  const latest = useRef(props);
  latest.current = props;
  const seen = useRef(new Set<string>());
  useEffect(() => {
    for (const message of props.messages) {
      if (seen.current.has(message)) continue;
      seen.current.add(message);
      setTimeout(() => {
        seen.current.delete(message);
        const at = latest.current.messages.indexOf(message);
        if (at >= 0) latest.current.onDismiss(at);
      }, Math.min(15_000, 5_000 + message.length * 40));
    }
  }, [props.messages]);
  if (props.messages.length === 0 && props.kept.length === 0) return null;
  return (
    <div className="toasts">
      {props.kept.map(({ id, text }) => (
        <div key={id} className="toast notice kept" role="status">
          <span>{text}</span> <button type="button" className="link-button" onClick={() => props.onDismissKept(id)}>Dismiss</button>
        </div>
      ))}
      {props.messages.map((message, index) => (
        <div key={`${index}-${message}`} className="toast notice" role="status" onClick={() => props.onDismiss(index)}>{message}</div>
      ))}
    </div>
  );
}

/** The dialog's four calls; an editor cannot replace a required password. */
const PRIMARY_CALLS: PrimaryCalls = {
  look: bridge.account.lookPrimary,
  use: bridge.account.usePrimary,
  signIn: bridge.account.signInAt,
  replacePassword: HOST !== "web" ? bridge.account.replacePasswordAt : undefined,
};

export function StartupScreen(props: { modes: ReactNode; state: string; stderr: string[]; protocolErrors: string[]; notices: string[]; onRetry: () => void; onPrimary: (choice: string) => void; elsewhere?: { label: string; open: () => void; away?: boolean } | null }) {
  const log = [...props.stderr, ...props.protocolErrors, ...props.notices];
  const waits = props.state === "exited" ? null : primaryWait(props.stderr);
  const { text, line } = useDesktopText();
  const model = modelWait(props.stderr);
  return (
    <main className="startup">
      {props.modes}
      <RagonMark size={24} />
      <h1>{props.state === "exited" ? "The agent's server stopped" : "Starting Ragon…"}</h1>
      <p>{props.state === "exited"
        ? "ragon app-server exited. Its last messages are below."
        : waits ?? (model?.here ? text("startWaitsHere") : model ? line("startWaitsThere", { node: model.node }) : text("startWaits"))}</p>
      {mayLackLocalNetwork(props.stderr) ? <p>{text("startNoLan")}</p> : null}
      <pre className="log">{log.join("\n") || "…"}</pre>
      {props.elsewhere && (waits || props.elsewhere.away) ? <button onClick={props.elsewhere.open}>{props.elsewhere.label}</button> : null}
      {props.state === "exited" && needsNodeChoice(log) ? <NodePicker onPick={props.onPrimary} /> : null}
      {props.state === "exited" ? <button className="primary" onClick={props.onRetry}>Start again</button> : null}
    </main>
  );
}

/** Finds nodes on request; the one picked is asked who it is and confirmed (PrimaryDialog.tsx). */
function NodePicker({ onPick, elsewhere = false }: { onPick: (choice: string) => void; elsewhere?: boolean }) {
  const { text } = useDesktopText();
  const [nodes, setNodes] = useState<bridge.NodeEntry[] | null>(null);
  const [searching, setSearching] = useState(false);
  const [error, setError] = useState("");
  const browse = async () => {
    setSearching(true);
    setNodes(null);
    setError("");
    try {
      const list = await bridge.nodes.list();
      setNodes(pickable(list.nodes).filter((node) => !elsewhere || !node.inUse));
    } catch (e) {
      setError(String(e instanceof Error ? e.message : e));
    } finally {
      setSearching(false);
    }
  };
  return (
    <div className="info-list" aria-label="Ragon nodes">
      <button type="button" onClick={browse} disabled={searching}>Find nodes on this network</button>
      {searching ? <p className="empty small" role="status">Looking for nodes…</p> : null}
      {nodes?.length === 0 ? <p className="empty small" role="status">No selectable Ragon nodes found.</p> : null}
      {nodes?.length ? <p>Choose the node to use:</p> : null}
      {(nodes ?? []).map((node) => (
        <button key={node.id || node.name} className={node.otherCluster ? "other-cluster" : undefined} onClick={() => onPick(node.choice as string)}>
          {node.name || `node ${node.id.slice(0, 8)}`}{node.model ? ` — ${node.model}` : ""}{node.otherCluster ? ` · ${text("signInThere")}` : ""}
        </button>
      ))}
      {error ? <p className="error">{error}</p> : null}
    </div>
  );
}

/** One turn of a chat: the message, what the agent did, the answer and its buttons. */
export function Turn(props: { turn: TurnView; waitingCommands?: ReadonlySet<string>; plain?: boolean; last: boolean; onRevert: (() => void) | null; onUndo?: () => void; onEdit: (() => void) | null; onFork: ((where: "through" | "before") => void) | null; onOpenOutput?: (itemId: string) => void; commandOutput: Prefs["commandOutput"]; versions?: MessageVersions | null; onVersion?: (threadId: string) => void }) {
  const { locale } = useDesktopText();
  const { turn } = props;
  const firstMessage = turn.items.find((item) => item.type === "userMessage")?.id;
  /** The reply's words, for the Copy button under it. */
  const lastReply = [...turn.items].reverse().find((item) => item.type === "agentMessage" && item.text);
  const reply = lastReply?.type === "agentMessage" ? lastReply.text : "";
  const worked = turn.status === "completed" ? workedFor(turn.durationMs) : null;
  const all = blocks(turn.items);
  // What the turn did before its answer, under a "Worked for" row that folds it (tracker #977); open unless
  // Settings folds command output, and as the user left it after a click. The answer itself never folds.
  const work = worked && lastReply ? workBlocks(all, lastReply.id) : new Set<string>();
  const [choice, setChoice] = useState<boolean | null>(null);
  const workOpen = choice ?? props.commandOutput !== "collapsed";
  /** Thinking without words draws nothing. */
  const silent = (block: Block) => block.kind === "item" && block.item.type === "reasoning" && !block.item.summary.length && !block.item.content.length;
  const drawn = (block: Block): ReactNode[] => {
    if (silent(block)) return [];
    if (block.kind === "steps") return props.plain || props.commandOutput === "hidden" ? [] : [<Steps key={block.id} items={block.items} waitingCommands={props.waitingCommands} folded={props.commandOutput === "collapsed"} onOpenOutput={props.onOpenOutput} />];
    const item = block.item;
    if (props.plain && item.type !== "userMessage" && item.type !== "agentMessage") return [];
    return [
      <Item key={item.id} item={item} folded={props.commandOutput === "collapsed"} progress={turn.progress?.[item.id]} onOpenOutput={props.onOpenOutput} onUndo={props.last && turn.status === "completed" ? (IN_EDITOR ? props.onUndo : props.onRevert ?? undefined) : undefined} />,
      item.id === firstMessage && props.versions ? <VersionSwitch key={`${item.id}-versions`} versions={props.versions} onVersion={props.onVersion} /> : null,
    ];
  };
  const idOf = (block: Block) => (block.kind === "steps" ? block.id : block.item.id);
  const under = all.filter((block) => work.has(idOf(block)));
  // Folded, the files and pictures the turn made stay in view; with nothing else to fold the row is a line.
  const made = under.filter(isResult).flatMap(drawn);
  const row = !worked ? null : under.some((block) => !isResult(block) && drawn(block).some(Boolean)) ? (
    <button key="worked" type="button" className="worked-for" aria-expanded={workOpen} onClick={() => setChoice(!workOpen)}>
      <span>{worked}</span><Icon name={workOpen ? "chevronDown" : "chevronRight"} size={14} />
    </button>
  ) : <div key="worked" className="worked-for">{worked}</div>;
  const shown = all.flatMap((block) => {
    if (work.has(idOf(block))) return [];
    return lastReply && idOf(block) === lastReply.id ? [row, ...(workOpen ? under.flatMap(drawn) : made), ...drawn(block)] : drawn(block);
  });
  return (
    <section className={`turn turn-${turn.status}`}>
      {shown}
      <AdvisorAnswers entries={turn.advisor} />
      {turn.status === "inProgress" ? <TurnProgress waiting={turn.waiting} quiet={turn.quiet} /> : null}
      {Object.entries(turn.approvalReviews ?? {}).map(([id, { review, action }]) => (
        <div key={id} className="turn-note" role="status">
          {action.type === "command" ? <><code>{action.command}</code>{" · "}</> : null}Local review {review.status}{review.riskLevel ? ` (${review.riskLevel} risk)` : ""}. {review.rationale}
        </div>
      ))}
      {!props.plain && turn.checklist && turn.status !== "inProgress" ? <TurnChecklist checklist={turn.checklist} /> : null}
      {turn.error ? <div className="turn-error">{turnErrorText(turn.error.message)}</div> : null}
      {turn.stopped ? <div className="turn-note" role="status">{turn.stopped}</div> : turn.status === "interrupted" ? <div className="turn-note">Stopped.</div> : null}
      {!props.plain && turn.diff ? (
        <details className="turn-diff">
          <summary>Changes in this turn</summary>
          <Diff text={turn.diff} />
        </details>
      ) : null}
      {turn.status !== "inProgress" && (props.last || props.onFork || reply) ? (
        <span className="turn-actions">
          {reply ? <CopyButton text={reply} /> : null}
          {props.onFork ? <button className="icon fork-here" onClick={() => props.onFork?.("through")} title="A new chat with this conversation up to here; this one stays as it is"><Icon name="gitFork" /><span className="label">Fork from here</span></button> : null}
          {props.last && props.onEdit ? <button className="icon edit-previous" onClick={props.onEdit} title="Edit this message in a new version; the one sent stays, a click away under it (Esc Esc)"><Icon name="pencil" /><span className="label">Edit</span></button> : null}
          {turn.at ? <time className="turn-time" dateTime={new Date(turn.at * 1000).toISOString()} title={new Date(turn.at * 1000).toLocaleString(locale ?? undefined)}>{new Date(turn.at * 1000).toLocaleTimeString(locale ?? undefined, { hour: "numeric", minute: "2-digit" })}</time> : null}
          {props.last && props.onRevert ? <button className="icon second revert" onClick={props.onRevert} title={IN_EDITOR ? "Remove this turn from the conversation" : "Undo this turn and what it changed"}><Icon name="undo" /><span className="label">{IN_EDITOR ? "Rewind chat" : "Revert"}</span></button> : null}
          {props.onFork ? <button className="icon second edit-in-new" onClick={() => props.onFork?.("before")} title="A new chat with the conversation before this message, the message in its composer to change; this one stays as it is"><Icon name="squarePen" /><span className="label">Edit in a new chat</span></button> : null}
        </span>
      ) : null}
    </section>
  );
}

/** A run of the agent's commands as one folded row; a click opens each command's own row (spec R24). */
/** A thread list row's mark (store.ts `rowMark`): paused while its node is away, stopped, or running. */
function RowMark({ view, listed }: { view: ThreadView | undefined; listed: Thread }) {
  const mark = rowMark(view, listed);
  if (mark === "running") return <span className="running" aria-label="running" />;
  if (mark === "paused") return <span className="stop-mark paused" aria-label="paused" title={pauseLine(view)?.message} />;
  if (mark === "stopped") return <span className="stop-mark" aria-label="stopped" title={pauseLine(view)?.message ?? "Stopped: open it to see why"} />;
  return null;
}

/** Under a running turn: that it works, or its place in the queue while all seats are taken. */
export function TurnProgress({ waiting, quiet }: { waiting?: string | null; quiet?: string | null }) {
  const { locale, line, text: t } = useDesktopText();
  // Older launchers send this notice as text. Decode only the desktop notice, leaving other progress intact.
  const notice = locale && locale !== "en" && !waiting && quiet
    ? /^Waiting for (.+): nothing received for (\d+) seconds\. It may be busy with a long prompt or be gone\.$/.exec(quiet)
    : null;
  const message = notice ? line("nodeQuiet", { node: notice[1], seconds: notice[2] }) : waiting ?? quiet;
  return message ? <span className="typing" role="status">{message}</span> : <span className="typing" aria-hidden="true">{t("working")}</span>;
}

/** Under the open thread's turns: why it stands still (a paused session's reason and since when, S25). */
function PauseLine({ view }: { view: ThreadView | undefined }) {
  const line = pauseLine(view);
  if (!line) return null;
  return <div className={line.retrying ? "thread-paused" : "turn-error"} role="status">{line.message}</div>;
}

function Steps(props: { waitingCommands?: ReadonlySet<string>; items: Extract<ThreadItem, { type: "commandExecution" }>[]; folded: boolean; onOpenOutput?: (itemId: string) => void }) {
  const [open, setOpen] = useState(false);
  const label = stepsLabel(props.items.map((item) => props.waitingCommands?.has(item.id) && item.status === "inProgress"
    ? { ...item, status: "waitingForApproval" } : item));
  return (
    <div className="item steps">
      <button type="button" className="steps-toggle" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name={open ? "chevronDown" : "chevronRight"} size={14} />
        <span>{label.text}</span>
        {label.command ? <code dir="ltr">{label.command}</code> : null}
      </button>
      {open ? <div className="steps-body">{props.items.map((item) => <Item key={item.id} item={item} folded={props.folded} onOpenOutput={props.onOpenOutput} />)}</div> : null}
    </div>
  );
}

/** `‹ 2 / 3 ›` under an edited message: each version is the thread it was sent in (DESKTOP §16 B39). */
function VersionSwitch(props: { versions: MessageVersions; onVersion?: (threadId: string) => void }) {
  const { versions } = props;
  const go = (step: number) => {
    const threadId = stepVersion(versions, step);
    if (threadId) props.onVersion?.(threadId);
  };
  return (
    <nav className="message-versions" aria-label="Versions of this message">
      <button className="icon" aria-label="Previous version" title="The version before this one, in the chat it was sent in" disabled={versions.at <= 1} onClick={() => go(-1)}><Icon name="chevronLeft" size={14} /></button>
      <span aria-label={`Version ${versions.at} of ${versions.of}`}>{versions.at} / {versions.of}</span>
      <button className="icon" aria-label="Next version" title="The version after this one, in the chat it was sent in" disabled={versions.at >= versions.of} onClick={() => go(1)}><Icon name="chevronRight" size={14} /></button>
    </nav>
  );
}

/**
 * Opens a file in a tab (Phase 3 item 1), for the items of the stream: Work's threads, and Ask's
 * questions beside their answers (`ask`, DESKTOP_PARITY_CLAUDE §4.1); null with no thread shown.
 */
const OpenFileContext = createContext<{
  open: (path: string, line: number | null) => void;
  cwd: string | null;
  ask: boolean;
  viewChanges?: () => void;
  browserModes?: ReadonlyMap<string, BrowserModeState>;
  airgappedOn?: boolean;
  codexHome?: string | null;
  scopeBucket?: string | null;
  readShot?: (path: string) => Promise<string | null>;
} | null>(null);

/** A file an Ask answer made, as a card that opens it beside the answer, the diff folded under it. */
function MadeFile(props: { path: string; diff: string; onOpen: () => void }) {
  const kind = artifactKind(props.path);
  return (
    <details className="made-file">
      <summary>
        <Icon name="file" size={16} />
        <span className="made-file-name"><strong>{baseName(props.path)}</strong><span className="made-file-kind">{fileKindLabel(kind)}</span></span>
        <button className="made-file-open" title="Open it beside the answer" aria-label={`Open ${baseName(props.path)}`}
          onClick={(event) => { event.preventDefault(); props.onOpen(); }}>Open</button>
      </summary>
      <Diff text={props.diff} />
    </details>
  );
}

/** A tool's call in full (toolitems.ts): its label and state, what it was given and what came back, folded. */
function ToolItem({ view, status }: { view: ToolView; status: string }) {
  const head = <><Icon name="code" size={14} /><span className="tool-label">{view.label}</span>{view.state ? <span className={`tool-state${view.failed ? " failed" : ""}`}>{view.state}</span> : null}</>;
  if (!view.parts.length) return <div className={`item tool status-${status}`}>{head}</div>;
  return (
    <details className={`item tool status-${status}${view.failed ? " failed" : ""}`}>
      <summary>{head}</summary>
      {view.parts.map((entry) => (
        <div key={entry.title} className="tool-part">
          <span className="tool-part-title">{entry.title}</span>
          <pre>{entry.text}</pre>
        </div>
      ))}
    </details>
  );
}

/** A file's name in an answer (a `file-chip` code span) opens the file in a tab, at its line if the name carries one. */
function openFileChip(target: EventTarget, files: { open: (path: string, line: number | null) => void; cwd: string | null }) {
  const chip = target instanceof Element ? target.closest<HTMLElement>("[data-file]") : null;
  if (!chip?.dataset.file) return;
  files.open(resolvedPath(files.cwd, chip.dataset.file), chip.dataset.line ? Number(chip.dataset.line) : null);
}

function Item({ item, folded, progress, onOpenOutput, onUndo }: { item: ThreadItem; folded: boolean; progress?: string[]; onOpenOutput?: (itemId: string) => void; onUndo?: () => void }) {
  const files = useContext(OpenFileContext);
  switch (item.type) {
    case "userMessage":
      {
        const text = item.content.map(describeInput).filter(Boolean).join("\n");
        return (
          <>
            <div className="item user">{text}</div>
            {text ? <span className="user-actions"><CopyButton text={text} /></span> : null}
          </>
        );
      }
    case "agentMessage":
      return (
        <div className="item agent">
          <div className="markdown" dangerouslySetInnerHTML={{ __html: renderMarkdown(item.text) }}
            onClick={files ? (event) => openFileChip(event.target, files) : undefined}
            onKeyDown={files ? (event) => { if (event.key === "Enter") openFileChip(event.target, files); } : undefined} />
        </div>
      );
    case "reasoning":
      return item.summary.length || item.content.length ? (
        <details className="item reasoning"><summary>Thinking</summary><div className="markdown" dangerouslySetInnerHTML={{ __html: renderMarkdown([...item.summary, ...item.content].join("\n\n")) }} /></details>
      ) : null;
    case "plan":
      return <div className="item plan markdown" dangerouslySetInnerHTML={{ __html: renderMarkdown(item.text) }} />;
    case "commandExecution":
      return (
        // A `!` command is the user's own: its output stays open, as the Codex app shows it.
        <details className={`item command status-${item.status}${item.source === "userShell" ? " user-shell" : ""}`} open={item.source === "userShell" || (!folded && item.status === "inProgress")}>
          <summary><Icon name="terminal" size={14} />{item.source === "userShell" ? <span className="shell-mark" title="Your command, run in your shell">!</span> : null}<code dir="ltr">{item.command}</code>{item.exitCode !== null && item.exitCode !== 0 ? <span className="exit"> exit {item.exitCode}</span> : null}
            {onOpenOutput ? (
              <button type="button" className="ghost open-output" title="Open full-screen read-only output"
                onClick={(event) => { event.preventDefault(); event.stopPropagation(); onOpenOutput(item.id); }}>Open output</button>
            ) : null}
          </summary>
          {item.aggregatedOutput ? <pre dir="ltr">{item.aggregatedOutput}</pre> : null}
        </details>
      );
    case "fileChange": {
      const failed = item.status === "failed";
      const at = (path: string) => resolvedPath(files?.cwd, path);
      // In Ask, a file the answer made is a card, as the compared app shows what it made (§4.1); edits stay diffs.
      const made = files?.ask && !failed ? item.changes.filter((change) => changeOperation(change) === "add") : [];
      const edited = files?.ask && !failed ? item.changes.filter((change) => changeOperation(change) !== "add") : item.changes;
      return (
        <div className={`item files status-${item.status}`}>
          {made.map((change) => <MadeFile key={change.path} path={change.path} diff={changeDiff(change)} onOpen={() => files?.open(at(change.path), null)} />)}
          {edited.map((change) => (
            <details key={change.path}>
              <summary><Icon name="fileDiff" size={14} />{failed ? "Edit failed" : { add: "Added", delete: "Deleted", update: "Edited", unknown: "Changed" }[changeOperation(change)]} <code data-path={at(change.path)}>{change.path}</code><DiffStat text={changeDiff(change)} />
                {files && changeOperation(change) !== "delete" ? (
                  <button className="icon open-file" title="Open in a tab" aria-label={`Open ${change.path} in a tab`}
                    onClick={(event) => { event.preventDefault(); files.open(at(change.path), null); }}><Icon name="file" size={14} /></button>
                ) : null}
                {!failed && (onUndo || files?.viewChanges) ? (
                  <span className="edit-card-actions">
                    {onUndo ? <button type="button" className="link-button" title={IN_EDITOR ? "Undo this turn’s file changes" : "Undo this turn and what it changed"} onClick={(event) => { event.preventDefault(); onUndo(); }}>Undo</button> : null}
                    {files?.viewChanges ? <button type="button" className="link-button" title="Open the review pane" onClick={(event) => { event.preventDefault(); files.viewChanges?.(); }}>View changes</button> : null}
                  </span>
                ) : null}
              </summary>
              {failed ? <p>Proposed changes</p> : null}
              <Diff text={changeDiff(change)} />
            </details>
          ))}
        </div>
      );
    }
    case "mcpToolCall": {
      if (files?.browserModes && isBrowserToolCall(item)) {
        return (
          <BrowserCard
            item={item}
            progress={progress}
            inheritedMode={files.browserModes.get(item.id) ?? null}
            airgappedOn={files.airgappedOn}
            codexHome={files.codexHome}
            scopeBucket={files.scopeBucket}
            onOpenShot={(path) => files.open(path, null)}
            readShot={files.readShot}
          />
        );
      }
      const view = toolView(item, progress);
      return view ? <ToolItem view={view} status={item.status} /> : null;
    }
    case "dynamicToolCall":
    case "imageView":
    case "hookPrompt":
    case "sleep":
    case "imageGeneration":
    case "functionCallOutput":
    case "webSearch": {
      const view = toolView(item, progress);
      return view ? <ToolItem view={view} status={"status" in item && typeof item.status === "string" ? item.status : "completed"} /> : null;
    }
    case "contextCompaction":
      return <div className="item note">Earlier turns were compacted.</div>;
    case "enteredReviewMode":
      return <div className="item note review-mode">Reviewing: {item.review}</div>;
    case "exitedReviewMode":
      return <div className="item agent review-result"><div className="markdown" dangerouslySetInnerHTML={{ __html: renderMarkdown(item.review) }} /></div>;
    case "collabAgentToolCall":
      return <div className="item note">Subagents: {item.receiverThreadIds.map((id) => <AgentMark key={id} id={id} />)} {item.tool} {item.receiverThreadIds.length ? `(${item.receiverThreadIds.length})` : ""}{item.prompt ? ` — ${item.prompt.slice(0, 160)}` : ""}</div>;
    case "subAgentActivity":
      return <div className="item note"><AgentMark id={item.agentThreadId} /> Subagent {item.agentPath}: {item.kind}</div>;
    default:
      // A kind of item a later server adds: its name, until the window knows it.
      return <div className="item note">{(item as { type: string }).type}</div>;
  }
}

/** A message that was not sent and is not in the composer (#3795): what it says, its files, where it was to go, and what of that is missing. */
function UnsentRow({ message, words, files, project, missing, onTakeUp, onUseHere, onDrop }: {
  message: Unsent; words: string; files: PendingFile[]; project: string | null; missing: string | null;
  onTakeUp: () => void; onUseHere: (() => void) | null; onDrop: () => void;
}) {
  const place = project ?? (message.view === "ask" ? null : message.place.folder || null);
  const names = files.map((item) => (item.text !== undefined ? pasteLabel(item.text) : item.name)).join(", ");
  return (
    <div className="queued">
      <Icon name="info" size={14} />
      <span className="queued-text" title={words}><strong>Not sent</strong> {words}</span>
      {names ? <span className="unsent-files" title={names}>{names}</span> : null}
      <span className="unsent-place" title={missing ?? place ?? undefined}>{message.view === "ask" ? (message.incognito ? "Incognito question" : "Ask") : "Work"}{place ? `: ${place}` : ""}{missing ? " (not there)" : ""}</span>
      <button className="link-button" onClick={onTakeUp} title="Put it into the composer again, for the place it was meant for. What is in the composer now is kept here instead.">Put back</button>
      {onUseHere ? <button className="link-button" onClick={onUseHere} title="Put it into the composer for the folder or project that is chosen now, instead of its own.">Use here</button> : null}
      <button className="icon" aria-label="Delete this message" title="Delete this message" onClick={onDrop}><Icon name="x" size={14} /></button>
    </div>
  );
}

/** What the user sent, as text: attachments by their file name. */
function describeInput(input: UserInput): string {
  switch (input.type) {
    case "text":
      // A project's context (projects.ts) is for the agent; the transcript shows what the user wrote.
      return isContextText(input.text) ? "" : input.text;
    case "localImage":
      return `[image: ${input.path.split(/[\\/]/).pop()}]`;
    case "skill":
    case "mention":
      // The text already names it (`$name`, `@path`).
      return "";
    default:
      return `[${input.type}]`;
  }
}

/** The `+added −removed` counts of a unified diff, as the summary line shows them. */
function DiffStat({ text: diff }: { text: string }) {
  const lines = diff.split("\n");
  const added = lines.filter((line) => line.startsWith("+") && !line.startsWith("+++")).length;
  const removed = lines.filter((line) => line.startsWith("-") && !line.startsWith("---")).length;
  return <span className="diffstat"><span className="plus">+{added}</span> <span className="minus">−{removed}</span></span>;
}

/** How long ago a thread changed, as a sidebar row shows it: now, 5m, 3h, 2d, 4w, then the date. */
function age(seconds: number, locale?: string | null): string {
  const elapsed = Math.max(0, Date.now() / 1000 - seconds);
  if (elapsed < 60) return "now";
  if (elapsed < 3600) return `${Math.floor(elapsed / 60)}m`;
  if (elapsed < 86400) return `${Math.floor(elapsed / 3600)}h`;
  if (elapsed < 7 * 86400) return `${Math.floor(elapsed / 86400)}d`;
  if (elapsed < 5 * 7 * 86400) return `${Math.floor(elapsed / (7 * 86400))}w`;
  return new Date(seconds * 1000).toLocaleDateString(locale ?? undefined, { month: "short", day: "numeric" });
}

function Diff({ text: diff }: { text: string }) {
  return (
    <pre className="diff">
      {diff.split("\n").map((line, index) => (
        <span key={index} className={line.startsWith("+") && !line.startsWith("+++") ? "add" : line.startsWith("-") && !line.startsWith("---") ? "del" : line.startsWith("@@") ? "hunk" : ""}>
          {line}{"\n"}
        </span>
      ))}
    </pre>
  );
}

function Approval(props: {
  request: PendingRequest;
  item: AskedItem;
  airgappedOn: boolean;
  defaultCwd?: string | null;
  userConfig?: Record<string, unknown> | null;
  requirements?: { allowedApprovalPolicies?: readonly string[] | null; allowedSandboxModes?: readonly string[] | null } | null;
  phoneRepo?: boolean;
  browserCards?: boolean;
  /** `prefs.shellApprovalDeny`. */
  offerDeny?: boolean;
  onAnswer: (result: unknown) => void;
}) {
  const { request, onAnswer } = props;
  const params = request.params as Record<string, unknown>;
  const scope = approvalScope(request.method, params, props.item);
  const may = (answer: ApprovalAnswer) => mayAnswer(request.method, params, props.item, answer);
  const unshown = <ScopeUnshown unshown={scope.unshown} state={props.item.state} where="Decline it here; a newer Ragon may show it." />;
  switch (request.method) {
    case "item/tool/call":
      return (
        <AutomationCreateCard
          params={params}
          defaultCwd={props.defaultCwd ?? null}
          airgappedOn={props.airgappedOn}
          userConfig={props.userConfig ?? null}
          requirements={props.requirements ?? null}
          onAnswer={onAnswer}
        />
      );
    case "item/commandExecution/requestApproval":
    case "item/fileChange/requestApproval": {
      const file = request.method === "item/fileChange/requestApproval";
      const files = props.item.files ?? [];
      const permitted = params.additionalPermissions as { network?: { enabled?: boolean } | null } | null | undefined;
      const network = Boolean(params.networkApprovalContext) || permitted?.network?.enabled === true;
      const baseChoices = request.method === "item/commandExecution/requestApproval" ? commandChoices(params, props.airgappedOn, props.offerDeny) : FILE_CHOICES;
      const offered = props.phoneRepo ? phoneChoices(baseChoices) : baseChoices;
      const allowed = offered.filter((choice) => may({ decision: choice.decision }));
      const shownChoices = allowed.length ? allowed : FILE_CHOICES.filter((choice) => choice.decision === "decline");
      return (
        <div className="approval">
          <strong>{file ? "Apply these changes?" : "Run this command?"}</strong>
          {scope.command ? <pre>{scope.command}</pre> : null}
          {scope.reason ? <p>{scope.reason}</p> : null}
          <ScopeLines lines={file && files.length ? [{ label: "Files", value: files.join("\n") }, ...scope.lines] : scope.lines} />
          {network && props.airgappedOn ? <p className="warn">Airgapped is on: approving lets it reach the network.</p> : null}
          {unshown}
          <div className="buttons">
            {shownChoices.map((choice) => (
              <button key={choice.label} className={choice.primary ? "primary" : undefined} title={choice.title} onClick={() => onAnswer({ decision: choice.decision })}>{choice.label}</button>
            ))}
          </div>
        </div>
      );
    }
    case "item/permissions/requestApproval":
      return (
        <div className="approval">
          <strong>Grant more permissions?</strong>
          {scope.reason ? <p>{scope.reason}</p> : null}
          <ScopeLines lines={scope.lines} />
          {unshown}
          <div className="buttons">
            {may({ permissions: grant(params.permissions) }) ? <button className="primary" onClick={() => onAnswer({ permissions: grant(params.permissions), scope: "turn" })}>Grant for this turn</button> : null}
            <button onClick={() => onAnswer({ permissions: {}, scope: "turn" })}>Deny</button>
          </div>
        </div>
      );
    case "execCommandApproval":
    case "applyPatchApproval":
      return (
        <div className="approval">
          <strong>{request.method === "execCommandApproval" ? "Run this command?" : "Apply these changes?"}</strong>
          {scope.command ? <pre>{scope.command}</pre> : null}
          {scope.reason ? <p>{scope.reason}</p> : null}
          <ScopeLines lines={scope.lines} />
          {unshown}
          <div className="buttons">
            {may({ decision: "approved" }) ? <button className="primary" onClick={() => onAnswer({ decision: "approved" })}>Allow once</button> : null}
            {may({ decision: "approved_for_session" }) && !props.phoneRepo ? <button onClick={() => onAnswer({ decision: "approved_for_session" })}>Allow for this session</button> : null}
            <button onClick={() => onAnswer({ decision: "abort" })}>Stop the turn</button>
          </div>
        </div>
      );
    case "mcpServer/elicitation/request":
      return <ElicitationCard params={params} airgappedOn={props.airgappedOn} browserCards={props.browserCards === true} onAnswer={onAnswer} />;
    case "item/tool/requestUserInput":
      return <QuestionCard params={params} onAnswer={onAnswer} />;
    default:
      return null;
  }
}

/** A permission request granted as asked, without the fields it left out. */
function grant(requested: unknown): object {
  const profile = (requested ?? {}) as Record<string, unknown>;
  return Object.fromEntries(Object.entries(profile).filter(([, value]) => value !== null && value !== undefined));
}
