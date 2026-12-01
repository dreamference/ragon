// The desktop furniture the Codex app has and Tauri's shell did not: an application menu, a
// context menu the page asks for over IPC, a tray icon, a power-save blocker while a turn runs,
// and a notification when a turn ends in a window that is not focused.

import path from "node:path";
import { BrowserWindow, Menu, Notification, Tray, app, nativeImage, powerSaveBlocker, shell } from "electron";
import KEYMAP from "../../ui/src/keymap.json";

export interface ShellActions {
  /** The most recent window on Ask (the menu's former Chat, a window of its own until recently), or a new one when none is open. */
  openAsk(): void;
  /** The most recent window on Work, or a new one. */
  openWork(): void;
  /** New Window (DESKTOP_ELECTRON §13): another full window, beside the one in front. */
  newWindow?(from: BrowserWindow | null): void;
  /** The Window menu's Terminal and Diff items: the window in front detaches its pane, or docks it back. */
  pane?(kind: "terminal" | "review", from: BrowserWindow | null): void;
  /** Quick Entry's box (quick.ts). */
  quickQuestion?(): void;
  /** The menu's page commands (File, View, Help) in the window in front (DESKTOP §16 B20). */
  command?(command: MenuCommand, from: BrowserWindow | null): void;
  /** Help › Show logs: the folder the app's and its agent's logs are in. */
  showLogs?(): void;
}

/** The page commands the application menu can ask for: ids of desktop/ui/src/keymap.json whose handler lives in the page. */
export type MenuCommand =
  | "newChat" | "temporaryChat" | "openFolder" | "closeTab" | "settings" | "logOut" | "shortcuts"
  | "toggleSidebar" | "bottomPanel" | "terminal" | "fileTree" | "chatTabsToggle" | "findInChat"
  | "previousChat" | "nextChat" | "back" | "forward" | "fontBigger" | "fontSmaller" | "fontReset";

/** The docs the Help menu opens. */
export const DOCS_URL = "https://ragon.dreamference.ai/docs/";
export const WHATS_NEW_URL = `${DOCS_URL}releases/release-notes/`;

interface KeyRow { id: string; keys: string[] }

/** The menu's accelerator for a keymap action: its first binding, Ctrl as Cmd-or-Ctrl; undefined when it has none. */
export function menuAccelerator(id: string, rows: readonly KeyRow[] = KEYMAP.actions): string | undefined {
  const keys = rows.find((row) => row.id === id)?.keys.find((binding) => !binding.includes(" "));
  return keys ? keys.replace(/^Ctrl\+/, "CmdOrCtrl+").replace(/\+Ctrl\+/g, "+CmdOrCtrl+") : undefined;
}

/**
 * The application menu (spec 4.6): File, Edit, View, Window, Help. Every accelerator comes from the
 * page's keymap, so the menu and the keys the page handles cannot drift; the page handles the keys
 * itself, so the menu only shows them (`registerAccelerator: false`).
 */
export function menuTemplate(actions: ShellActions, rows: readonly KeyRow[] = KEYMAP.actions, platform: NodeJS.Platform = process.platform, packaged = app.isPackaged): Electron.MenuItemConstructorOptions[] {
  const shown = (id: string) => {
    const accelerator = menuAccelerator(id, rows);
    return accelerator ? { accelerator, registerAccelerator: false } : {};
  };
  type From = Electron.BaseWindow | undefined;
  const inWindow = (window: From) => (window instanceof BrowserWindow ? window : null);
  const page = (label: string, id: MenuCommand): Electron.MenuItemConstructorOptions => ({
    label, ...shown(id), click: (_item: Electron.MenuItem, window: From) => actions.command?.(id, inWindow(window)),
  });
  const link = (label: string, url: string): Electron.MenuItemConstructorOptions => ({ label, click: () => void shell.openExternal(url) });
  const sep: Electron.MenuItemConstructorOptions = { type: "separator" };
  return [
    // On a Mac the first menu is the application's (About, Hide, Quit), named after it.
    ...(platform === "darwin" ? [{ role: "appMenu" } as const] : []),
    {
      label: "File",
      submenu: [
        ...(actions.newWindow ? [{ label: "New Window", ...shown("newWindow"), click: (_item: Electron.MenuItem, window: From) => actions.newWindow?.(inWindow(window)) }] : []),
        page("New Chat", "newChat"),
        page("New Temporary Chat", "temporaryChat"),
        page("Open Folder…", "openFolder"),
        sep,
        page("Close", "closeTab"),
        page("Settings…", "settings"),
        page("Log Out", "logOut"),
        sep,
        { label: "Quit", ...shown("quit"), click: () => app.quit() },
      ],
    },
    { label: "Edit", submenu: [{ role: "undo" }, { role: "redo" }, sep, { role: "cut" }, { role: "copy" }, { role: "paste" }, { role: "selectAll" }] },
    {
      label: "View",
      submenu: [
        page("Toggle Sidebar", "toggleSidebar"),
        page("Toggle Bottom Panel", "bottomPanel"),
        page("Open Terminal", "terminal"),
        page("Toggle navigation panel", "fileTree"),
        page("Switch between Chat and tabs", "chatTabsToggle"),
        sep,
        page("Find", "findInChat"),
        page("Previous Chat", "previousChat"),
        page("Next Chat", "nextChat"),
        page("Back", "back"),
        page("Forward", "forward"),
        sep,
        page("Zoom In", "fontBigger"),
        page("Zoom Out", "fontSmaller"),
        page("Actual Size", "fontReset"),
        sep,
        { label: "Toggle Full Screen", ...shown("fullScreen"), click: (_item, window) => window?.setFullScreen(!window.isFullScreen()) },
        ...(packaged ? [] : [{ role: "toggleDevTools" } as const]),
      ],
    },
    {
      label: "Window",
      submenu: [
        { role: "minimize" },
        ...(actions.pane ? [
          sep,
          // In the window it came from: into a window of its own; in the pane's own window, or once detached: back.
          { label: "Terminal in Its Own Window", click: (_item: Electron.MenuItem, window: From) => actions.pane?.("terminal", inWindow(window)) },
          { label: "Diff in Its Own Window", click: (_item: Electron.MenuItem, window: From) => actions.pane?.("review", inWindow(window)) },
        ] : []),
      ],
    },
    {
      label: "Help",
      submenu: [
        link("Documentation", DOCS_URL),
        page("Keyboard Shortcuts", "shortcuts"),
        link("What's New", WHATS_NEW_URL),
        { label: "Troubleshooting", submenu: actions.showLogs ? [{ label: "Show Logs", click: () => actions.showLogs?.() }] : [link("Troubleshooting guide", `${DOCS_URL}`)] },
        { label: "About", click: () => app.showAboutPanel() },
      ],
    },
  ];
}

export function installMenu(actions: ShellActions): void {
  Menu.setApplicationMenu(Menu.buildFromTemplate(menuTemplate(actions)));
}

/** The context menu the page asks for: edit items on an editable field, copy on a selection. */
export function showContextMenu(window: BrowserWindow, request: { x: number; y: number; editable: boolean; selection: string }): void {
  const items: Electron.MenuItemConstructorOptions[] = request.editable
    ? [{ role: "undo" }, { role: "redo" }, { type: "separator" }, { role: "cut" }, { role: "copy" }, { role: "paste" }, { role: "selectAll" }]
    : request.selection
      ? [{ role: "copy" }, { role: "selectAll" }]
      : [{ role: "selectAll" }];
  Menu.buildFromTemplate(items).popup({ window, x: request.x, y: request.y });
}

let tray: Tray | null = null;

/**
 * The tray's image in icons/. Windows draws it 16 pixels high at 100 % scaling and up to 48 at 300 %:
 * `tray.png` is the 16-pixel one, and `nativeImage` loads its `@1.25x` … `@3x` siblings beside it, so
 * each display gets one drawn at its size, never the 32-pixel image squeezed. Elsewhere, as before.
 */
export function trayIconFile(platform: NodeJS.Platform): string {
  return platform === "win32" ? "tray.png" : "32x32.png";
}

export function installTray(iconsDir: string, actions: ShellActions): void {
  let icon = nativeImage.createFromPath(path.join(iconsDir, trayIconFile(process.platform)));
  if (icon.isEmpty()) return;
  // The macOS menu bar is 22 points tall; the 32-pixel image would be drawn 32 points high there.
  if (process.platform === "darwin") icon = icon.resize({ height: 18 });
  tray = new Tray(icon);
  trayActions = actions;
  updateTray({ working: 0, waiting: 0 });
}

let trayActions: ShellActions | null = null;

/**
 * What the tray says about the threads: how many work and how many wait for the user (DESKTOP §16 B20),
 * and how many of Night Shift's results are unread (B41). Pure.
 */
export function trayStatus(counts: { working: number; waiting: number; night?: number }): string | null {
  const parts = [
    counts.waiting ? `${counts.waiting} waiting for you` : "",
    counts.working ? `${counts.working} working` : "",
    counts.night ? `${counts.night} night ${counts.night === 1 ? "result" : "results"} unread` : "",
  ].filter(Boolean);
  return parts.length ? parts.join(", ") : null;
}

/** The tray's tooltip and menu, with the threads' counts at their top. */
export function updateTray(counts: { working: number; waiting: number; night?: number }): void {
  const actions = trayActions;
  if (!tray || tray.isDestroyed() || !actions) return;
  const status = trayStatus(counts);
  tray.setToolTip(status ? `Ragon: ${status}` : "Ragon");
  tray.setContextMenu(
    Menu.buildFromTemplate([
      ...(status ? [{ label: status, enabled: false }, { type: "separator" } as const] : []),
      { label: "Ask", click: () => actions.openAsk() },
      { label: "Work", click: () => actions.openWork() },
      ...(actions.quickQuestion ? [{ label: "New question…", click: () => actions.quickQuestion?.() }] : []),
      { type: "separator" },
      { role: "quit" },
    ]),
  );
}

let blocker: number | null = null;

/** Keeps the machine awake while a turn runs; released when none does. */
export function keepAwake(busy: boolean): void {
  if (busy && blocker === null) blocker = powerSaveBlocker.start("prevent-app-suspension");
  else if (!busy && blocker !== null) {
    powerSaveBlocker.stop(blocker);
    blocker = null;
  }
}

/**
 * Shows a notification unless the app is in front: "in front" is any of its windows focused, a
 * pop-out as much as the main window (Settings › Notifications' "when the window is not in front").
 */
export function notify(windows: BrowserWindow[], notice: { title: string; body: string; always: boolean }, onClick: () => void): void {
  const inFront = windows.some((each) => !each.isDestroyed() && each.isFocused());
  if ((!notice.always && inFront) || !Notification.isSupported()) return;
  const notification = new Notification({ title: notice.title, body: notice.body, silent: true });
  notification.on("click", onClick);
  notification.show();
}
