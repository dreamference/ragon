// The desktop furniture the Codex app has and Tauri's shell did not: an application menu, a
// context menu the page asks for over IPC, a tray icon, a power-save blocker while a turn runs,
// and a notification when a turn ends in a window that is not focused.

import path from "node:path";
import { BrowserWindow, Menu, Notification, Tray, app, nativeImage, powerSaveBlocker, shell } from "electron";
import { desktopMessages, type DesktopMessage } from "../../ui/src/i18n/desktopMessages";
import KEYMAP from "../../ui/src/keymap.json";

export interface ShellActions {
  /** The most recent window on Ask (the menu's former Chat, a window of its own until recently), or a new one when none is open. */
  openAsk(): void;
  /** The most recent window on Work, or a new one. */
  openWork(): void;
  /** New Window (DESKTOP_ELECTRON §13): another full window, beside the one in front. */
  newWindow?(from: BrowserWindow | null): void;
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
  | "previousChat" | "nextChat" | "back" | "forward" | "fontBigger" | "fontSmaller" | "fontReset" | "fullScreen";

/** The docs the Help menu opens. */
export const DOCS_URL = "https://ragon.dreamference.ai/docs/";
export const WHATS_NEW_URL = `${DOCS_URL}releases/release-notes/`;

/** The language the pages chose (`desktop_languages`); null is English. */
let menuLocale: string | null = null;

/** The menus' words in `locale`: the English given beside the key while it is null, "en" or unknown. */
function menuWords(locale: string | null) {
  const table = locale && locale !== "en" && Object.hasOwn(desktopMessages, locale) ? desktopMessages[locale as keyof typeof desktopMessages] : null;
  return {
    word: (english: string, key: DesktopMessage) => (table ? table[key] : english),
    /** An item the system names itself (Undo, Copy…): Electron's own name stays in English. */
    role: (role: NonNullable<Electron.MenuItemConstructorOptions["role"]>, key: DesktopMessage): Electron.MenuItemConstructorOptions => (table ? { role, label: table[key] } : { role }),
    /** The application's own menu on a Mac, which Electron fills in English. */
    translated: table !== null,
  };
}

function editItems(locale: string | null): Electron.MenuItemConstructorOptions[] {
  const { role } = menuWords(locale);
  return [
    role("undo", "undo"), role("redo", "redo"), { type: "separator" },
    role("cut", "cut"), role("copy", "copy"), role("paste", "paste"), role("selectAll", "selectAll"),
  ];
}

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
export function menuTemplate(actions: ShellActions, rows: readonly KeyRow[] = KEYMAP.actions, platform: NodeJS.Platform = process.platform, packaged = app.isPackaged, locale: string | null = menuLocale): Electron.MenuItemConstructorOptions[] {
  const { word, role, translated } = menuWords(locale);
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
    ...(platform !== "darwin" ? [] : !translated ? [{ role: "appMenu" } as const] : [{
      role: "appMenu", submenu: [
        role("about", "about"), sep, role("services", "services"), sep,
        role("hide", "hideRagon"), role("hideOthers", "hideOthers"), role("unhide", "showAll"), sep, role("quit", "quit"),
      ],
    } as Electron.MenuItemConstructorOptions]),
    {
      id: "File", label: word("File", "menuFile"),
      submenu: [
        ...(actions.newWindow ? [{ label: word("New Window", "newWindow"), ...shown("newWindow"), click: (_item: Electron.MenuItem, window: From) => actions.newWindow?.(inWindow(window)) }] : []),
        page(word("New Chat", "newChat"), "newChat"),
        page(word("New Temporary Chat", "newTemporaryChat"), "temporaryChat"),
        page(word("Open Folder…", "openFolder"), "openFolder"),
        sep,
        page(word("Close", "close"), "closeTab"),
        page(word("Settings…", "settings"), "settings"),
        page(word("Log Out", "logOut"), "logOut"),
        sep,
        { label: word("Quit", "quit"), ...shown("quit"), click: () => app.quit() },
      ],
    },
    { id: "Edit", label: word("Edit", "menuEdit"), submenu: editItems(locale) },
    {
      id: "View", label: word("View", "menuView"),
      submenu: [
        page(word("Toggle Sidebar", "toggleSidebar"), "toggleSidebar"),
        page(word("Toggle Bottom Panel", "toggleBottomPanel"), "bottomPanel"),
        page(word("Open Terminal", "openTerminal"), "terminal"),
        page(word("Toggle navigation panel", "toggleFileTree"), "fileTree"),
        page(word("Switch between Chat and tabs", "chatTabsToggle"), "chatTabsToggle"),
        sep,
        page(word("Find", "findInChat"), "findInChat"),
        page(word("Previous Chat", "previousChat"), "previousChat"),
        page(word("Next Chat", "nextChat"), "nextChat"),
        page(word("Back", "back"), "back"),
        page(word("Forward", "forward"), "forward"),
        sep,
        page(word("Zoom In", "fontBigger"), "fontBigger"),
        page(word("Zoom Out", "fontSmaller"), "fontSmaller"),
        page(word("Actual Size", "fontReset"), "fontReset"),
        sep,
        // The page does it, as for its key: behind the account gate it does not (#4314).
        page(word("Toggle Full Screen", "toggleFullScreen"), "fullScreen"),
        ...(packaged ? [] : [{ role: "toggleDevTools" } as const]),
      ],
    },
    {
      id: "Window", label: word("Window", "menuWindow"),
      submenu: [
        role("minimize", "minimize"),
      ],
    },
    {
      id: "Help", label: word("Help", "menuHelp"),
      submenu: [
        link(word("Documentation", "documentation"), DOCS_URL),
        page(word("Keyboard Shortcuts", "keyboardShortcuts"), "shortcuts"),
        link(word("What's New", "whatsNew"), WHATS_NEW_URL),
        { label: word("Troubleshooting", "troubleshooting"), submenu: actions.showLogs ? [{ label: word("Show Logs", "showLogs"), click: () => actions.showLogs?.() }] : [link(word("Troubleshooting guide", "troubleshooting"), `${DOCS_URL}`)] },
        { label: word("About", "about"), click: () => app.showAboutPanel() },
      ],
    },
  ];
}

export function installMenu(actions: ShellActions): void {
  menuActions = actions;
  Menu.setApplicationMenu(Menu.buildFromTemplate(menuTemplate(actions)));
}

let menuActions: ShellActions | null = null;

/** A page's language: the application menu and the tray are drawn again when it changed. */
export function setMenuLanguage(locale: unknown): void {
  const next = typeof locale === "string" ? locale : null;
  if (next === menuLocale) return;
  menuLocale = next;
  if (menuActions) installMenu(menuActions);
  updateTray(trayCounts);
}

/**
 * Opens one menu of the application menu under its name in the page's title row (desktop/ui/src/TitleRow.tsx).
 * The place comes in the page's pixels, which the window's zoom scales. False when there is no such menu.
 */
export function showAppMenu(window: BrowserWindow, request: { name: string; x: number; y: number }): boolean {
  const submenu = Menu.getApplicationMenu()?.items.find((item) => item.id === request.name)?.submenu;
  if (!submenu) return false;
  const zoom = window.webContents.getZoomFactor();
  submenu.popup({ window, x: Math.round(request.x * zoom), y: Math.round(request.y * zoom) });
  return true;
}

/** The context menu the page asks for: edit items on an editable field, copy on a selection. */
export function showContextMenu(window: BrowserWindow, request: { x: number; y: number; editable: boolean; selection: string }): void {
  const { role } = menuWords(menuLocale);
  const items: Electron.MenuItemConstructorOptions[] = request.editable
    ? editItems(menuLocale)
    : request.selection
      ? [role("copy", "copy"), role("selectAll", "selectAll")]
      : [role("selectAll", "selectAll")];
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
  updateTray(trayCounts);
}

interface TrayCounts { working: number; waiting: number; night?: number }

let trayActions: ShellActions | null = null;
/** The counts the tray shows now, to draw it again when the language changes. */
let trayCounts: TrayCounts = { working: 0, waiting: 0 };

/**
 * What the tray says about the threads: how many work and how many wait for the user (DESKTOP §16 B20),
 * and how many of Night Shift's results are unread (B41). Pure. The translations put the number after a
 * colon, so one text is right for every number.
 */
export function trayStatus(counts: TrayCounts, locale: string | null = null): string | null {
  const { word } = menuWords(locale);
  const { waiting, working, night } = counts;
  const parts = [
    waiting ? word(`${waiting} waiting for you`, "trayWaiting").replace("{n}", String(waiting)) : "",
    working ? word(`${working} working`, "trayWorking").replace("{n}", String(working)) : "",
    night ? word(`${night} night ${night === 1 ? "result" : "results"} unread`, "trayNight").replace("{n}", String(night)) : "",
  ].filter(Boolean);
  return parts.length ? parts.join(", ") : null;
}

/** The tray's tooltip and menu in the chosen language, with the threads' counts at their top. Ask and Work are names. */
export function updateTray(counts: TrayCounts): void {
  trayCounts = counts;
  const actions = trayActions;
  if (!tray || tray.isDestroyed() || !actions) return;
  const { word, role } = menuWords(menuLocale);
  const status = trayStatus(counts, menuLocale);
  tray.setToolTip(status ? `Ragon: ${status}` : "Ragon");
  tray.setContextMenu(
    Menu.buildFromTemplate([
      ...(status ? [{ label: status, enabled: false }, { type: "separator" } as const] : []),
      { label: "Ask", click: () => actions.openAsk() },
      { label: "Work", click: () => actions.openWork() },
      ...(actions.quickQuestion ? [{ label: `${word("New question", "newQuestion")}…`, click: () => actions.quickQuestion?.() }] : []),
      { type: "separator" },
      role("quit", "quit"),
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
