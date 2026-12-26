// The application menu (APP_UI_MATCH R15, R16): File, Edit, View, Help with the entries of §4.6, every
// accelerator the first key of the page's keymap, and the owner's answer 9 (Ctrl+Shift+N is the
// temporary chat; New Window has its own key).
import { describe, expect, it, vi } from "vitest";

const popup = vi.hoisted(() => vi.fn());
const setApplicationMenu = vi.hoisted(() => vi.fn());
vi.mock("electron", () => ({ BrowserWindow: class {}, Menu: { buildFromTemplate: (items: unknown) => items, setApplicationMenu, getApplicationMenu: () => ({ items: [{ id: "File", label: "Arquivo", submenu: { popup } }] }) }, Notification: class {}, Tray: class {}, app: { isPackaged: true }, nativeImage: {}, powerSaveBlocker: {}, shell: {} }));

import KEYMAP from "../../ui/src/keymap.json";
import { installMenu, menuAccelerator, menuTemplate, setMenuLanguage, showAppMenu } from "./shell";

const template = menuTemplate({ openAsk: () => {}, openWork: () => {}, newWindow: () => {}, command: () => {}, showLogs: () => {} }, KEYMAP.actions, "linux", true);
const menu = (label: string) => (template.find((item) => item.label === label)?.submenu ?? []) as Electron.MenuItemConstructorOptions[];
const labels = (label: string) => menu(label).filter((item) => item.type !== "separator").map((item) => item.label ?? item.role);

describe("the application menu", () => {
  it("has File, Edit, View, Window and Help, in that order", () => {
    expect(template.map((item) => item.label)).toEqual(["File", "Edit", "View", "Window", "Help"]);
  });

  it("lists File's entries, with Ask and Work gone (they are the sidebar's mode switch)", () => {
    expect(labels("File")).toEqual(["New Window", "New Chat", "New Temporary Chat", "Open Folder…", "Close", "Settings…", "Log Out", "Quit"]);
  });

  it("lists View's entries in the order of the spec", () => {
    expect(labels("View")).toEqual([
      "Toggle Sidebar", "Toggle Bottom Panel", "Open Terminal", "Toggle navigation panel", "Switch between Chat and tabs", "Find",
      "Previous Chat", "Next Chat", "Back", "Forward", "Zoom In", "Zoom Out", "Actual Size", "Toggle Full Screen",
    ]);
  });

  it("asks the page to go full screen, and does not do it past the page (#4314)", () => {
    const command = vi.fn();
    const setFullScreen = vi.fn();
    const view = menuTemplate({ openAsk: () => {}, openWork: () => {}, command }, KEYMAP.actions, "linux", true).find((item) => item.label === "View")!.submenu as Electron.MenuItemConstructorOptions[];
    const window = { setFullScreen, isFullScreen: () => false } as unknown as Electron.BaseWindow;
    view.find((item) => item.label === "Toggle Full Screen")!.click!({} as Electron.MenuItem, window, {} as Electron.KeyboardEvent);
    expect(command.mock.calls.map((call) => call[0])).toEqual(["fullScreen"]);
    expect(setFullScreen).not.toHaveBeenCalled();
  });

  it("opens a menu under its name in the page's title row, at the window's zoom (tracker #972)", () => {
    const window = { webContents: { getZoomFactor: () => 1.25 } } as unknown as Electron.BrowserWindow;
    expect(showAppMenu(window, { name: "File", x: 100, y: 32 })).toBe(true);
    expect(popup).toHaveBeenCalledWith({ window, x: 125, y: 40 });
    expect(showAppMenu(window, { name: "Nothing", x: 0, y: 0 })).toBe(false);
  });

  it("lists Help's entries", () => {
    expect(labels("Help")).toEqual(["Documentation", "Keyboard Shortcuts", "What's New", "Troubleshooting", "About"]);
  });

  it("takes every accelerator from the keymap's first single-chord binding", () => {
    for (const item of [...menu("File"), ...menu("View"), ...menu("Help")]) {
      if (!item.accelerator) continue;
      const shown = String(item.accelerator);
      const found = KEYMAP.actions.some((row) => row.keys.some((key) => !key.includes(" ") && key.replace(/^Ctrl\+/, "CmdOrCtrl+") === shown));
      expect(found, `${item.label}: ${shown}`).toBe(true);
    }
  });

  it("gives Ctrl+Shift+N to the temporary chat and New Window its own key", () => {
    const file = menu("File");
    expect(file.find((item) => item.label === "New Temporary Chat")?.accelerator).toBe("CmdOrCtrl+Shift+N");
    expect(file.find((item) => item.label === "New Window")?.accelerator).toBe("CmdOrCtrl+Alt+Shift+N");
    expect(menuAccelerator("newChat", KEYMAP.actions)).toBe("CmdOrCtrl+N");
  });

  it("shows the keymap's first binding for Toggle Sidebar", () => {
    expect(menu("View").find((item) => item.label === "Toggle Sidebar")?.accelerator).toBe(menuAccelerator("toggleSidebar", KEYMAP.actions));
  });

  describe("in the language the page chose", () => {
    const actions = { openAsk: () => {}, openWork: () => {}, newWindow: () => {}, command: () => {}, showLogs: () => {} };
    const words = (items: Electron.MenuItemConstructorOptions[]): string[] => items.filter((item) => item.type !== "separator")
      .flatMap((item) => [item.label ?? `role:${item.role}`, ...(Array.isArray(item.submenu) ? words(item.submenu) : [])]);

    it("translates every entry, the Help submenu and the system's own items included", () => {
      const english = words(template);
      const portuguese = words(menuTemplate(actions, KEYMAP.actions, "linux", true, "pt"));
      expect(portuguese).toHaveLength(english.length);
      expect(portuguese.filter((word) => english.includes(word) || word.startsWith("role:"))).toEqual([]);
      expect(portuguese.slice(0, 3)).toEqual(["Arquivo", "Abrir uma nova janela", "Nova conversa"]);
      expect(portuguese.slice(-7)).toEqual(["Ajuda", "Documentação", "Atalhos de teclado", "Novidades", "Resolução de problemas", "Mostrar registros", "Sobre"]);
    });

    it("translates the application's own menu on a Mac", () => {
      const [first] = menuTemplate(actions, KEYMAP.actions, "darwin", true, "de");
      expect(first.role).toBe("appMenu");
      expect(words(first.submenu as Electron.MenuItemConstructorOptions[])).toEqual(["Über", "Dienste", "Ragon ausblenden", "Andere ausblenden", "Alle einblenden", "Ragon beenden"]);
      expect(menuTemplate(actions, KEYMAP.actions, "darwin", true, null)[0]).toEqual({ role: "appMenu" });
    });

    it("keeps English for no language, English and one it does not know", () => {
      for (const locale of [null, "en", "xx", "constructor"]) expect(words(menuTemplate(actions, KEYMAP.actions, "linux", true, locale))).toEqual(words(template));
    });

    // `installMenu` draws for the system it runs on, and a Mac has the application's own menu before File.
    it.each(["linux", "darwin", "win32"] as const)("draws the menu again when the language changes, and only then (%s)", (platform) => {
      const real = Object.getOwnPropertyDescriptor(process, "platform")!;
      Object.defineProperty(process, "platform", { ...real, value: platform });
      const file = (call: number) => (setApplicationMenu.mock.calls[call][0] as Electron.MenuItemConstructorOptions[]).find((item) => item.id === "File")?.label;
      try {
        installMenu(actions);
        setApplicationMenu.mockClear();
        setMenuLanguage("pt");
        setMenuLanguage("pt");
        expect(setApplicationMenu).toHaveBeenCalledOnce();
        expect(file(0)).toBe("Arquivo");
        setMenuLanguage(null);
        expect(file(1)).toBe("File");
      } finally {
        Object.defineProperty(process, "platform", real);
      }
    });
  });
});
