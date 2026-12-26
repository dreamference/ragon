// loadPrefs and savePrefs (prefs.ts) in both hosts: a missing, refusing or corrupt store falls back
// to the defaults (the shell-prompt Deny to off, unless nothing was stored), a write that cannot be kept still answers, and the state an earlier version left
// behind (unknown keys, keys added since, values of the wrong kind) loads without throwing.

import { afterEach, describe, expect, it, vi } from "vitest";

import { serverSpelling } from "./desk";
import { DEFAULT_PREFS, STORAGE_KEY, loadPrefs, sanitize, savePrefs } from "./prefs";
import { projectFolder } from "./worktrees";

/** What loads when the stored preferences cannot be read. */
const UNREADABLE = { ...DEFAULT_PREFS, shellApprovalDeny: false };

function stubWeb(storage: Partial<Storage> | undefined) {
  vi.stubGlobal("window", {});
  vi.stubGlobal("localStorage", storage);
}

function stubDesktop(bridge: { sendMessageFromView: (message: object) => Promise<unknown> }) {
  vi.stubGlobal("window", { ragonWindowType: "electron", electronBridge: bridge });
}

afterEach(() => vi.unstubAllGlobals());

describe("loadPrefs in a browser", () => {
  it("returns the defaults when nothing was stored", async () => {
    stubWeb({ getItem: () => null });
    expect(await loadPrefs()).toEqual(DEFAULT_PREFS);
  });

  it("returns the defaults without the shell-prompt Deny when the stored text is not JSON", async () => {
    stubWeb({ getItem: () => "{not json" });
    expect(await loadPrefs()).toEqual(UNREADABLE);
  });

  it("returns the defaults without the shell-prompt Deny when reading storage throws", async () => {
    stubWeb({ getItem: () => { throw new Error("blocked"); } });
    expect(await loadPrefs()).toEqual(UNREADABLE);
  });

  it("returns the defaults without the shell-prompt Deny when there is no storage at all", async () => {
    stubWeb(undefined);
    expect(await loadPrefs()).toEqual(UNREADABLE);
  });

  it("loads an older version's state: known keys kept, unknown dropped, new keys defaulted", async () => {
    const old = { enterBehaviour: "ctrlEnter", fontScale: 1.25, retiredKey: true, theme: "dark" };
    stubWeb({ getItem: (key: string) => (key === STORAGE_KEY ? JSON.stringify(old) : null) });
    const prefs = await loadPrefs();
    expect(prefs.enterBehaviour).toBe("ctrlEnter");
    expect(prefs.fontScale).toBe(1.25);
    expect(prefs.theme).toBe("dark");
    expect(prefs).not.toHaveProperty("retiredKey");
    expect(prefs.layout).toBe(DEFAULT_PREFS.layout);
    expect(prefs.sidebarHidden).toBe(DEFAULT_PREFS.sidebarHidden);
  });

  it("falls back per key when a stored value has the wrong kind or is outside its enum", async () => {
    const stored = { enterBehaviour: "tab", fontScale: "big", sidebarHidden: 1, recentModels: ["a", 2], theme: "dark" };
    stubWeb({ getItem: () => JSON.stringify(stored) });
    const prefs = await loadPrefs();
    expect(prefs.enterBehaviour).toBe(DEFAULT_PREFS.enterBehaviour);
    expect(prefs.fontScale).toBe(DEFAULT_PREFS.fontScale);
    expect(prefs.sidebarHidden).toBe(DEFAULT_PREFS.sidebarHidden);
    expect(prefs.recentModels).toEqual(DEFAULT_PREFS.recentModels);
    expect(prefs.theme).toBe("dark");
  });
});

describe("loadPrefs in the desktop app", () => {
  it("reads through prefs/read and sanitizes the answer", async () => {
    const sent: object[] = [];
    stubDesktop({ sendMessageFromView: async (message) => { sent.push(message); return { fontScale: 1.5, junk: 1, theme: "neon" }; } });
    const prefs = await loadPrefs();
    expect(sent).toEqual([{ type: "prefs/read" }]);
    expect(prefs.fontScale).toBe(1.5);
    expect(prefs.theme).toBe(DEFAULT_PREFS.theme);
    expect(prefs).not.toHaveProperty("junk");
  });

  it("returns the defaults without the shell-prompt Deny when the main process refuses", async () => {
    stubDesktop({ sendMessageFromView: async () => { throw new Error("prefs.json unreadable"); } });
    expect(await loadPrefs()).toEqual(UNREADABLE);
  });

  it("returns the defaults without the shell-prompt Deny when the answer is not an object", async () => {
    stubDesktop({ sendMessageFromView: async () => "oops" });
    expect(await loadPrefs()).toEqual(UNREADABLE);
  });
});

describe("savePrefs", () => {
  it("keeps the choice in storage in a browser and answers with all preferences", async () => {
    const written: Record<string, string> = {};
    stubWeb({ setItem: (key: string, value: string) => { written[key] = value; } });
    const next = await savePrefs({ ...DEFAULT_PREFS }, { fontScale: 1.1 });
    expect(next.fontScale).toBe(1.1);
    expect(JSON.parse(written[STORAGE_KEY]).fontScale).toBe(1.1);
    expect(JSON.parse(written[STORAGE_KEY]).theme).toBe(DEFAULT_PREFS.theme);
  });

  it("still answers with the choice when storage refuses (a private window)", async () => {
    stubWeb({ setItem: () => { throw new Error("QuotaExceededError"); } });
    const next = await savePrefs({ ...DEFAULT_PREFS }, { sidebarHidden: true });
    expect(next.sidebarHidden).toBe(true);
  });

  it("sends only the changed values to the main process and answers with what it stored", async () => {
    const sent: object[] = [];
    stubDesktop({ sendMessageFromView: async (message) => { sent.push(message); return { ...DEFAULT_PREFS, fontScale: 2, extra: 1 }; } });
    const next = await savePrefs({ ...DEFAULT_PREFS }, { fontScale: 2 });
    expect(sent).toEqual([{ type: "prefs/write", values: { fontScale: 2 } }]);
    expect(next.fontScale).toBe(2);
    expect(next).not.toHaveProperty("extra");
  });

  it("rejects when the main process refuses the write, so the caller can keep the old value", async () => {
    stubDesktop({ sendMessageFromView: async () => { throw new Error("refused"); } });
    await expect(savePrefs({ ...DEFAULT_PREFS }, { fontScale: 2 })).rejects.toThrow("refused");
  });
});

describe("restart", () => {
  it("what savePrefs stored in a browser loads back the same", async () => {
    let stored = "";
    stubWeb({ setItem: (_key: string, value: string) => { stored = value; }, getItem: () => stored });
    const saved = await savePrefs({ ...DEFAULT_PREFS }, { pinnedThreads: ["t1", "t2"], petCorner: { right: 4, bottom: 8 }, notifyQuestions: false });
    const loaded = await loadPrefs();
    expect(loaded).toEqual(sanitize(saved));
    expect(loaded.pinnedThreads).toEqual(["t1", "t2"]);
  });
});

describe("pins, order and worktree folders saved by 0.9.11 on Windows (#2561)", () => {
  // 0.9.11 joined the default folder as `D:\p` + `Documents/Ragon`. The app server stores a thread's folder with
  // backslashes, but the window kept its own spelling as a worktree's `sourceCwd`, and pinned and ordered that group.
  const mixed = "D:\\p/Documents/Ragon";
  const spelled = "D:\\p\\Documents\\Ragon";
  const link = { checkout: "D:\\w\\1", cwd: "D:\\w\\1", source: spelled, sourceCwd: mixed, location: "worktree", snapshot: null };
  const groupOf = (prefs: ReturnType<typeof sanitize>) => projectFolder({ id: "t", cwd: "D:\\w\\1" }, prefs.worktreeThreads);

  it("finds the pin and the place of the folder's group", () => {
    const prefs = sanitize({ worktreeThreads: { t: link }, pinnedProjects: [mixed], projectOrder: ["project:a", `folder:${mixed}`] });
    expect(groupOf(prefs)).toBe(spelled);
    expect(prefs.pinnedProjects).toEqual([spelled]);
    expect(prefs.projectOrder).toEqual(["project:a", `folder:${spelled}`]);
  });

  it("finds the group of a worktree chat started from a link with forward slashes (#2944)", () => {
    expect(groupOf(sanitize({ worktreeThreads: { t: { ...link, sourceCwd: "D:/p/Documents/Ragon" } } }))).toBe(spelled);
  });

  describe("a share named with forward slashes (#2944)", () => {
    const onSystem = (words: string, shell = "electron") => {
      vi.stubGlobal("window", { ragonWindowType: shell });
      vi.spyOn(navigator, "userAgent", "get").mockReturnValue(`Mozilla/5.0 (${words}) AppleWebKit/537.36`);
    };
    afterEach(() => {
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    });

    it.each([
      ["//server/share/app", "\\\\server\\share\\app"],
      ["//server/share\\app", "\\\\server\\share\\app"],
      ["//server/share", "\\\\server\\share\\"],
    ])("finds the group, the pin and the place saved as %s on Windows", (named, share) => {
      onSystem("Windows NT 10.0; Win64; x64");
      const prefs = sanitize({ worktreeThreads: { t: { ...link, source: share, sourceCwd: named } }, pinnedProjects: [named], projectOrder: [`folder:${named}`] });
      expect(groupOf(prefs)).toBe(share);
      expect(prefs.pinnedProjects).toEqual([share]);
      expect(prefs.projectOrder).toEqual([`folder:${share}`]);
      // A chat that worked in the folder itself: the app server kept the slashes it was asked with.
      expect(projectFolder({ id: "local", cwd: named }, {})).toBe(share);
    });

    // Outside the desktop app the page may be on Windows and the folders on another computer.
    it.each([
      ["X11; Linux x86_64", "electron"], ["Macintosh; Intel Mac OS X 10_15_7", "electron"],
      ["Windows NT 10.0; Win64; x64", "web"], ["Windows NT 10.0; Win64; x64", "ide"],
    ])("leaves such a path as it is where the folders may be another system's (%s, %s)", (system, shell) => {
      onSystem(system, shell);
      const named = "//srv/share/app";
      const prefs = sanitize({ worktreeThreads: { t: { ...link, source: "/srv/share/app", sourceCwd: named } }, pinnedProjects: [named], projectOrder: [`folder:${named}`] });
      expect(groupOf(prefs)).toBe(named);
      expect(prefs.pinnedProjects).toEqual([named]);
      expect(prefs.projectOrder).toEqual([`folder:${named}`]);
      expect(projectFolder({ id: "local", cwd: named }, {})).toBe(named);
      // What a new chat's folder is asked as.
      expect(serverSpelling(named)).toBe(named);
    });
  });

  it("keeps the first place when both spellings stand", () => {
    const prefs = sanitize({
      pinnedProjects: [spelled, "D:\\other", mixed],
      projectOrder: [`folder:${mixed}`, "folder:D:\\other", `folder:${spelled}`],
    });
    expect(prefs.pinnedProjects).toEqual([spelled, "D:\\other"]);
    expect(prefs.projectOrder).toEqual([`folder:${spelled}`, "folder:D:\\other"]);
  });

  it("leaves every other folder as it was saved", () => {
    const folders = ["/home/a/x/", "/home/a/x", "d:\\P\\documents\\ragon", spelled, "D:\\p\\Documents"];
    expect(sanitize({ pinnedProjects: folders }).pinnedProjects).toEqual(folders);
  });
});
