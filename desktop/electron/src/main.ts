// The app's windows and the one IPC channel between their pages and this process
// (specs/DREAMFERENCE_RAGON_DESKTOP_ELECTRON.md §3, §13). Every message from a page is checked to
// come from one of the app's windows before it is acted on. A full window (`app://`) shows Ask and
// Work, as `ragon web` does: this process enforces the same policy (policy.ts) and keeps the Ask
// folders (ask.ts). The app has several windows (New Window, Ctrl/Cmd+Shift+N; a
// thread popped out), each showing its own thread or project, and
// one app-server, the app's only one: the channel is multiplexed per window (windows.ts), and a
// thread open in two windows has one composer. The menu's Ask and Work, the tray and `ragon app`
// bring the most recent window forward, or open one when none is open; a second `ragon app` hands
// over to this instance (the single-instance lock, bootstrap.ts). Originally the app had one
// window; until recently the menu's Ask opened a second one on `ragon web`, whose own app-server
// shared `~/.ragon` with this one (specs/DREAMFERENCE_RAGON_ASK.md §18.6).

import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import * as knowledge from "./knowledge";
import * as projectFolders from "./projectfolders";
import * as userFs from "./userfs";
import { BrowserWindow, app, dialog, globalShortcut, ipcMain, nativeTheme, screen, shell, type IpcMainInvokeEvent } from "electron";

import { CHANNEL_CHUNK_ACK, CHANNEL_FOR_VIEW, CHANNEL_FROM_VIEW, FAILED, Reassembler, chunked, isChunk, type ForView, type FromView } from "./api";
import { advise, advisorStatus } from "./advisor";
import { airgapped, airgappedLevel, countsAsOn, setDefault } from "./airgapped";
import { serve } from "./app-protocol";
import { auditPreview, linkTarget, type WorkTarget } from "./args";
import { AutomationReports } from "./automation-reports";
import {
  AUDIT_INSTALL_OBSERVERS_SCRIPT,
  AUDIT_READ_SNAPSHOT_SCRIPT,
  auditConsoleProblem,
  auditVerdict,
  mergeAuditSnapshot,
} from "./audit";
import { webUrl } from "./links";
import { AdminSession } from "./admin-connection";
import { AdminForwarder } from "./admin-forward";
import { requirementsNotice } from "./ask";
import { codexHome, findAdminTool, findRagon, levelWithoutRagon, noRagon, oldHomeNotice, remoteSessionsEnabled } from "./bridge";
import { desktopFileEdit, FileEdits } from "./file-edit";
import { officePreview } from "./office";
import { saveChosenFile } from "./chosen-file";
import { findEditors, openCommand, openOrReveal, terminalCommand, type Editor } from "./editors";
import { environments, writeEnvironment } from "./environments";
import * as git from "./git";
import * as handoff from "./handoff";
import * as prs from "./prs";
import { changedLines } from "./repolines";
import { ACCOUNT_UNREAD, SIGN_IN_FIRST, accountConfirmed, behindTheGate, gateShut } from "../../shared/account-gate";
import { accountState, runRagon } from "./account";
import { automationsRequest, closeLocalWebSession, localWebSession, machineRequirements, scheduledViewEnabled } from "./automations";
import { boardFile, readBoards } from "./board";
import { Prefs } from "./prefs";
import { McpSignin, MCP_SIGNIN_BLOCKED } from "./mcp-signin";
import { isControllerAction, RemoteSessions } from "./remote-sessions";
import { followRemoteSwitch } from "./remote-switch";
import { AppServer } from "./server";
import { programOnPath } from "./platform";
import { SshProject, sshProjectsEnabled, sshProjectTarget } from "./ssh-project";
import { insights, readPersonal, writePersonal } from "./insights";
import { monitorChip } from "./monitor";
import { addRepeating, addTask, dropRepeating, dropTask, listRepeating, nightStatus, readReport, readReports, readTasks, runNow, taskDetails } from "./night";
import { applyTask, taskNote } from "./night";
import { accountMessage, companyEnded, followedAccount, type AccountMessage, type AccountIpc } from "./ipc-account";
import { CompanyLogin } from "./company-login";
import { ARCHIVE, nightUnread, searchArchive } from "./nightinbox";
import { writeWorkAttachment } from "./attachments";
import { listMemoryFiles, writeMemoryFile } from "./memoryfiles";
import * as mcpb from "./mcpb";
import { installQuestion, listNodes, saveInstallKind, statusText } from "./nodes";
import { RemoteAwake, watchExternalPower } from "./remote-awake";
import { SshConnections } from "./ssh-connections";
import { isWorkingFolder, listSnapshots, requireDeskWork, snapshotsForTask, undo as deskUndo } from "./desk-undo";
import { createCloudTask, listCloudEnvironments, listCloudTasks, readCloudTask } from "./cloud-tasks";
import { docsAdd, docsReindex, docsRemove, docsStatus, locate, syncKnowledge } from "./docs";
import { Tasks } from "./tasks";
import { WindowHub, type WindowKind } from "./windows";
import { TerminalMirror } from "./terminal-mirror";
import { WindowSession, cascade, follow } from "./window-state";
import * as worktree from "./worktree";
import { WorktreeCleanup } from "./worktree-cleanup";
import { WorktreeStarts } from "./worktree-start";
import { setOpenThreads } from "./worktree-use";
import { installMenu, installTray, type MenuCommand, keepAwake, notify, setMenuLanguage, showAppMenu, showContextMenu, updateTray } from "./shell";
import { Notices } from "./notices";
import { SyncHost } from "./sync-host";
import { transcribe } from "./voice";
import { Previews } from "./preview";
import { disableRecall, enableRecall, pruneRecall, recallIndex, recallOn, writeRecall } from "./recall";
import { PetStatus, fitPet, keepPetCorner, openPet, petImage, type PetSize, type PetState } from "./pet";
import { DEFAULT_SHORTCUT, RecentQuestions, accelerator, openQuick, placeQuick, quickProblem, quickPrompt, quickSize, shortcutsWork, type QuickStatus } from "./quick";
import type { SiteChoice } from "./preview-rules";
import { openWork } from "./work";
import { themeChoice, windowColours, type Theme } from "./theme";
import { releaseVersion } from "./version";

/** How long the last window waits, out of sight, for what was sent from it. */
const LAST_SENDS_MS = 10_000;

export interface MainOptions {
  /** What `ragon app` asked for: Work with a folder or thread, or `null` for Ask. */
  work: WorkTarget | null;
  /** The audit's session: the window hidden, its app-server started, quit after this many seconds. */
  audit: number | null;
}

type View = "ask" | "work";

/** What a link or a second `ragon app` names for a window to show (args.ts). */
type LinkPayload = Extract<ForView, { channel: "link" }>["payload"];

interface AppWindow {
  win: BrowserWindow;
  kind: WindowKind;
  /** What the window opened on, and what `work/target` answers it: a folder or a thread from `ragon app` or a link. */
  target: WorkTarget;
  /** The view a full window shows now (its page says), for New Window and the session. */
  view?: View;
}

interface Opening {
  kind: WindowKind;
  view?: View;
  popout?: string;
  target?: WorkTarget;
  bounds?: Electron.Rectangle;
  maximized?: boolean;
}

const resourcesPath = () => (app.isPackaged ? process.resourcesPath : null);

/** One of the account's known folders; a Windows account without it (a service login, a removed Documents) gets the home folder instead of an error. */
const knownFolder = (name: "desktop" | "documents" | "downloads"): string => {
  try {
    return app.getPath(name);
  } catch {
    return app.getPath("home");
  }
};

export async function main(options: MainOptions): Promise<void> {
  // The page is the built renderer beside this bundle, packaged or not: app:// serves files,
  // never Vite's dev server.
  serve(path.join(__dirname, "..", "renderer", "main_window"));

  /** Every window of the app's own page, by its webContents id: full windows, and pop-outs. */
  const appWindows = new Map<number, AppWindow>();
  const sshProjects = new Map<number, SshProject>();
  const closeSshProject = (id: number) => {
    sshProjects.get(id)?.close();
    sshProjects.delete(id);
  };
  // Hidden for the audit's session and for an end-to-end test (`RAGON_HIDDEN=1`).
  const show = options.audit === null && !process.env.RAGON_HIDDEN;

  const prefs = new Prefs(app.getPath("userData"));
  const remoteAwake = new RemoteAwake(() => options.audit === null && remoteSessionsEnabled(codexHome()), watchExternalPower);
  remoteAwake.setPreference(prefs.read().keepRemoteAwake === true);
  const sshConnections = new SshConnections(app.getPath("home"), prefs);
  // The theme (theme.ts): the preference is nativeTheme's source before any window opens, so the
  // first paint, the native menus and the page's media query all have it.
  nativeTheme.themeSource = themeChoice(prefs.read().theme);
  const shownTheme = (): Theme => (nativeTheme.shouldUseDarkColors ? "dark" : "light");
  const notices = new Notices();
  /** Who shows what, who owns each thread's composer, and the routing of the one channel (windows.ts). */
  const hub = new WindowHub();
  /** The terminal tabs every window sees, with their recent output (terminal-mirror.ts). */
  const terminals = new TerminalMirror();
  /** The full windows open now, for the next start (window-state.ts); the audit's session keeps none. */
  const session = new WindowSession(path.join(app.getPath("userData"), "windows.json"), path.join(app.getPath("userData"), "window-state-work.json"));
  const alive = (entry: BrowserWindow | null | undefined): entry is BrowserWindow => entry !== null && entry !== undefined && !entry.isDestroyed();
  const windows = () => [...appWindows.values()].map((entry) => entry.win).filter(alive);
  /** The app's window the sender is (a full one or a pop-out), or null for anything else. */
  const windowFor = (senderId: number) => windows().find((entry) => entry.webContents.id === senderId) ?? null;
  /** The most recently focused window of one of `kinds` (a hidden one counts: the tray brings it back). */
  const recent = (kinds: WindowKind[] = ["full"]): BrowserWindow | null => {
    const id = hub.mostRecent(kinds);
    const entry = id === null ? undefined : appWindows.get(Number(id));
    return alive(entry?.win) ? entry.win : null;
  };
  const send = (target: BrowserWindow, message: ForView) => {
    const contents = target.webContents;
    if (contents.isDestroyed()) return;
    for (const piece of chunked(message)) contents.send(CHANNEL_FOR_VIEW, piece);
  };
  /** Tells every window who owns which thread's composer and who answers for the rest. */
  const sendWindows = () => {
    for (const target of windows()) send(target, { channel: "windows", payload: hub.state(String(target.webContents.id)) });
  };
  const sendTerminals = () => {
    const list = terminals.list();
    for (const target of windows()) send(target, { channel: "terminals", payload: list });
  };
  // The company-account sign-in (company-login.ts): the server's device-code login, its page in the system browser.
  const companyLogin = new CompanyLogin((url) => shell.openExternal(url));
  let accountIpc: AccountIpc;
  const deliver = (message: ForView) => {
    if (message.channel === "work://message") {
      const ended = message.payload as { method?: unknown; params?: { loginId?: unknown; success?: unknown; name?: unknown; threadId?: unknown } } | null;
      if (ended?.method === "account/login/completed") companyEnded(accountIpc, ended.params);
      if (ended?.method === "mcpServer/oauthLogin/completed" && ended.params?.threadId == null && typeof ended.params?.name === "string") mcpSignin.finished(ended.params.name);
      // A finished turn, an approval or a question waiting: a notification, as Settings › Notifications says;
      // a click shows the thread.
      const notice = notices.take(message.payload, () => prefs.read());
      if (notice) notify(windows(), notice, () => showThread(notice.threadId ?? null));
      if (petStatus.observe(message.payload)) sendPet();
      recentQuestions.observe(message.payload);
      terminals.observe(message.payload);
      const routed = hub.incoming(message.payload);
      for (const delivery of [routed, ...(routed.also ?? [])]) {
        for (const target of windows()) {
          if (delivery.to === "all" || String(target.webContents.id) === delivery.to) send(target, { channel: "work://message", payload: delivery.payload });
        }
      }
      return;
    }
    if (message.channel === "work://exit") {
      mcpSignin.reset();
      syncHost?.stop();
      remoteSessions.closeAll();
      hub.reset();
      terminals.clear();
      sendTerminals();
      petStatus.reset();
      recentQuestions.reset();
      sendPet();
    }
    for (const target of windows()) send(target, message);
  };
  const server = new AppServer(
    resourcesPath(),
    {
      deliver,
      busyChanged: (busy) => {
        // Settings › General and Notifications (prefs.json): prevent sleep, and when a finished turn notifies.
        keepAwake(busy && prefs.read().preventSleep !== false);
      },
    },
    { bundledOnly: options.audit !== null && app.isPackaged, appVersion: releaseVersion(app.getVersion(), resourcesPath()) },
  );
  // The app as a sync host (sync-host.ts, specs/DREAMFERENCE_RAGON_SYNC.md §18): while this device is
  // paired and its agent has found the hub, another device follows the turns of this app-server and
  // sends, approves, stops and starts through it, under the same policy. What it did is said on the
  // owner's screen: a notification, and `sync://notice` to every window. Never in the audit's session.
  const syncHost = options.audit === null
    ? new SyncHost(server, {
      told: (text, thread) => {
        for (const target of windows()) send(target, { channel: "sync://notice", payload: { text, thread } });
        // As any other notice: only when no window is in front (the page shows it then).
        notify(windows(), { title: "Ragon", body: text, always: false }, () => showThread(thread));
      },
    })
    : null;

  /** What went wrong with a window's page in the audit's session (audit.ts). */
  const auditPageProblems: string[] = [];
  /** Opens a window of the app: a full one, or a thread popped out. */
  function openWindow(opening: Opening): BrowserWindow {
    const win = openWork({
      preload: path.join(__dirname, "preload.cjs"), show, theme: shownTheme(), view: opening.view,
      popout: opening.popout,
      bounds: opening.bounds, maximized: opening.maximized,
    });
    const id = win.webContents.id;
    const key = String(id);
    appWindows.set(id, { win, kind: opening.kind, target: opening.target ?? { cwd: null, thread: null }, view: opening.view });
    hub.open(key, opening.kind);
    if (opening.popout) hub.show(key, opening.popout, true);
    if (opening.kind === "full" && options.audit === null) {
      session.add(key, { view: opening.view ?? "ask", ...(opening.bounds ? { bounds: opening.bounds } : {}), ...(opening.maximized ? { maximized: true } : {}) },
        () => ({ bounds: win.getNormalBounds(), maximized: win.isMaximized() }));
      follow(win, (state) => session.update(key, state));
    }
    if (options.audit !== null) {
      // Capture uncaught renderer errors from initial navigation through audit exit, and check live
      // .composer DOM presence when the audit timer fires instead of latching on initial paint.
      win.webContents.on("console-message", (...args: unknown[]) => {
        const problem = auditConsoleProblem(args[0], ...args.slice(1));
        if (problem) auditPageProblems.push(problem);
      });
      win.webContents.on("dom-ready", () => {
        void win.webContents.executeJavaScript(AUDIT_INSTALL_OBSERVERS_SCRIPT)
          .catch(() => { auditPageProblems.push("the window's composer could not be inspected"); });
      });
      win.webContents.on("render-process-gone", (_event, details) => auditPageProblems.push(`the renderer is gone: ${details.reason}`));
      win.webContents.on("did-fail-load", (_event, code, description, url, isMainFrame) => {
        if (isMainFrame) auditPageProblems.push(`the page ${url} failed to load: ${description} (${code})`);
      });
    }
    for (const event of ["did-navigate", "render-process-gone"] as const) win.webContents.on(event as "did-navigate", () => hub.pageGone(key));
    win.on("focus", () => {
      hub.focus(key);
      session.focused(key);
      sendWindows();
    });
    // Settings › General: closing the last full window can leave the app in the tray (DESKTOP_PARITY_CLAUDE
    // §4.2), so Quick Entry and running turns go on; off by default, and never in the audit's session.
    // Quit (Ctrl+Q, the tray, the menu, a signal) still ends everything. Any other window just closes.
    let held = false;
    win.on("close", (event) => {
      const open = [...appWindows.values()].filter((entry) => entry.win !== win && alive(entry.win));
      const others = open.some((entry) => entry.kind === "full");
      if (opening.kind === "full" && !quitting && !others && options.audit === null && prefs.read().keepInTray === true) {
        event.preventDefault();
        win.hide();
        return;
      }
      // The app ends with its last window. What was sent from it goes to the agent first; if it does not, the window is there again with it.
      if (!quitting && !open.length && options.audit === null && hub.sends.busy && !held) {
        event.preventDefault();
        held = true;
        win.hide();
        void hub.sends.sent(LAST_SENDS_MS).then((sent) => {
          if (!alive(win)) return;
          if (sent) return win.close();
          win.show();
          held = hub.sends.busy;
        });
        return;
      }
      if (opening.kind === "full" && options.audit === null) session.closing(key, quitting || !others);
    });
    win.on("closed", () => {
      closeSshProject(id);
      remoteSessions.close(id);
      appWindows.delete(id);
      hub.close(key);
      sendWindows();
      // A popped-out chat keeps the app: it quits with the last window that shows a chat.
      if (!quitting && options.audit === null && !recent(["full", "popout"])) {
        tasks.stopAll();
        app.quit();
      }
    });
    sendWindows();
    return win;
  }

  /**
   * Brings the most recent full window forward on `view` (and what `link` names), opening one when
   * none is open: the menu's Ask and Work, the tray, `ragon app`, a link, the pet, Quick Entry.
   */
  const showView = (view: View, link?: LinkPayload) => {
    const existing = recent(["full"]);
    if (existing) {
      if (existing.isMinimized()) existing.restore();
      if (show) {
        existing.show();
        existing.focus();
      }
      send(existing, { channel: "view", payload: view });
      if (link) {
        const entry = appWindows.get(existing.webContents.id);
        if (entry) entry.target = { cwd: link.cwd, thread: link.thread };
        send(existing, { channel: "link", payload: link });
      }
      return existing;
    }
    return openWindow({ kind: "full", view, target: link });
  };
  /** Shows a thread: the window whose composer it is, brought forward, or the most recent full window. */
  const showThread = (thread: string | null) => {
    const owner = thread ? hub.owner(thread) : null;
    const entry = owner === null ? undefined : appWindows.get(Number(owner));
    if (entry && alive(entry.win)) {
      if (entry.win.isMinimized()) entry.win.restore();
      if (show) {
        entry.win.show();
        entry.win.focus();
      }
      return;
    }
    showView("work", thread ? { cwd: null, thread } : undefined);
  };
  /** New Window (Ctrl/Cmd+Shift+N): a full window beside the one it came from, on its view, showing nothing yet. */
  const newWindow = (from: BrowserWindow | null, view?: View) => {
    const source = from && appWindows.get(from.webContents.id)?.kind === "full" ? from : recent(["full"]);
    const bounds = source ? cascade(source.getNormalBounds(), screen.getDisplayMatching(source.getNormalBounds()).workArea) : undefined;
    return openWindow({ kind: "full", view: view ?? (source ? appWindows.get(source.webContents.id)?.view : undefined) ?? "ask", bounds });
  };
  /** The app's access token lasts an hour and only `ragon` renews it: `login status` does, for an app left idle. */
  const renewSignIn = async () => {
    const ragon = findRagon(resourcesPath());
    if (ragon) await runRagon(ragon, ["login", "status", "--json"], process.env);
  };
  let quitting = false;
  app.on("before-quit", () => {
    quitting = true;
    handoff.appCloses();
    session.freeze();
  });
  const actions = {
    openAsk: () => showView("ask"),
    openWork: () => showView("work"),
    newWindow: (from: BrowserWindow | null) => newWindow(from),
    // File › New Thread, Open Folder…, Settings… (DESKTOP §16 B20): the window in front, or the most recent full one.
    command: (command: MenuCommand, from: BrowserWindow | null) => {
      const target = from && appWindows.has(from.webContents.id) ? from : recent(["full"]);
      if (!target) return showView("work");
      target.show();
      target.focus();
      send(target, { channel: "command", payload: command });
    },
    // Help › Show Logs: $CODEX_HOME/log, where `ragon app` writes ragon-app.log and ragon writes its own.
    showLogs: () => {
      const home = codexHome();
      if (!home) return;
      const logs = path.join(home, "log");
      void fs.promises.mkdir(logs, { recursive: true }).then(() => shell.openPath(logs)).catch(() => {});
    },
  };

  /** Gives every window the theme shown now: its background, its title bar's symbols, the page's tokens. */
  function paintTheme(): void {
    const theme = shownTheme();
    const colours = windowColours(theme);
    for (const target of windows()) {
      target.setBackgroundColor(colours.backgroundColor);
      try {
        target.setTitleBarOverlay(colours.titleBarOverlay);
      } catch {
        // No overlay to restyle (macOS draws its own traffic lights).
      }
    }
    deliver({ channel: "theme", payload: theme });
    if (pet && !pet.isDestroyed()) send(pet, { channel: "theme", payload: theme });
    if (quick && !quick.isDestroyed()) send(quick, { channel: "theme", payload: theme });
  }

  // The pet (pet.ts, Phase 3 item 6): a window of its own, shown while Settings › Pets says so.
  const petStatus = new PetStatus();
  /** Night Shift's unread results, for the tray (DESKTOP §16 B41, `syncNight`). */
  let nightCount = 0;
  /** Ask's recent questions for Quick Entry's box (quick.ts, DESKTOP §16 B24). */
  const recentQuestions = new RecentQuestions(() => {
    const home = codexHome();
    return home ? path.join(home, "ask") : null;
  });
  let pet: BrowserWindow | null = null;
  let petPicture: { file: unknown; data: string | null } = { file: null, data: null };
  const petSize = (): PetSize => {
    const size = prefs.read().petSize;
    return size === "small" || size === "large" ? size : "medium";
  };
  const petState = (): PetState => {
    const file = prefs.read().petImage;
    if (file !== petPicture.file) petPicture = { file, data: petImage(file) };
    return { ...petStatus.counts(), size: petSize(), image: petPicture.data, needs: petStatus.needs() };
  };
  function sendPet(): void {
    if (pet && !pet.isDestroyed()) send(pet, { channel: "pet://state", payload: petState() });
    // The tray says how many threads work and wait, from the same state (DESKTOP §16 B20).
    updateTray({ ...petStatus.counts(), night: nightCount });
  }
  // Night Shift's unread results in the tray (DESKTOP §16 B41, nightinbox.ts): counted from the files
  // and the window's marks, every two minutes and whenever a window changes the marks.
  const syncNight = () => {
    const home = codexHome();
    try {
      nightCount = home ? nightUnread(path.join(home, "night"), prefs.read()) : 0;
    } catch {
      nightCount = 0;
    }
    updateTray({ ...petStatus.counts(), night: nightCount });
  };
  const syncPet = () => {
    const wanted = prefs.read().petShown === true;
    if (wanted && (!pet || pet.isDestroyed())) {
      pet = openPet(path.join(__dirname, "preload.cjs"), petSize(), show, shownTheme(), prefs.read().petCorner);
      pet.on("closed", () => (pet = null));
    } else if (!wanted && pet && !pet.isDestroyed()) {
      pet.close();
      pet = null;
    } else if (pet && !pet.isDestroyed()) {
      fitPet(pet, petSize(), false);
      sendPet();
    }
  };
  /** What the pet's window may ask for; nothing else of the app's channel answers it. */
  const keepCorner = keepPetCorner(() => pet, prefs);
  const handlePet = (message: { type?: string; open?: boolean; dx?: number; dy?: number; prompt?: string; thread?: unknown }): unknown => {
    switch (message.type) {
      case "pet/state":
        return petState();
      case "pet/expand":
        if (pet && !pet.isDestroyed()) fitPet(pet, petSize(), Boolean(message.open));
        if (message.open) {
          petStatus.seen();
          sendPet();
        }
        return null;
      case "pet/move": {
        if (!pet || pet.isDestroyed()) return null;
        const [x, y] = pet.getPosition();
        pet.setPosition(Math.round(x + Number(message.dx || 0)), Math.round(y + Number(message.dy || 0)));
        keepCorner();
        return null;
      }
      case "pet/thread": {
        // A thread the bubble listed as needing the user.
        if (!petStatus.listed(message.thread)) return null;
        showThread(message.thread);
        return null;
      }
      case "pet/open": {
        const thread = petStatus.focus();
        if (thread) showThread(thread);
        else showView("ask");
        return null;
      }
      case "pet/ask":
        showView("ask", { cwd: null, thread: null, page: "ask", prompt: String(message.prompt ?? "").slice(0, 4000) });
        return null;
      case "pet/hide":
        prefs.write({ petShown: false });
        syncPet();
        return null;
      default:
        throw new Error("the pet asks for nothing else");
    }
  };

  // Quick Entry (quick.ts, DESKTOP_PARITY_CLAUDE §4.2): the box, made the first time it is asked for
  // and hidden, not closed, after; the system-wide shortcut while Settings › General has it on.
  let quick: BrowserWindow | null = null;
  let quickStatus: QuickStatus = { on: false, shortcut: DEFAULT_SHORTCUT, registered: false, problem: null, code: null };
  const hideQuick = () => {
    if (quick && !quick.isDestroyed() && quick.isVisible()) quick.hide();
  };
  const toggleQuick = () => {
    if (quick && !quick.isDestroyed() && quick.isVisible()) return hideQuick();
    if (!quick || quick.isDestroyed()) {
      quick = openQuick(path.join(__dirname, "preload.cjs"), shownTheme());
      quick.on("blur", hideQuick);
      quick.on("closed", () => (quick = null));
    }
    const size = quickSize(recentQuestions.list().length);
    quick.setResizable(true);
    quick.setContentSize(size.width, size.height);
    quick.setResizable(false);
    placeQuick(quick);
    if (show) {
      quick.show();
      quick.focus();
    }
    send(quick, { channel: "quick://open", payload: null });
  };
  const syncQuick = () => {
    const stored = prefs.read();
    globalShortcut.unregisterAll();
    const shortcut = typeof stored.quickEntryShortcut === "string" && stored.quickEntryShortcut ? stored.quickEntryShortcut : DEFAULT_SHORTCUT;
    quickStatus = { on: stored.quickEntry === true, shortcut, registered: false, problem: null, code: null };
    if (!quickStatus.on) return;
    const keys = accelerator(shortcut);
    if (!keys) {
      Object.assign(quickStatus, quickProblem("keys", shortcut));
    } else if (!shortcutsWork()) {
      Object.assign(quickStatus, quickProblem("wayland", shortcut));
    } else {
      try {
        quickStatus.registered = globalShortcut.register(keys, toggleQuick);
      } catch (error) {
        quickStatus.problem = error instanceof Error ? error.message : String(error);
      }
      if (!quickStatus.registered && !quickStatus.problem) Object.assign(quickStatus, quickProblem("taken", shortcut));
    }
  };
  /** What the box may ask for; nothing else of the app's channel answers it. */
  const handleQuick = (message: { type?: string; prompt?: unknown; thread?: unknown }): unknown => {
    switch (message.type) {
      // The most recent Ask questions, and one of them opened (DESKTOP §16 B24): only a thread the box listed.
      case "quick/recent":
        return recentQuestions.list();
      case "quick/open": {
        if (!recentQuestions.listed(message.thread)) return null;
        hideQuick();
        showThread(message.thread as string);
        return null;
      }
      case "quick/ask": {
        const prompt = quickPrompt(message.prompt);
        hideQuick();
        if (!prompt) return null;
        // A new Ask question, sent at once, in the app window brought forward.
        showView("ask", { cwd: null, thread: null, page: "ask", prompt, send: true });
        return null;
      }
      case "quick/hide":
        hideQuick();
        return null;
      default:
        throw new Error("the quick question asks for nothing else");
    }
  };
  app.on("will-quit", () => globalShortcut.unregisterAll());

  /** Puts the skill and the copies' folder in place, or deletes both, as Settings › Memories says. */
  const syncRecall = () => {
    const home = codexHome();
    if (!home) return;
    try {
      const choice = prefs.recallChoice();
      if (choice === true) enableRecall(home);
      else if (choice === false && (recallOn(home) || fs.existsSync(path.join(home, "ask-history")))) disableRecall(home);
    } catch (error) {
      console.error(`ragon-app: earlier questions: ${error instanceof Error ? error.message : String(error)}`);
    }
  };

  app.setAboutPanelOptions({ applicationVersion: releaseVersion(app.getVersion(), resourcesPath()) });
  installMenu(actions);
  app.on("will-quit", () => session.flush());
  // `.vite/build/../../icons`: inside the asar when packaged, the project's folder otherwise.
  installTray(path.join(__dirname, "..", "..", "icons"), { ...actions, quickQuestion: toggleQuick });
  syncNight();
  setInterval(syncNight, 120_000).unref();
  if (options.audit === null) {
    const reports = new AutomationReports({
      enabled: () => scheduledViewEnabled(codexHome()),
      read: async (route) => {
        const home = codexHome();
        return home ? automationsRequest(home, app.getPath("home"), "GET", route, undefined, renewSignIn) : {};
      },
      show: (report) => notify(windows(), { title: report.title, body: report.body, always: true }, () => showView("work", linkTarget(`ragon://automations/${report.run_id}`))),
    });
    setInterval(() => void reports.look(), 30_000).unref();
  }

  // The one channel from the page.
  const fromView = new Reassembler();
  ipcMain.handle(CHANNEL_FROM_VIEW, async (event: IpcMainInvokeEvent, data: unknown) => {
    if (pet && !pet.isDestroyed() && event.sender.id === pet.webContents.id) return handlePet(data as { type?: string });
    if (quick && !quick.isDestroyed() && event.sender.id === quick.webContents.id) return handleQuick(data as { type?: string; prompt?: unknown; thread?: unknown });
    const own = windowFor(event.sender.id);
    if (!own) throw new Error("only the app's windows talk to the agent");
    let message = data;
    if (isChunk(data)) {
      message = fromView.take(data);
      if (message === undefined) return null;
    }
    // A refusal is an answer, not a crash: the page gets it as an error, the main process's log stays quiet.
    try {
      return await handle(message as FromView, own);
    } catch (error) {
      return { [FAILED]: error instanceof Error ? error.message : String(error) };
    }
  });
  ipcMain.on(CHANNEL_CHUNK_ACK, () => {});

  /**
   * Refuses what would reach the network for a thread at `/airgapped on` (push, the forge's page), or when `ragon airgapped` did not answer.
   * `cwd` is the project's folder when there is one: `ragon` reads that repository's own setting there, so a project's `on` is seen too.
   */
  const offline = async (thread: string | null, what: string, cwd: string | null = null) => {
    const ragon = findRagon(resourcesPath());
    const level = ragon ? await airgappedLevel(ragon, thread, cwd) : levelWithoutRagon();
    if (countsAsOn(level)) throw new Error(`airgapped is on (${level.source}): ${what} would reach the network`);
  };
  const mcpSignin = new McpSignin(codexHome, () => findRagon(resourcesPath()), server, async ({ thread, cwd }) => {
    const ragon = findRagon(resourcesPath());
    if (!ragon || countsAsOn(await airgappedLevel(ragon, thread, cwd))) throw new Error(MCP_SIGNIN_BLOCKED);
  }, (url) => shell.openExternal(url));
  const remoteSessions = new RemoteSessions(
    codexHome,
    () => offline(null, "remote sessions"),
    (id, payload) => {
      const window = windowFor(id);
      if (window) send(window, { channel: "remote-sessions://event", payload });
    },
    options.audit === null,
  );
  followRemoteSwitch({
    enabled: () => remoteSessionsEnabled(codexHome()), awake: remoteAwake, sessions: remoteSessions, sshProjects, closeSshProject, server,
  });
  /** Preview tabs (preview.ts): their rules read Settings › Browser and the thread's air-gap level. */
  const previews = new Previews(
    (target, event) => send(target, { channel: "preview://event", payload: event }),
    () => {
      const stored = prefs.read();
      const sites = (typeof stored.previewSites === "object" && stored.previewSites !== null && !Array.isArray(stored.previewSites) ? stored.previewSites : {}) as Record<string, SiteChoice>;
      return { sites, devTools: stored.previewDevTools === true };
    },
    async (thread, cwd) => {
      const ragon = findRagon(resourcesPath());
      return countsAsOn(ragon ? await airgappedLevel(ragon, thread, cwd) : levelWithoutRagon());
    },
  );
  /** Settings › Node: the last list the window was given, whose choices alone it may send back. */
  const tasks = new Tasks((event) => deliver({ channel: "task://event", payload: event }));
  const adminSession = new AdminSession(codexHome, app.getPath("home"));
  const adminForwarder = new AdminForwarder(() => adminSession.target(), undefined, (nodeId) => adminSession.caFor(nodeId));
  accountIpc = followedAccount({ server, ragon: () => findRagon(resourcesPath()), locale: () => app.getLocale(), session: adminSession, companyLogin, stopServer: () => server.stop() }, codexHome, deliver);
  const handle = createMessageHandler({
    accountIpc, adminForwarder, appWindows, hub, offline, openWindow, newWindow,
    paintTheme, petStatus, prefs, previews, server, session, showThread, syncHost, tasks, terminals,
    send, sendPet, sendTerminals, sendWindows, syncNight, syncPet, syncQuick, syncRecall,
    quickStatus: () => quickStatus, saveWindowState: options.audit === null, renewSignIn,
    startupAudit: options.audit !== null, sshProjects, closeSshProject, sshConnections, mcpSignin, remoteAwake, remoteSessions,
  });

  // The system's theme changed, or the preference did (themeSource): every window repaints its own
  // background and the overlay's symbols, and each page, the pet's included, is told (theme.ts).
  // Electron on Linux does not always pass a system change on to the page's media query, so the
  // message, not the query, is what the page follows.
  nativeTheme.on("updated", paintTheme);

  // A second instance (the single-instance lock hands it over), or a `ragon://` link: show what it
  // asked for in the most recent window, or in a new one when none is open; never a second app.
  app.on("second-instance", (_event, argv, _cwd, data) => {
    const extra = (data as { argv?: string[] } | undefined)?.argv ?? argv.slice(1);
    const asked = require("./args").workTarget(extra) as WorkTarget | null;
    // `ragon://quick`: the box, as the shortcut opens it (a Wayland desktop's own key binding).
    if (asked?.page === "quick") return toggleQuick();
    if (asked) showView("work", asked);
    else showView("ask");
  });
  app.on("open-url", (event, url) => {
    event.preventDefault();
    const asked = require("./args").linkTarget(url) as WorkTarget;
    if (asked.page === "quick") return toggleQuick();
    showView("work", asked);
  });
  // macOS: a Dock click brings back the window that "keep in the tray" hid.
  app.on("activate", () => {
    // The tray hides the full window while a popped-out chat may have been focused since: the hidden one comes first.
    const full = recent(["full"]);
    const existing = full && !full.isVisible() ? full : recent(["full", "popout"]);
    if (!existing) return;
    if (existing.isMinimized()) existing.restore();
    if (show) {
      existing.show();
      existing.focus();
    }
  });
  app.on("window-all-closed", () => {
    if (quitting) return;
    tasks.stopAll();
    server.stop();
    app.quit();
  });
  app.on("before-quit", (event) => {
    remoteAwake.setPreference(false);
    syncHost?.stop();
    remoteSessions.closeAll();
    closeLocalWebSession();
    server.stop();
    // The timer exits directly after evaluating the verdict. An ordinary quit skips that check.
    if (options.audit !== null) {
      event.preventDefault();
      console.error("ragon-app: audit: quit before the startup verdict");
      tasks.stopAll();
      app.exit(1);
    }
  });
  // Incognito questions open when the app quits, or left by one that crashed, are deleted
  // (DESKTOP_PARITY_CLAUDE §4.3); never in the audit's session, which touches no question.
  const sweep = () => {
    try {
      server.incognito("sweep");
    } catch {
      // No home folder: no Ask folders either.
    }
  };
  if (options.audit === null) {
    sweep();
    app.on("will-quit", sweep);
  }
  // Node's own teardown, after the last window and before the process ends, waits for every file-system
  // request still pending, and a read a macOS folder-access prompt holds never ends: the main process
  // stayed alive, windowless, after SIGTERM (a Mac test), past the fallback below. With such a
  // read pending, the app ends here, at the last moment JavaScript runs, without that teardown.
  const hardExit = () => process.kill(process.pid, "SIGKILL");
  app.on("will-quit", () => {
    if (userFs.pendingCalls() > 0) hardExit();
  });
  // Windows: what ends the server also ends what that was just starting (ragon-tracker#6913), and would itself end with
  // this process before it has done so. So it is waited for, and for each server stopped before. Its time is limited (`STOP_MS`).
  let serverEnded = process.platform !== "win32";
  app.on("will-quit", (event) => {
    if (serverEnded) return;
    event.preventDefault();
    void server.stop();
    void server.allStopped().finally(() => {
      serverEnded = true;
      app.quit();
    });
  });
  // A SIGTERM (logging out, `kill`, a service manager) or a Ctrl+C in the terminal that started the
  // app quits it as the menu's Quit does, the agent's server and the tasks with it; a quit that has
  // not finished within five seconds (on a Mac one stopped the server and left the window open)
  // ends the app regardless.
  for (const signal of ["SIGTERM", "SIGINT"] as const) {
    process.on(signal, () => {
      tasks.stopAll();
      server.stop();
      setTimeout(() => (userFs.pendingCalls() > 0 ? hardExit() : app.exit(0)), 5_000);
      app.quit();
    });
  }

  // The e2e's stand-in for a folder-access prompt nobody answers: a read of a FIFO no one writes,
  // which holds a libuv worker for good (app.e2e.ts, "quits while a read hangs").
  if (process.env.RAGON_TEST_PENDING_READ) void userFs.readText(process.env.RAGON_TEST_PENDING_READ).catch(() => {});

  // The windows open when the app last quit, where they were (window-state.ts), then the one
  // `ragon app` asked for: no argument opens Ask, a folder, a thread or `--work` open Work, in the most
  // recent window. The audit's session opens one hidden window and no other.
  const restored = options.audit === null ? session.restored() : [];
  for (const [index, saved] of restored.entries()) {
    const last = index === restored.length - 1;
    openWindow({ kind: "full", view: last ? (options.work ? "work" : "ask") : saved.view, bounds: saved.bounds, maximized: saved.maximized, target: last ? options.work ?? undefined : undefined });
  }
  if (restored.length === 0) showView(options.work ? "work" : "ask", options.work ?? undefined);
  // Files that Ragon kept in another home folder before: said once.
  const earlier = options.audit === null ? oldHomeNotice() : null;
  if (earlier) {
    void dialog.showMessageBox({ type: "info", message: earlier.message, detail: earlier.detail, buttons: ["OK"] }).then(earlier.told);
  }
  const unread = options.audit === null ? requirementsNotice(codexHome() ?? "") : null;
  if (unread) void dialog.showMessageBox({ type: "warning", ...unread, buttons: ["OK"] });
  // The pet, when Settings › Pets has it on (never in the egress audit's session).
  if (options.audit === null) syncPet();
  // Earlier questions (recall.ts): the skill and the copies' folder as Settings › Memories says.
  if (options.audit === null) syncRecall();
  // Quick Entry's shortcut, when Settings › General has it on (never in the audit's session).
  if (options.audit === null) syncQuick();
  if (options.audit !== null) {
    let serverStarted = true;
    try {
      server.start();
    } catch (error) {
      serverStarted = false;
      console.error(`ragon-app: ${error instanceof Error ? error.message : String(error)}`);
    }
    // The preview tab under audit: the audit's page in a preview, laid over the (hidden) window as a tab would be.
    const page = auditPreview();
    const host = recent(["full"]);
    if (page && host) {
      void previews.open(host, "audit", page, null).then(() => previews.place("audit", { x: 0, y: 0, width: 800, height: 600 }, true))
        .catch((error) => console.error(`ragon-app: the audit's preview: ${error instanceof Error ? error.message : String(error)}`));
    }
    setTimeout(() => {
      void (async () => {
        const target = recent(["full"]) ?? windows()[0] ?? null;
        let snapshot: unknown = null;
        if (target && !target.webContents.isDestroyed()) {
          try {
            snapshot = await Promise.race([
              target.webContents.executeJavaScript(AUDIT_READ_SNAPSHOT_SCRIPT),
              new Promise<null>((resolve) => setTimeout(() => resolve(null), 2_000)),
            ]);
          } catch {
            snapshot = null;
          }
        }
        const inspected = mergeAuditSnapshot(auditPageProblems, snapshot);
        // Quits 0 only when the window still has .composer mounted, recorded no uncaught page errors,
        // and shook hands with the bundled server (audit.ts).
        const verdict = auditVerdict({
          serverStarted,
          composerMounted: inspected.composerMounted,
          handshakeDone: server.ready,
          pageProblems: inspected.pageProblems,
          serverExit: server.running ? null : server.lastExit,
        });
        for (const problem of verdict.problems) console.error(`ragon-app: audit: ${problem}`);
        server.stop();
        if (verdict.code === 0) console.log("ragon-app: startup audit passed");
        app.exit(verdict.code);
      })();
    }, options.audit * 1000);
  }
}

interface MessageHandlerContext {
  accountIpc: AccountIpc;
  adminForwarder: AdminForwarder;
  appWindows: Map<number, AppWindow>;
  hub: WindowHub;
  offline: (thread: string | null, what: string, cwd?: string | null) => Promise<void>;
  openWindow: (opening: Opening) => BrowserWindow;
  newWindow: (from: BrowserWindow, view?: View) => void;
  paintTheme: () => void;
  petStatus: PetStatus;
  prefs: Prefs;
  previews: Previews;
  server: AppServer;
  session: WindowSession;
  showThread: (thread: string | null) => void;
  syncHost: Pick<SyncHost, "start"> | null;
  tasks: Tasks;
  terminals: TerminalMirror;
  send: (target: BrowserWindow, message: ForView) => void;
  sendPet: () => void;
  sendTerminals: () => void;
  sendWindows: () => void;
  syncNight: () => void;
  syncPet: () => void;
  syncQuick: () => void;
  syncRecall: () => void;
  quickStatus: () => QuickStatus;
  saveWindowState: boolean;
  renewSignIn: () => Promise<void>;
  /** The startup audit's session, which opens no SSH project. */
  startupAudit: boolean;
  /** Each window's SSH project, by the window's web contents id. */
  sshProjects: Map<number, SshProject>;
  closeSshProject: (id: number) => void;
  sshConnections: SshConnections;
  mcpSignin: McpSignin;
  remoteAwake: Pick<RemoteAwake, "available" | "setPreference">;
  /** This app's own connections to other paired computers (remote-sessions.ts). */
  remoteSessions: Pick<RemoteSessions, "closeAll" | "handle">;
}

/** The full-window IPC router. Electron's listener supplies the verified sender window. */
export function createMessageHandler({
  accountIpc, adminForwarder, appWindows, hub, offline, openWindow, newWindow,
  paintTheme, petStatus, prefs, previews, server, session, showThread, syncHost, tasks, terminals,
  send, sendPet, sendTerminals, sendWindows, syncNight, syncPet, syncQuick, syncRecall,
  quickStatus, saveWindowState, renewSignIn,
  startupAudit, sshProjects, closeSshProject, sshConnections, mcpSignin, remoteAwake, remoteSessions,
}: MessageHandlerContext) {
  let editors: Editor[] | null = null;
  const worktreeCleanup = new WorktreeCleanup();
  const worktreeStarts = new WorktreeStarts(prefs);
  /** The worktree root the page read from the agent's config, or `$CODEX_HOME/worktrees`. */
  const worktreeRoot = (root: string | null) => {
    if (root) return worktree.checkWorktreeRoot(root);
    const home = codexHome();
    if (!home) throw new Error("there is no CODEX_HOME for the worktrees");
    return worktree.defaultRoot(home);
  };
  /** A folder the page names for Open: absolute and existing. */
  // Asynchronous (userfs.ts): a folder macOS guards must not stop the main thread while its prompt waits.
  const folder = async (dir: unknown): Promise<string> => {
    if (typeof dir !== "string" || !path.isAbsolute(dir) || !(await userFs.isDirectory(dir))) throw new Error("not a folder");
    return dir;
  };

  /** MCP bundles picked and shown, not installed yet (DESKTOP §16 B45): the token the page holds, to the file and the name it was shown. */
  const pickedBundles = new Map<string, { file: string; name: string }>();

  // A thread opened and not written to yet is known to the app's own server only (worktree-use.ts).
  setOpenThreads((threadId) => server.request("thread/read", { threadId, includeTurns: false })
    .then((reply) => (reply as { result?: { thread?: { cwd?: string } } }).result?.thread?.cwd ?? null));

  const fileEdits = new FileEdits();
  const pickedFolders = new WeakMap<BrowserWindow, string>();
  const fileEditOn = () => desktopFileEdit(process.env.DREAMFERENCE_CONFIG_PATH ||
    path.join(process.env.XDG_CONFIG_HOME || path.join(app.getPath("home"), ".config"), "dreamference", "config.toml"));
  const fileEditRoots = async (window: BrowserWindow): Promise<string[]> => {
    const threadId = hub.shown(String(window.webContents.id));
    const task = threadId
      ? server.request("thread/read", { threadId, includeTurns: false }).then((reply) =>
        (reply as { result?: { thread?: { cwd?: string } } }).result?.thread?.cwd).catch(() => undefined)
      : undefined;
    const projects = server.request("project/list", { limit: 200 }).then((reply) =>
      (reply as { result?: { data?: { roots: { path: string }[]; metadata?: Record<string, string> | null }[] } }).result?.data ?? []);
    const [cwd, listed] = await Promise.all([task, projects.catch(() => [])]);
    const opened = pickedFolders.get(window) ?? appWindows.get(window.webContents.id)?.target.cwd;
    return [
      ...(cwd ? [cwd] : []),
      ...(opened ? [opened] : []),
      ...listed.filter((project) => project.metadata?.["ragon.removed"] !== "1").flatMap((project) => project.roots.map((root) => root.path)),
    ];
  };

  let accountChange = 0;
  let signingOut = 0;
  /** Reads the account here, and gives deferred writes a check for a sign-out that overtakes them. */
  const requireAccount = async (): Promise<() => void> => {
    const started = accountChange;
    const stillCurrent = () => {
      if (started !== accountChange || signingOut) throw new Error(SIGN_IN_FIRST);
    };
    stillCurrent();
    const ragon = accountIpc.ragon();
    const state = ragon ? await accountState(ragon, accountIpc.locale()).catch(() => null) : null;
    stillCurrent();
    if (gateShut(state, false, false)) throw new Error(SIGN_IN_FIRST);
    if (!accountConfirmed(state)) throw new Error(ACCOUNT_UNREAD);
    return stillCurrent;
  };

  /** Settles when the handoff in progress has ended; null while there is none. */
  let handoffInProgress: Promise<void> | null = null;
  const checkoutReservations = new Map<string, {
    owner: BrowserWindow; operation: "move" | "use" | "cleanup"; thread: string | null; roots: string[];
    moving: boolean; release: () => void;
  }>();
  // Every window is told when something came back for it: it takes it then.
  hub.sends.changed = sendWindows;
  /** Whether the server has the message `id`: in the chat's turns, or still in its queue. */
  const hasMessage = async (threadId: string, id: string): Promise<boolean | null> => {
    // One after the other: a message goes from the queue to the chat, never back.
    const queue = (await server.request("thread/queue/list", { threadId })) as { result?: { data?: { clientUserMessageId?: unknown }[]; nextCursor?: unknown } };
    const read = (await server.request("thread/read", { threadId, includeTurns: true })) as
      { result?: { thread?: { status?: { type?: unknown }; turns?: { items?: { clientId?: unknown }[] }[] } } };
    const turns = read.result?.thread?.turns;
    if (turns?.some((turn) => turn.items?.some((item) => item.clientId === id)) || queue.result?.data?.some((item) => item.clientUserMessageId === id)) return true;
    // A turn that just started may not have its message yet.
    return turns && read.result?.thread?.status?.type !== "active" && queue.result?.data && !queue.result.nextCursor ? false : null;
  };
  const rootKey = (root: string) => process.platform === "win32" ? path.normalize(root).toLowerCase() : root;
  return async function handle(message: FromView, own: BrowserWindow): Promise<unknown> {
    // Admin mode: checked against `adminActions` here, then forwarded over HTTPS under the pin (admin-forward.ts).
    if (typeof message.type === "string" && message.type.startsWith("admin/")) return adminForwarder.forward(message);
    // Every account/ message goes to the router in ipc-account.ts, which names the ones it answers.
    if (typeof message.type === "string" && message.type.startsWith("account/")) {
      if (message.type === "account/signIn") {
        accountChange += 1;
        remoteSessions.closeAll();
      }
      if (message.type === "account/signOut") {
        accountChange += 1;
        signingOut += 1;
        try {
          remoteSessions.closeAll();
          return await accountMessage(message as AccountMessage, accountIpc);
        } finally {
          signingOut -= 1;
        }
      }
      return accountMessage(message as AccountMessage, accountIpc);
    }
    switch (message.type) {
      case "ssh-project/enabled":
        return !startupAudit && sshProjectsEnabled(codexHome());
      case "ssh-project/open": {
        const home = codexHome();
        if (startupAudit || !sshProjectsEnabled(home)) throw new Error("SSH projects are disabled.");
        const { host, cwd } = sshProjectTarget(message.host, message.cwd);
        const ssh = programOnPath("ssh");
        if (!ssh) throw new Error("Install OpenSSH to open an SSH project.");
        const ragon = findRagon(resourcesPath());
        if (!ragon || countsAsOn(await airgapped(ragon, null))) throw new Error("SSH projects require airgapped to be off.");
        if (own.isDestroyed()) throw new Error("The project window was closed.");
        const id = own.webContents.id;
        if (sshProjects.has(id)) throw new Error("Disconnect the current SSH project first.");
        const project = new SshProject(home, (payload) => send(own, { channel: "ssh-project://message", payload }), (payload) => {
          closeSshProject(id);
          send(own, { channel: "ssh-project://exit", payload });
        });
        sshProjects.set(id, project);
        try {
          const answer = await dialog.showMessageBox(own, {
            type: "question", buttons: ["Connect", "Cancel"], defaultId: 1, cancelId: 1,
            message: `Connect to ${host} over SSH?`,
            detail: `Ragon will start or reuse its app-server on that host and open ${cwd} there.`,
          });
          if (answer.response !== 0 || sshProjects.get(id) !== project) throw new Error("SSH connection canceled.");
          const checkAccount = await requireAccount();
          if (sshProjects.get(id) !== project) throw new Error("SSH connection canceled.");
          checkAccount();
          return await project.open(ssh, host, cwd);
        } catch (error) {
          if (sshProjects.get(id) === project) closeSshProject(id);
          throw error;
        }
      }
      case "ssh-project/send": {
        const id = own.webContents.id;
        const project = sshProjects.get(id);
        if (!project) throw new Error("The SSH project is disconnected.");
        const rpc = message.message as { method?: unknown } | null;
        const method = rpc?.method;
        if (typeof method !== "string" || (method !== "initialized" && !behindTheGate(method))) {
          const checkAccount = await requireAccount();
          if (sshProjects.get(id) !== project) throw new Error("The SSH project is disconnected.");
          checkAccount();
        }
        project.send(message.message);
        return null;
      }
      case "ssh-project/close":
        closeSshProject(own.webContents.id);
        return null;
      case "work/start": {
        const started = server.start();
        syncHost?.start();
        return started.started ? started : { ...started, approve_for_me: await server.approvalReviewStatus() };
      }
      case "remote-sessions":
        return isControllerAction(message) ? remoteSessions.handle(own.webContents.id, message) : server.remoteSessions(message);
      case "work/send": {
        // Routed per window, refused when the thread's composer is in another window (windows.ts),
        // then vetted against the policy like every message (server.ts).
        const routed = hub.outgoing(String(own.webContents.id), message.message);
        if (routed.reply) send(own, { channel: "work://message", payload: routed.reply });
        if (routed.send !== null) {
          const request = routed.send;
          const method = (request as { method?: unknown }).method;
          const send = () => server.send(request, message.waited_ms);
          // The app-server serializes config/read with both writes. Holding dispatch here also
          // prevents a write submitted after that read from running while Git removes a checkout.
          if (method === "config/value/write" || method === "config/batchWrite") await worktreeCleanup.serialize(send);
          else await send().catch((error: unknown) => {
            hub.sends.notAsked((request as { id?: unknown }).id);
            throw error;
          });
        }
        // The page answered a request for the user (an approval): the pet stops waiting on it.
        const sent = message.message as { id?: unknown; method?: unknown; result?: unknown; error?: unknown };
        if (sent && sent.id !== undefined && sent.method === undefined && petStatus.answered(sent.id)) sendPet();
        return null;
      }
      case "window/popout":
        // The thread moves into a window of its own and takes its composer with it.
        openWindow({ kind: "popout", popout: String(message.thread) });
        return null;
      case "window/new":
        newWindow(own, message.view === "work" ? "work" : message.view === "ask" ? "ask" : undefined);
        return null;
      case "window/state":
        return hub.state(String(own.webContents.id));
      case "window/showing": {
        // The page says what it shows: the composer's owner may change, and the session keeps the view.
        const entry = appWindows.get(own.webContents.id);
        const view: View = message.view === "work" ? "work" : "ask";
        if (entry && entry.kind === "full" && entry.view !== view) {
          entry.view = view;
          if (saveWindowState) session.update(String(own.webContents.id), { view });
        }
        hub.show(String(own.webContents.id), typeof message.thread === "string" ? message.thread : null);
        sendWindows();
        return hub.state(String(own.webContents.id));
      }
      case "window/take":
        if (typeof message.thread !== "string" || hub.shown(String(own.webContents.id)) !== message.thread) throw new Error("a window takes the composer of the thread it shows");
        hub.show(String(own.webContents.id), message.thread, true);
        sendWindows();
        return hub.state(String(own.webContents.id));
      case "window/show-thread":
        showThread(typeof message.thread === "string" ? message.thread : null);
        return null;
      case "terminal/list":
        return terminals.list();
      case "terminal/publish":
        if (terminals.publish(message.session)) sendTerminals();
        return null;
      case "terminal/forget":
        if (terminals.forget(message.processId)) sendTerminals();
        return null;
      case "terminal/backlog":
        return terminals.backlog(message.processId);
      case "window/always-on-top":
        own.setAlwaysOnTop(Boolean(message.on));
        return own.isAlwaysOnTop();
      case "app/home":
        return app.getPath("home");
      case "node/list": {
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        return listNodes(ragon);
      }
      case "node/install-question":
        return installQuestion({
          platform: process.platform, home: app.getPath("home"), user: os.userInfo().username, env: process.env,
        });
      case "node/install-kind":
        saveInstallKind(app.getPath("home"), message.kind);
        return null;
      case "ssh/list":
        return remoteSessionsEnabled(codexHome()) ? sshConnections.list() : null;
      case "ssh/update":
        if (!remoteSessionsEnabled(codexHome())) throw new Error("Remote sessions are switched off.");
        return sshConnections.update(message.alias, message.choice);
      case "cloud/environments":
        return listCloudEnvironments(codexHome(), app.getPath("home"));
      case "cloud/tasks":
        return listCloudTasks(codexHome(), app.getPath("home"), message.cursor);
      case "cloud/create":
        return createCloudTask(codexHome(), app.getPath("home"), {
          environmentId: message.environmentId,
          environmentLabel: message.environmentLabel,
          branch: message.branch,
          prompt: message.prompt,
        });
      case "cloud/task":
        return readCloudTask(codexHome(), app.getPath("home"), {
          id: message.id,
          environmentId: message.environmentId,
          environmentLabel: message.environmentLabel,
          branch: message.branch,
          prompt: message.prompt,
        });
      case "status/text": {
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        return statusText(ragon, message.kind);
      }
      case "night/list": {
        const home = codexHome();
        if (!home) return { tasks: [], reports: [] };
        const dir = path.join(home, "night");
        return { tasks: readTasks(dir), reports: readReports(dir) };
      }
      case "night/report": {
        const home = codexHome();
        if (!home) throw new Error("there is no CODEX_HOME");
        return readReport(path.join(home, "night", message.archived === true ? ARCHIVE : ""), message.name);
      }
      case "night/add": {
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        return addTask(ragon, message.repo, message.task, message.test, message.on ?? null, message.bestOf ?? null);
      }
      case "night/status":
        return nightStatus(app.getPath("home"), process.platform, codexHome() ?? undefined, findAdmin());
      case "night/drop": {
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        return dropTask(ragon, message.repo, message.id);
      }
      case "night/every-add":
      case "night/every-list":
      case "night/every-drop": {
        // RAGON_ADMIN names another ragon-admin (the e2e's stand-in), as RAGON_GH does for gh.
        const admin = findAdmin();
        if (!admin) throw new Error("ragon-admin is not on PATH: repeating tasks live where Night Shift runs, on the node");
        if (message.type === "night/every-list") return listRepeating(admin);
        if (message.type === "night/every-drop") return dropRepeating(admin, message.id);
        // Each cadence's parameter is checked in cadence.ts (cadenceArgs) before ragon-admin runs.
        return addRepeating(admin, message.repo, message.task, message.test, message.cadence, { weekday: message.weekday, days: message.days, every: message.every, day: message.day });
      }
      case "night/details": {
        const home = codexHome();
        if (!home) throw new Error("there is no CODEX_HOME");
        return taskDetails(path.join(home, "night", message.archived === true ? ARCHIVE : ""), message.id);
      }
      case "night/apply": {
        // A thread's task brought into the thread's checkout (DESKTOP §16 B40): git here, no network.
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        return applyTask(ragon, message.cwd, message.id);
      }
      case "night/note": {
        const home = codexHome();
        return home ? taskNote(path.join(home, "night"), message.id) : null;
      }
      case "night/archive": {
        // Scheduled's search of the archive (DESKTOP §16 B41): files here, read only.
        const home = codexHome();
        return home ? searchArchive(path.join(home, "night"), message.query) : { tasks: [], reports: [] };
      }
      case "night/run": {
        const admin = findAdmin();
        if (!admin) throw new Error("ragon-admin is not on PATH: Night Shift runs on the node");
        await runNow(admin);
        return null;
      }
      case "automations/request": {
        const home = codexHome();
        if (!home) throw new Error("there is no CODEX_HOME");
        const checkAccount = message.method === "GET" ? undefined : await requireAccount();
        return automationsRequest(home, app.getPath("home"), message.method, message.path, message.body,
          renewSignIn, process.platform, machineRequirements(() => findRagon(resourcesPath())), checkAccount);
      }
      case "notify/test":
        notify([own], { title: "Ragon", body: "Notifications reach you like this.", always: true }, () => own.show());
        return null;
      case "insights": {
        const home = codexHome();
        return home ? insights(home) : null;
      }
      case "personal/read": {
        const home = codexHome();
        return home ? { path: path.join(home, "AGENTS.md"), ...readPersonal(home) } : null;
      }
      case "personal/write": {
        const home = codexHome();
        if (!home) throw new Error("there is no CODEX_HOME");
        if (typeof message.version !== "string") throw new Error("Read the personal instructions before saving them");
        return writePersonal(home, message.text, message.version);
      }
      case "ask/upload":
        return server.upload(message);
      case "work/attach": {
        // A pasted image for a Work turn (DESKTOP §16 B13): under $CODEX_HOME, never the project.
        const home = codexHome();
        if (!home) throw new Error("ragon's home folder is unknown: HOME is not set");
        return writeWorkAttachment(home, message);
      }
      case "ask/incognito":
        server.incognito("mark", String(message.thread));
        return null;
      case "ask/forget":
        return server.incognito("forget", String(message.thread));
      case "recall/index": {
        const home = codexHome();
        return home && recallOn(home) ? recallIndex(home) : {};
      }
      case "recall/write": {
        const home = codexHome();
        if (!home || prefs.read().recallQuestions !== true) throw new Error("searching earlier questions is off (Settings › Memories)");
        writeRecall(home, message.thread, message.updatedAt, message.markdown);
        return null;
      }
      case "recall/prune": {
        const home = codexHome();
        return home ? pruneRecall(home, message.keep) : 0;
      }
      case "monitor/status":
        return monitorChip(async (fresh) => {
          const home = codexHome();
          return home ? localWebSession(home, fresh, renewSignIn) : null;
        });
      case "voice/transcribe":
        return transcribe(message, fetch, prefs.read().dictationWords);
      case "work/stop":
        server.stop();
        return null;
      case "work/target":
        return appWindows.get(own.webContents.id)?.target ?? { cwd: null, thread: null };
      case "work/airgapped": {
        const ragon = findRagon(resourcesPath());
        // The page asks after `/airgapped` and on a thread's change: open preview tabs read the level again too.
        void previews.recheck().catch(() => {});
        return ragon ? airgapped(ragon, message.thread) : levelWithoutRagon();
      }
      case "work/advisor-status": {
        const ragon = findRagon(resourcesPath());
        return ragon ? advisorStatus(ragon, { cwd: message.cwd, thread: message.thread }) : { state: "unknown", node: null, level: null };
      }
      case "work/browser-status":
        return server.browserStatus();
      case "work/advise": {
        const ragon = findRagon(resourcesPath());
        if (!ragon) return { ok: false, reason: noRagon() };
        return advise(ragon, message.question, { cwd: message.cwd, thread: message.thread });
      }
      case "work/airgapped-default": {
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        const lines = await setDefault(ragon, message.level);
        await previews.recheck().catch(() => {});
        return lines;
      }
      case "app/language":
        setMenuLanguage(message.locale);
        return null;
      case "app/menu":
        showAppMenu(own, message);
        return null;
      case "context-menu":
        showContextMenu(own, message);
        return null;
      case "git/repos": {
        // The e2e's stand-in for a folder that answers slowly (a macOS access prompt): phase2.e2e.ts, "6 review pane".
        const delay = Number(process.env.RAGON_TEST_GIT_REPOS_DELAY_MS ?? 0);
        if (delay > 0) await new Promise((resolve) => setTimeout(resolve, delay));
        return git.repositories(message.cwd);
      }
      case "git/enclosing":
        return git.enclosing(message.cwd);
      case "git/missing":
        return git.gitToolsMissing();
      case "git/status":
        return git.status(await git.checkRoot(message.root));
      case "git/diff":
        return git.diff(await git.checkRoot(message.root), message.scope, message.commit ?? null);
      case "git/log":
        return git.log(await git.checkRoot(message.root));
      case "git/changes":
        return changedLines(await git.checkRoot(message.root));
      case "git/stage":
        return git.stage(await git.checkRoot(message.root), message.paths);
      case "git/unstage":
        return git.unstage(await git.checkRoot(message.root), message.paths);
      case "git/discard":
        return git.discard(await git.checkRoot(message.root), message.paths, message.expectedDiff);
      case "git/apply": {
        // Check before preparing the patch and again at the write: preparation can yield to a composer move.
        const thread = message.thread;
        const id = String(own.webContents.id);
        const beforeWrite = typeof thread === "string" ? () => {
          if (hub.composerElsewhere(id, thread)) {
            throw new Error("the composer of this thread is in another window: thread/revert is sent from there");
          }
        } : undefined;
        beforeWrite?.();
        return git.apply(await git.checkRoot(message.root), message.patch, { cached: message.cached, reverse: message.reverse, index: message.index, zeroContext: message.zeroContext === true, checkIndex: message.checkIndex === true, since: typeof message.since === "number" ? message.since : null, expectedDiff: message.expectedDiff, beforeWrite });
      }
      case "git/commit":
        return git.commit(await git.checkRoot(message.root), message.message, Boolean(message.all));
      case "git/push": {
        const root = await git.checkRoot(message.root);
        await offline(message.thread, "a push", root);
        return git.push(root, Boolean(message.force));
      }
      case "mcp/signin-available":
        return mcpSignin.enabled();
      case "mcp/signin-start":
        return mcpSignin.start(message.name, message);
      case "mcp/signin-open":
        return mcpSignin.open(message.name, message);
      case "mcp/signout":
        return mcpSignin.signOut(message.name);
      case "open/url": {
        // A link in an answer, after the page has shown its full address and the user said open.
        const url = webUrl(message.url);
        if (!url) throw new Error("only a web address (http or https) opens in the browser");
        await offline(message.thread ?? null, "opening a link");
        await shell.openExternal(url);
        return url;
      }
      case "git/pull-request": {
        const root = await git.checkRoot(message.root);
        await offline(message.thread, "the forge's pull-request page", root);
        const url = await git.pullRequestUrl(root);
        await shell.openExternal(url);
        return url;
      }
      case "worktree/create": {
        const root = worktreeRoot(message.root);
        const options = { sourceCwd: await folder(message.sourceCwd), base: message.base, withChanges: Boolean(message.withChanges), worktreeRoot: root, permanent: message.permanent === true };
        return message.start ? worktreeStarts.create(options, message.sourceCwd, own, typeof message.setup === "string" ? message.setup : undefined) : worktree.create(options);
      }
      case "worktree/bind":
        return worktree.bindThread(await git.checkRoot(message.checkout), message.thread, message.gone);
      case "worktree/starts":
        return worktreeStarts.list(worktreeRoot(message.root));
      case "worktree/start":
        await git.checkRoot(message.checkout);
        return message.operation === "resume" ? worktreeStarts.resume(message.checkout, own) : worktreeStarts.end(message.checkout, message.operation === "linked");
      case "worktree/list":
        return worktree.list(await folder(message.sourceCwd), worktreeRoot(message.root));
      case "worktree/cleanup":
        return worktreeCleanup.run(message, prefs, async () => {
          const reply = await server.request("config/read", {}) as { result?: unknown; error?: unknown };
          return reply.error ? null : reply.result;
        }, worktreeRoot, (threadId) => server.request("thread/read", { threadId, includeTurns: false }), (threadId, checkout) => {
          const root = rootKey(checkout);
          if (server.isWorking(threadId) || hub.owner(threadId) !== null ||
            [...checkoutReservations.values()].some((entry) => entry.thread === threadId || entry.roots.includes(root))) return null;
          const id = crypto.randomUUID();
          const release = () => { checkoutReservations.delete(id); };
          checkoutReservations.set(id, { owner: own, operation: "cleanup", thread: threadId, roots: [root], moving: false, release });
          return release;
        }, codexHome());
      case "worktree/remove":
        return worktreeCleanup.remove(message, prefs, folder, worktreeRoot, codexHome());
      case "worktree/restore":
        return worktree.restore(await folder(message.sourceCwd), message.snapshot, worktreeRoot(message.root));
      case "worktree/branch":
        return worktree.createBranch(await git.checkRoot(message.checkout), message.name);
      case "handoff/enabled":
        return handoff.enabled(codexHome());
      case "handoff/interrupted":
      case "handoff/dismiss": {
        const home = codexHome();
        if (!home || startupAudit) return message.type === "handoff/interrupted" ? [] : undefined;
        // The folder of a handoff that still runs looks like one that was cut off: answered once it ended.
        while (handoffInProgress) await handoffInProgress;
        if (message.type === "handoff/interrupted") return handoff.interrupted(home);
        await handoff.dismiss(home, message.id);
        for (const { win } of appWindows.values()) {
          if (!win.isDestroyed()) send(win, { channel: "handoff/dismissed", payload: message.id });
        }
        return;
      }
      case "handoff/send":
      case "handoff/receive": {
        const home = codexHome();
        if (!home || !await handoff.enabled(home)) throw new Error("Remote sessions are disabled.");
        if (handoffInProgress) throw new Error("Another chat handoff is in progress.");
        let ended = () => {};
        handoffInProgress = new Promise((resolve) => { ended = resolve; });
        const request = server.request.bind(server);
        const filters = [{ name: "Ragon handoff", extensions: ["ragon-handoff"] }];
        try {
          if (message.type === "handoff/send") {
            if (hub.shown(String(own.webContents.id)) !== message.thread) throw new Error("Open the chat before handing it off.");
            const confirmation = await dialog.showMessageBox(own, {
              type: "question", buttons: ["Save handoff", "Cancel"], defaultId: 0, cancelId: 1,
              message: "Hand off this chat to another computer?",
              detail: "This stops its running turn and saves pending changes in a local Git stash. The handoff file contains chat history and project changes. Share it only with its intended recipient.",
            });
            if (confirmation.response !== 0) return null;
            const picked = await dialog.showSaveDialog(own, {
              title: "Hand off to another computer", defaultPath: "chat.ragon-handoff", filters,
            });
            if (picked.canceled || !picked.filePath) return null;
            return await server.duringHandoff(message.thread, () => handoff.send(home, request, message.thread, message.cwd, picked.filePath!));
          }
          const picked = await dialog.showOpenDialog(own, { title: "Open a chat handoff", properties: ["openFile"], filters });
          if (picked.canceled || !picked.filePaths[0]) return null;
          const folder = await dialog.showOpenDialog(own, {
            title: "Select the matching project folder", properties: ["openDirectory"],
            message: "Choose the same repository and subfolder on this computer.",
          });
          if (folder.canceled || !folder.filePaths[0]) return null;
          return await handoff.receive(home, request, folder.filePaths[0], picked.filePaths[0]);
        } finally {
          handoffInProgress = null;
          ended();
        }
      }
      case "send-queue/put":
      case "send-queue/files":
      case "send-queue/join":
      case "send-queue/settle":
      case "send-queue/take":
      case "send-queue/restore":
        return hub.sends.handle(String(own.webContents.id), message, hasMessage);
      case "worktree/reservation": {
        const previous = message.reservation ? checkoutReservations.get(message.reservation) : undefined;
        if (message.operation === "release") {
          if (previous?.owner === own) previous.release();
          return null;
        }
        if (message.reservation && (previous?.owner !== own || previous.operation !== message.operation)) {
          throw new Error("The checkout reservation has ended.");
        }
        if (message.operation === "move" && message.thread && hub.sends.has(message.thread)) {
          throw new Error("Stop the turn in this checkout before handing the chat off.");
        }
        const roots = message.roots.map(rootKey);
        for (const [id, entry] of checkoutReservations) {
          if (id === message.reservation || (message.operation === "use" && entry.operation === "use")) continue;
          if (!(message.thread && message.thread === entry.thread) && !roots.some((root) => entry.roots.includes(root))) continue;
          if (entry.operation === "cleanup") throw new Error("This checkout is being cleaned up. Try again when the clean-up finishes.");
          throw new Error(entry.operation === "move"
            ? "This checkout is being handed off. Try again when the move finishes."
            : "Stop the turn in this checkout before handing the chat off.");
        }
        if (previous) {
          previous.roots = roots;
          previous.thread = message.thread;
          return message.reservation;
        }
        const id = crypto.randomUUID();
        const release = () => {
          if (checkoutReservations.get(id)?.moving) return;
          checkoutReservations.delete(id);
          own.removeListener("closed", release);
        };
        checkoutReservations.set(id, { owner: own, operation: message.operation, thread: message.thread, roots, moving: false, release });
        own.once("closed", release);
        return id;
      }
      case "worktree/handoff": {
        const reservation = message.reservation ? checkoutReservations.get(message.reservation) : undefined;
        if (message.reservation && (reservation?.owner !== own || reservation.operation !== "move" || reservation.thread !== message.thread)) {
          throw new Error("The hand-off reservation has ended.");
        }
        if (reservation) reservation.moving = true;
        try {
          return await worktreeCleanup.serialize(async () => {
            const saved = prefs.readWorktreeProtection();
            if (!saved) throw new Error("Cannot read the chat’s worktree links.");
            const before = saved.worktreeThreads[message.thread];
            const expected = message.direction === "toLocal" ? "worktree" : "local";
            if (before && (before.location !== expected || (before.previousRemoved !== true && before.checkout !== message.worktree))) {
              throw new Error("The chat’s location changed. Reopen it before handing off.");
            }
            return worktree.handOff(message.direction, message.worktree, message.local, worktreeRoot(message.root), message.thread,
              (link) => prefs.write({ worktreeThreads: { ...saved.worktreeThreads, [message.thread]: link } }),
              (checkout) => {
                if (!reservation) return;
                const key = rootKey(checkout);
                if ([...checkoutReservations.values()].some(entry => entry !== reservation && entry.roots.includes(key))) {
                  throw new Error("This checkout is already in use.");
                }
                reservation.roots.push(key);
              });
          });
        } finally {
          if (reservation) {
            reservation.moving = false;
            if (own.isDestroyed()) reservation.release();
          }
        }
      }
      case "git/branches":
        return git.branches(await git.checkRoot(message.root));
      case "office/preview":
        // An office file shown as a PDF (office.ts, DESKTOP §16 B31): LibreOffice with no network, a time limit.
        return officePreview(message.path);
      case "env/list":
        return environments(await folder(message.project));
      case "env/write":
        return writeEnvironment(await folder(message.project), message.environment);
      case "task/run": {
        const project = await folder(message.project);
        const cwd = await folder(message.cwd);
        const environment = (await environments(project)).found.find((entry) => entry.file === message.file);
        if (!environment) throw new Error(`${project} has no environment ${message.file}`);
        const script = message.action === "setup" ? environment.setup : environment.actions[Number(message.action)]?.script;
        if (!script?.trim()) throw new Error("that environment has no such script");
        // The script runs in the project or in one of its worktrees, nowhere else.
        const common = async (dir: string) => userFs.pathKey(path.resolve(dir, git.printedPath(await git.git(dir, ["rev-parse", "--git-common-dir"]))));
        if (!(await userFs.samePath(cwd, project)) && (await common(cwd).catch(() => "")) !== (await common(project).catch(() => "-"))) {
          throw new Error("a project's script runs in the project or one of its worktrees");
        }
        await offline(message.thread, "a project's own script (nothing sandboxes it)", cwd);
        const label = message.action === "setup" ? `Setup: ${environment.name}` : environment.actions[Number(message.action)].name;
        const launch = () => tasks.run(label, script, cwd);
        if (message.action === "setup" && typeof message.startCheckout === "string") {
          return worktreeStarts.runSetup(message.startCheckout, own, message.project, message.file, message.cwd, launch);
        }
        return launch();
      }
      case "task/stop":
        tasks.stop(message.id);
        return null;
      case "open/terminal": {
        const dir = await folder(message.dir);
        const terminal = terminalCommand(dir);
        if (!terminal) throw new Error("no terminal emulator was found");
        await git.launch(terminal.command, terminal.args, dir);
        return null;
      }
      case "open/editor": {
        const dir = await folder(message.dir);
        const editor = (editors ?? (editors = findEditors())).find((entry) => entry.id === message.editor) ?? editors[0];
        if (!editor) throw new Error("no editor was found; choose one in the review pane");
        const { command, args } = openCommand(editor, dir, null);
        await git.launch(command, args, dir);
        return null;
      }
      case "desk/undo-list":
      case "desk/undo": {
        // "Undo this change" / "Undo the whole task" (DESK_WORK §6.3): `ragon desk undo` in the folder, vetted in desk-undo.ts.
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        const home = codexHome();
        await requireDeskWork(home);
        const env = home ? { ...process.env, CODEX_HOME: home } : process.env;
        const window = String(own.webContents.id);
        const thread = hub.shown(window);
        const folder = thread ? server.threadFolder(thread) : undefined;
        if (!thread || hub.owner(thread) !== window || !folder || !await isWorkingFolder([folder], message.dir)) {
          throw new Error("Undo works only in the task folder of this window's composer");
        }
        const userHome = app.getPath("home");
        if (message.type === "desk/undo-list") return snapshotsForTask(await listSnapshots(ragon, folder, userHome, env), thread);
        if (message.target !== "task" && message.target !== "change" && message.target !== "back") throw new Error("unknown undo request");
        return deskUndo(ragon, folder, thread, message.target, userHome, env);
      }
      case "docs/open": {
        // A citation of the user's documents: the id goes to `ragon docs locate`, the file it names to the system.
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        // Only a document type opens with the system's app; anything else is shown in its folder (editors.ts).
        await openOrReveal(await locate(ragon, message.doc), shell);
        return null;
      }
      case "docs/status":
      case "docs/add":
      case "docs/remove":
      case "docs/reindex": {
        // Settings › Your documents: every change goes through `ragon docs`, which applies the index's rules.
        const ragon = findRagon(resourcesPath());
        if (!ragon) throw new Error(noRagon());
        if (message.type === "docs/status") return docsStatus(ragon);
        if (message.type === "docs/add") return docsAdd(ragon, message.folder);
        if (message.type === "docs/remove") return docsRemove(ragon, message.name);
        return docsReindex(ragon, message.name);
      }
      case "open/reveal": {
        // A file's place in the file manager (DESKTOP §16 B14): an absolute path to a file that exists.
        const file = typeof message.path === "string" && path.isAbsolute(message.path) ? path.normalize(message.path) : null;
        if (!file || !(await fs.promises.stat(file).then((entry) => entry.isFile() || entry.isDirectory(), () => false))) throw new Error("that file is not there");
        shell.showItemInFolder(file);
        return null;
      }
      case "config/open": {
        // Settings › Configuration › Open config.toml: the agent's settings file, in the system's editor for it.
        const home = codexHome();
        if (!home) throw new Error("ragon's home folder is unknown: HOME is not set");
        const file = path.join(home, "config.toml");
        const failed = await shell.openPath(file);
        if (failed) throw new Error(`config.toml was not opened: ${failed}`);
        return null;
      }
      case "memories/files":
      case "memories/save": {
        // Memories one by one (DESKTOP §16 B17): the consolidated summary and index, nothing else.
        const home = codexHome();
        if (!home) throw new Error("ragon's home folder is unknown: HOME is not set");
        if (message.type === "memories/files") return listMemoryFiles(home);
        if (typeof message.version !== "string") throw new Error("Read the memory file before saving it");
        return writeMemoryFile(home, message.name, message.text, message.version);
      }
      case "mcpb/pick":
      case "mcpb/install":
      case "mcpb/remove":
      case "mcpb/list": {
        // MCP bundles from a file (mcpb.ts, DESKTOP §16 B45): the page names a file only by the token its pick
        // gave and a bundle only by its name; nothing is fetched, so this works at airgapped on, except a bundle
        // whose command is a package runner.
        const home = codexHome();
        if (!home) throw new Error("ragon's home folder is unknown: HOME is not set");
        const places = { home: app.getPath("home"), desktop: knownFolder("desktop"), documents: knownFolder("documents"), downloads: knownFolder("downloads") };
        if (message.type === "mcpb/list") return mcpb.listBundles(home);
        // The bundle store lock covers the config read and the batch edit. On a
        // case-insensitive store, earlier installs may have registered the same
        // folder under several TOML keys.
        const writeServer = async (name: string, value: mcpb.BundleServer | null, caseAliases: boolean) => {
          const edit = (key: string, next: mcpb.BundleServer | null) =>
            ({ keyPath: `mcp_servers.${key}`, value: next, mergeStrategy: "replace" });
          const edits = [edit(name, value)];
          if (caseAliases) {
            const read = await server.request("config/read", {}) as {
              result?: { config?: { mcp_servers?: Record<string, unknown> } };
              error?: { message?: string };
            };
            if (read.error || !read.result?.config) {
              throw new Error(read.error?.message ?? "could not read the bundle's server configuration");
            }
            const root = mcpb.bundlesFolder(home);
            for (const [key, entry] of Object.entries(read.result.config.mcp_servers ?? {})) {
              if (key === name || key.toLowerCase() !== name.toLowerCase() || !mcpb.BUNDLE_NAME.test(key)) continue;
              const cwd = (entry as { cwd?: unknown } | null)?.cwd;
              if (typeof cwd === "string" && cwd.toLowerCase() === path.join(root, key).toLowerCase()) {
                edits.push(edit(key, null));
              }
            }
          }
          const reply = await server.request("config/batchWrite", {
            edits,
            filePath: null, expectedVersion: null, reloadUserConfig: true,
          }) as { result?: unknown; error?: { message?: string } };
          if (reply.error || reply.result === undefined) {
            throw new Error(reply.error?.message ?? "could not save the bundle's server configuration");
          }
        };
        if (message.type === "mcpb/remove") {
          const name = String(message.name);
          await mcpb.removeBundle(home, name, undefined, (caseAliases) => writeServer(name, null, caseAliases));
          return null;
        }
        if (message.type === "mcpb/pick") {
          const chosen = await dialog.showOpenDialog(own, { title: "Install an MCP bundle", properties: ["openFile"], filters: [{ name: "MCP bundles", extensions: ["mcpb"] }] });
          const file = chosen.canceled ? null : chosen.filePaths[0] ?? null;
          if (!file) return null;
          const { summary } = await mcpb.readBundle(file, home, places);
          const token = crypto.randomUUID();
          pickedBundles.set(token, { file, name: summary.name });
          for (const old of [...pickedBundles.keys()].slice(0, -8)) pickedBundles.delete(old);
          return { token, file: path.basename(file), summary };
        }
        const picked = pickedBundles.get(String(message.token));
        if (!picked) throw new Error("choose the bundle's file again");
        const values = typeof message.values === "object" && message.values !== null && !Array.isArray(message.values) ? message.values : {};
        // Checked on the command installBundle fills in from the file as it reads it then, not on an earlier read.
        const fetching = (command: string) => offline(null, `this bundle's command, ${command},`);
        const installed = await mcpb.installBundle(picked.file, home, places, {
          expected: picked.name, values, replace: message.replace === true, fetching,
          saveConfig: (bundle, caseAliases) => writeServer(bundle.name, bundle.server, caseAliases),
        });
        pickedBundles.delete(String(message.token));
        return installed;
      }
      case "folder/check":
        // A link's folder (DESKTOP §16 B19): taken only when it is an absolute folder that exists.
        return folder(message.dir).then(() => true, () => false);
      case "folder/same":
        return userFs.sameFolders(message.dir, message.others);
      case "git/origin": {
        // The open projects' remotes, compared with a link's `originUrl` (DESKTOP §16 B19); asked only when a link names one.
        const root = await git.checkRoot(message.dir).catch(() => null);
        return root ? git.originUrl(root) : null;
      }
      case "open/folder": {
        // In the file manager; a Mac's bundle (`Tool.app`) is a folder it would launch, so it is shown instead.
        await openOrReveal(await folder(message.dir), shell, "folder");
        return null;
      }
      case "editors/list":
        editors = findEditors();
        return editors;
      case "editor/open": {
        const root = await git.checkRoot(message.root).catch(() => null);
        const base = root ?? (typeof message.root === "string" && path.isAbsolute(message.root) ? message.root : null);
        if (!base) throw new Error("open a file inside a project");
        const file = path.join(base, git.insidePath(base, message.path));
        const editor = (editors ?? (editors = findEditors())).find((entry) => entry.id === message.editor);
        if (!editor) {
          // The system's app for a document type; anything else is shown in its folder (editors.ts).
          await openOrReveal(file, shell);
          return null;
        }
        const { command, args } = openCommand(editor, file, message.line);
        await git.launch(command, args, base);
        return null;
      }
      case "preview/open":
        await previews.open(own, String(message.id), String(message.url), message.thread ?? null, message.cwd ?? null);
        return null;
      case "preview/navigate":
        await previews.navigate(String(message.id), String(message.url), message.thread ?? null, message.cwd ?? null);
        return null;
      case "preview/go":
        previews.go(String(message.id), message.step === "forward" ? "forward" : "back");
        return null;
      case "preview/reload":
        await previews.reload(String(message.id), message.fresh === true);
        return null;
      case "preview/place":
        previews.place(String(message.id), message.bounds, Boolean(message.visible));
        return null;
      case "preview/pick":
        return previews.pick(String(message.id));
      case "preview/allow-once":
        await previews.allowOnce(String(message.id), String(message.site));
        return null;
      case "preview/devtools":
        previews.devTools(String(message.id));
        return null;
      case "preview/console":
        return previews.consoles(typeof message.thread === "string" ? message.thread : null);
      case "preview/close":
        previews.close(String(message.id));
        return null;
      case "preview/clear":
        await previews.clear();
        return null;
      case "file/editable":
        return await fileEditOn() && fileEdits.canEdit(message.path, await fileEditRoots(own));
      case "file/save-edit":
        if (!(await fileEditOn())) throw new Error("Desktop file editing is off.");
        return fileEdits.save(message.path, await fileEditRoots(own), message.expected, message.text);
      case "file/size": {
        if (typeof message.path !== "string" || !path.isAbsolute(message.path)) throw new Error("not an absolute path");
        const stat = await userFs.statOrNull(message.path).catch(() => null);
        return stat?.isFile() ? stat.size : null;
      }
      case "connections/awake-available":
        return remoteAwake.available;
      case "prefs/read":
        return prefs.read();
      case "prefs/write": {
        const written = await worktreeCleanup.serialize(() => prefs.writeFromWindow(message.values, message.previousLinks));
        if ("keepRemoteAwake" in message.values) remoteAwake.setPreference(written.keepRemoteAwake === true);
        if (["petShown", "petSize", "petImage"].some((key) => key in (message.values ?? {}))) syncPet();
        if ("recallQuestions" in (message.values ?? {})) syncRecall();
        if (["nightSeen", "nightRead"].some((key) => key in (message.values ?? {}))) syncNight();
        if (["quickEntry", "quickEntryShortcut"].some((key) => key in (message.values ?? {}))) syncQuick();
        if ("theme" in (message.values ?? {})) {
          nativeTheme.themeSource = themeChoice(prefs.read().theme);
          paintTheme();
        }
        return written;
      }
      case "quick/status":
        return quickStatus();
      case "window/minimize":
        own.minimize();
        return null;
      case "window/maximize":
        if (own.isMaximized()) own.unmaximize();
        else own.maximize();
        return null;
      case "window/close":
        own.close();
        return null;
      case "window/fullscreen":
        own.setFullScreen(!own.isFullScreen());
        return null;
      case "app/quit":
        app.quit();
        return null;
      case "app/relaunch":
        app.relaunch();
        app.quit();
        return null;
      case "pr/list":
      case "pr/view":
      case "pr/diff":
      case "pr/review":
      case "pr/activity":
      case "pr/create":
        // Off unless Settings › Git turned it on; never at airgapped on (it is GitHub, over the network).
        return prs.handle(message, { enabled: prefs.read().pullRequests === true, offline: async (what) => offline(message.thread ?? null, what, await git.checkRoot(message.root)), checkRoot: git.checkRoot });
      case "board/read": {
        const home = codexHome();
        if (!home) return [];
        return readBoards(boardFile(home, typeof message.sqliteHome === "string" ? message.sqliteHome : null));
      }
      case "pr/status": {
        if (prefs.read().pullRequests !== true) return "The pull-request tab is off.";
        const root = await git.checkRoot(message.root);
        return prs.status(root, (what) => offline(null, what, root));
      }
      case "dialog/open-image": {
        const chosen = await dialog.showOpenDialog(own, { title: "A picture for the pet", properties: ["openFile"], filters: [{ name: "Pictures", extensions: ["png", "gif", "webp", "svg", "jpg", "jpeg"] }] });
        const picked = chosen.canceled ? null : chosen.filePaths[0] ?? null;
        return picked;
      }
      case "project/knowledge-list":
      case "project/knowledge-add":
      case "project/knowledge-remove": {
        const home = codexHome();
        if (!home) throw new Error("Ragon's home folder is not known");
        const projectId = String(message.projectId);
        if (message.type === "project/knowledge-list") return knowledge.listKnowledge(home, projectId);
        // The knowledge as a collection the agent searches (DESKTOP_PARITY_CLAUDE §4.7), kept in step in the background.
        const searchable = (files: knowledge.KnowledgeFile[]) => {
          const ragon = findRagon(resourcesPath());
          if (ragon) {
            syncKnowledge(ragon, knowledge.knowledgeFolder(home, projectId), knowledge.knowledgeCollection(projectId), files.length)
              .catch((error: unknown) => console.error(`ragon-app: the knowledge of ${projectId} is read as files only: ${error instanceof Error ? error.message : String(error)}`));
          }
          return files;
        };
        if (message.type === "project/knowledge-remove") return searchable(await knowledge.removeKnowledge(home, projectId, String(message.name)));
        const chosen = await dialog.showOpenDialog(own, { title: "Add knowledge files to the project", properties: ["openFile", "multiSelections"] });
        if (chosen.canceled || chosen.filePaths.length === 0) return knowledge.listKnowledge(home, projectId);
        return searchable(await knowledge.addKnowledge(home, projectId, chosen.filePaths));
      }
      case "project/folder-create":
      case "project/folder-remove":
      case "project/folder-own":
      case "project/file-write": {
        // A project's own folder on this computer (projectfolders.ts); a refusal goes back as an answer the page shows.
        const home = codexHome();
        if (!home) throw new Error("Ragon's home folder is not known");
        const account = await projectFolders.accountSegment(home);
        try {
          if (message.type === "project/folder-create") return await projectFolders.createFolder(home, account, String(message.name ?? ""));
          if (message.type === "project/folder-remove") return await projectFolders.removeEmptyFolder(home, account, String(message.folder));
          if (message.type === "project/folder-own") return (await projectFolders.ownFolder(home, account, String(message.folder))) !== null;
          const data = String(message.data ?? "");
          if (data.length > Math.ceil(projectFolders.FILE_LIMIT / 3) * 4) throw new projectFolders.Refusal("too-large", `${String(message.path)} is larger than ${projectFolders.FILE_LIMIT >> 20} MB.`);
          return await projectFolders.writeProjectFile(home, account, String(message.folder), String(message.path), Buffer.from(data, "base64"));
        } catch (error) {
          if (error instanceof projectFolders.Refusal) return { refused: error.message, code: error.code };
          throw error;
        }
      }
      case "dialog/save-text": {
        // Only a file name is suggested (no folder from the page); the user picks where it goes.
        const name = path.basename(String(message.name)) || "thread.md";
        const chosen = await dialog.showSaveDialog(own, { title: "Export the thread", defaultPath: path.join(knownFolder("documents"), name) });
        if (chosen.canceled || !chosen.filePath) return null;
        await saveChosenFile(chosen.filePath, String(message.text));
        return chosen.filePath;
      }
      case "dialog/open-folder": {
        const chosen = await dialog.showOpenDialog(own, { title: "Open a project folder", properties: ["openDirectory"] });
        const picked = chosen.canceled ? null : chosen.filePaths[0] ?? null;
        if (picked) pickedFolders.set(own, picked);
        return picked;
      }
      default:
        throw new Error(`the app's windows do not send ${(message as { type: string }).type}`);
    }
  };
}

/**
 * `ragon-admin`: `$RAGON_ADMIN` (the e2e's stand-in, as `RAGON_GH` names gh), then PATH, then
 * `~/.local/bin`, which is where the installer puts it and which a desktop launcher's PATH lacks.
 */
function findAdmin(): string | null {
  return findAdminTool(process.env);
}
