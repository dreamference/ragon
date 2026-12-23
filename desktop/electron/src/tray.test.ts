// The tray's count of threads (DESKTOP §16 B20) and its image on each system.
import fs from "node:fs";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";

const drawn = vi.hoisted(() => ({ tooltip: "", items: [] as { label?: string; role?: string; type?: string }[] }));
vi.mock("electron", () => ({
  BrowserWindow: class {}, Menu: { buildFromTemplate: (items: unknown) => items }, Notification: class {}, app: {}, powerSaveBlocker: {},
  Tray: class {
    isDestroyed = () => false;
    setToolTip = (text: string) => { drawn.tooltip = text; };
    setContextMenu = (items: typeof drawn.items) => { drawn.items = items; };
  },
  nativeImage: { createFromPath: () => ({ isEmpty: () => false, resize: () => ({}) }) },
}));

import { desktopMessages } from "../../ui/src/i18n/desktopMessages";
import { installTray, setMenuLanguage, trayIconFile, trayStatus, updateTray } from "./shell";

describe("the tray", () => {
  it("says how many threads wait for you and how many work, or nothing", () => {
    expect(trayStatus({ working: 0, waiting: 0 })).toBeNull();
    expect(trayStatus({ working: 2, waiting: 0 })).toBe("2 working");
    expect(trayStatus({ working: 1, waiting: 1 })).toBe("1 waiting for you, 1 working");
    // Night Shift's unread results (DESKTOP §16 B41).
    expect(trayStatus({ working: 0, waiting: 0, night: 0 })).toBeNull();
    expect(trayStatus({ working: 1, waiting: 0, night: 1 })).toBe("1 working, 1 night result unread");
    expect(trayStatus({ working: 0, waiting: 0, night: 3 })).toBe("3 night results unread");
  });

  it("says it in the chosen language, right for one and for many (tracker #939)", () => {
    expect(trayStatus({ working: 2, waiting: 1, night: 1 }, "pt")).toBe("Esperando por você: 1, Trabalhando: 2, Resultados da noite não lidos: 1");
    for (const locale of [null, "en", "xx"]) expect(trayStatus({ working: 2, waiting: 1, night: 1 }, locale)).toBe("1 waiting for you, 2 working, 1 night result unread");
    for (const locale of Object.keys(desktopMessages).filter((name) => name !== "en")) {
      const status = trayStatus({ working: 21, waiting: 34, night: 55 }, locale)!;
      expect(status, locale).toMatch(/34.*21.*55/);
      expect(status, locale).not.toMatch(/[{}]/);
    }
  });

  it("is drawn again with its counts when the language changes (tracker #939)", () => {
    const labels = () => drawn.items.filter((item) => item.type !== "separator").map((item) => item.label ?? `role:${item.role}`);
    installTray("icons", { openAsk: () => {}, openWork: () => {}, newWindow: () => {}, command: () => {}, showLogs: () => {}, quickQuestion: () => {} });
    expect([drawn.tooltip, ...labels()]).toEqual(["Ragon", "Ask", "Work", "New question…", "role:quit"]);
    updateTray({ working: 2, waiting: 0 });
    setMenuLanguage("pt");
    expect([drawn.tooltip, ...labels()]).toEqual(["Ragon: Trabalhando: 2", "Trabalhando: 2", "Ask", "Work", "Nova pergunta…", "Sair do Ragon"]);
    updateTray({ working: 0, waiting: 1 });
    expect(labels()[0]).toBe("Esperando por você: 1");
    setMenuLanguage(null);
    expect([drawn.tooltip, ...labels()]).toEqual(["Ragon: 1 waiting for you", "1 waiting for you", "Ask", "Work", "New question…", "role:quit"]);
  });

  it("has an image drawn for each Windows scaling, which nativeImage finds beside tray.png", () => {
    expect(trayIconFile("linux")).toBe("32x32.png");
    expect(trayIconFile("darwin")).toBe("32x32.png");
    expect(trayIconFile("win32")).toBe("tray.png");
    const icons = path.join(__dirname, "..", "icons");
    // A PNG's width is the big-endian number at byte 16 (its IHDR chunk).
    const width = (file: string) => fs.readFileSync(path.join(icons, file)).readUInt32BE(16);
    const sizes: [string, number][] = [["tray.png", 16], ["tray@1.25x.png", 20], ["tray@1.5x.png", 24], ["tray@2x.png", 32], ["tray@2.5x.png", 40], ["tray@3x.png", 48]];
    for (const [file, size] of sizes) expect([file, width(file)]).toEqual([file, size]);
  });
});
