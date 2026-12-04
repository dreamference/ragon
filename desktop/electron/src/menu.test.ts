// The application menu (APP_UI_MATCH R15, R16): File, Edit, View, Help with the entries of §4.6, every
// accelerator the first key of the page's keymap, and the owner's answer 9 (Ctrl+Shift+N is the
// temporary chat; New Window has its own key).
import { describe, expect, it, vi } from "vitest";

vi.mock("electron", () => ({ BrowserWindow: class {}, Menu: {}, Notification: class {}, Tray: class {}, app: { isPackaged: true }, nativeImage: {}, powerSaveBlocker: {}, shell: {} }));

import KEYMAP from "../../ui/src/keymap.json";
import { menuAccelerator, menuTemplate } from "./shell";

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

  it("opens the About window from Help", () => {
    const shown = vi.fn();
    const about = (menuTemplate({ openAsk: () => {}, openWork: () => {}, showAbout: shown }, KEYMAP.actions, "linux", true).find((item) => item.label === "Help")?.submenu as Electron.MenuItemConstructorOptions[]).find((item) => item.label === "About");
    (about?.click as () => void)();
    expect(shown).toHaveBeenCalledOnce();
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
});
