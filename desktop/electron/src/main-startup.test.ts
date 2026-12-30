// What `main` itself says when the app starts (main.ts), run with Electron and the app's windows,
// menus and server stood in: a test of the helper alone stays green when `main` stops asking it.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const desktop = vi.hoisted(() => {
  // Answers any name and any call with itself: the parts of Electron that say nothing here.
  const anything = (): any => {
    const made = new Map<PropertyKey, unknown>();
    const self: any = new Proxy(function () {}, {
      get: (_target, key) => {
        if (key === "then") return undefined;
        if (key === Symbol.toPrimitive) return () => 0;
        if (!made.has(key)) made.set(key, anything());
        return made.get(key);
      },
      apply: () => self,
      construct: () => self,
    });
    return self;
  };
  return { anything, home: "", messageBox: vi.fn(async () => ({ response: 0 })) };
});

vi.mock("electron", () => {
  const { anything } = desktop;
  const app = anything();
  return {
    app: new Proxy(app, {
      get: (target, key) => key === "isPackaged" ? false : key === "getPath" ? () => desktop.home : key === "getVersion" ? () => "0.0.0" : target[key],
    }),
    dialog: { showMessageBox: desktop.messageBox },
    BrowserWindow: anything(), globalShortcut: anything(), ipcMain: anything(), Menu: anything(), nativeImage: anything(),
    nativeTheme: anything(), Notification: anything(), powerMonitor: anything(), powerSaveBlocker: anything(), protocol: anything(),
    screen: anything(), session: anything(), shell: anything(), Tray: anything(), WebContentsView: anything(),
  };
});
vi.mock("./app-protocol", () => ({ serve: () => {} }));
vi.mock("./shell", () => ({
  installMenu: () => {}, installTray: () => {}, keepAwake: () => {}, notify: () => {}, setMenuLanguage: () => {},
  showAppMenu: () => {}, showContextMenu: () => {}, updateTray: () => {},
}));
vi.mock("./work", () => ({ openWork: () => desktop.anything() }));
vi.mock("./server", () => ({ AppServer: function () { return desktop.anything(); } }));
vi.mock("./sync-host", () => ({ SyncHost: function () { return desktop.anything(); } }));
// Nothing of the machine is started or asked.
vi.mock("node:child_process", () => {
  const block = () => { throw new Error("unexpected subprocess in the startup fixture"); };
  const methods = { execFile: block, execFileSync: block, exec: block, execSync: block, spawn: block, spawnSync: block };
  return { ...methods, default: methods };
});

import { main } from "./main";
import { enableRecall, HISTORY_DIR, writeRecall } from "./recall";

describe("what the app says when it starts", () => {
  beforeEach(() => {
    desktop.home = fs.mkdtempSync(path.join(os.tmpdir(), "desktop-start-"));
    vi.stubEnv("HOME", desktop.home);
    vi.stubEnv("USERPROFILE", desktop.home);
    vi.stubEnv("CODEX_HOME", path.join(desktop.home, ".ragon"));
    fs.mkdirSync(path.join(desktop.home, ".ragon"));
    vi.useFakeTimers();
    desktop.messageBox.mockClear();
  });
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllEnvs();
    fs.rmSync(desktop.home, { recursive: true, force: true });
  });

  it.fails("#6346 preserves earlier questions when preferences cannot be parsed", async () => {
    const home = path.join(desktop.home, ".ragon");
    enableRecall(home);
    writeRecall(home, "thread-1", 42, "An earlier question");
    fs.writeFileSync(path.join(desktop.home, "prefs.json"), "{not JSON");
    await main({ work: null, audit: null });
    expect(fs.readFileSync(path.join(home, HISTORY_DIR, "thread-1.md"), "utf8")).toBe("An earlier question");
  });

  it("warns about a requirements file it cannot read", async () => {
    const file = path.join(desktop.home, ".ragon", "requirements.toml");
    fs.writeFileSync(file, "[features\n");
    await main({ work: null, audit: null });
    expect(desktop.messageBox).toHaveBeenCalledWith(expect.objectContaining({
      type: "warning", message: "Ragon cannot read a requirements file", detail: expect.stringContaining(file),
    }));
  });

  it("says nothing of a requirements file it can read", async () => {
    fs.writeFileSync(path.join(desktop.home, ".ragon", "requirements.toml"), "[features]\n");
    await main({ work: null, audit: null });
    expect(desktop.messageBox).not.toHaveBeenCalled();
  });
});
