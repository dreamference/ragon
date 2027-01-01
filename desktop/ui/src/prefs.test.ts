// loadPrefs and savePrefs (prefs.ts) in both hosts: a missing, refusing or corrupt store falls back
// to the defaults (the shell-prompt Deny to off, unless nothing was stored), a write that cannot be kept still answers, and the state an earlier version left
// behind (unknown keys, keys added since, values of the wrong kind) loads without throwing.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";

import { Prefs as MainPrefs } from "../../electron/src/prefs";
import { fakeIndexedDb } from "./indexedDb.fake";
import * as prefs from "./prefs";
import { DEFAULT_PREFS, STORAGE_KEY, loadPrefs, readWebPrefs, sanitize, savePrefs, type WorktreeLink } from "./prefs";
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
  it("preserves a different preference saved by another tab (#6445)", async () => {
    let stored: string | null = null;
    stubWeb({
      getItem: () => stored,
      setItem: (_key, value) => { stored = value; },
    });
    const firstTab = await loadPrefs();
    const secondTab = await loadPrefs();

    await savePrefs(firstTab, { enterBehaviour: "ctrlEnter" });
    expect((await loadPrefs()).enterBehaviour).toBe("ctrlEnter");
    await savePrefs(secondTab, { followUp: "queue" });

    expect(await loadPrefs()).toMatchObject({ enterBehaviour: "ctrlEnter", followUp: "queue" });
  });

  it("keeps the choice in storage in a browser and answers with all preferences", async () => {
    const written: Record<string, string> = {};
    stubWeb({ setItem: (key: string, value: string) => { written[key] = value; } });
    const next = await savePrefs({ ...DEFAULT_PREFS }, { fontScale: 1.1 });
    expect(next.fontScale).toBe(1.1);
    expect(JSON.parse(written[`${STORAGE_KEY}.browser`]).fontScale).toBe(1.1);
    expect(JSON.parse(written[`${STORAGE_KEY}.browser`]).theme).toBe(DEFAULT_PREFS.theme);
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

  it("two desktop windows preserve each other's worktree links, updates and deletions across restart (bug #6323)", async () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-prefs-6323-"));
    try {
      const store = new MainPrefs(folder);
      const link = (name: string): WorktreeLink => ({
        checkout: `/worktrees/${name}`, cwd: `/worktrees/${name}`,
        source: "/repo", sourceCwd: "/repo", location: "worktree", snapshot: null,
      });
      store.write({ worktreeThreads: { kept: link("kept-old"), gone: link("gone") } });
      stubDesktop({
        sendMessageFromView: async (raw) => {
          const message = raw as { type: string; values?: Record<string, unknown>; previousLinks?: Record<string, unknown> };
          if (message.type === "prefs/read") return store.read();
          if (message.type === "prefs/write") return store.writeFromWindow(message.values ?? {}, message.previousLinks);
          throw new Error(`unexpected ${message.type}`);
        },
      });
      const firstWindow = await loadPrefs();
      const secondWindow = await loadPrefs();
      const { gone: _, ...kept } = firstWindow.worktreeThreads;
      await savePrefs(firstWindow, {
        worktreeThreads: { ...kept, kept: link("kept-new"), first: link("first") },
      });
      await savePrefs(secondWindow, {
        worktreeThreads: { ...secondWindow.worktreeThreads, second: link("second") },
      });
      const reloaded = await loadPrefs();
      expect(reloaded.worktreeThreads).toEqual({
        kept: link("kept-new"), first: link("first"), second: link("second"),
      });
      expect(projectFolder({ id: "first", cwd: "/worktrees/first" }, reloaded.worktreeThreads)).toBe("/repo");
      expect(projectFolder({ id: "second", cwd: "/worktrees/second" }, reloaded.worktreeThreads)).toBe("/repo");
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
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

describe("browser Workspace preferences of accounts (bug #5922)", () => {
  /** A browser holding what was saved before preferences were kept by account. */
  function browser(old?: object) {
    const stored = new Map<string, string>(old ? [[STORAGE_KEY, JSON.stringify(old)]] : []);
    const storage = {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => { stored.set(key, value); },
    };
    stubWeb(storage);
    vi.stubGlobal("indexedDB", fakeIndexedDb());
    return storage;
  }
  /** What a page does when an account is confirmed: claim the old entry, then read. */
  async function signIn(account: string) {
    await prefs.claimOldPrefs?.(account);
    return readWebPrefs(account).followUp;
  }

  it("gives the old entry to one of two accounts that load at the same moment", async () => {
    browser({ followUp: "queue" });
    expect((await Promise.all([signIn("ann"), signIn("bob")])).sort()).toEqual(["queue", "steer"]);
  });

  it("gives it to one account where another page loads between the steps of the first", async () => {
    const storage = browser({ followUp: "queue" });
    const write = storage.setItem;
    let other: string | undefined;
    storage.setItem = (key, value) => {
      storage.setItem = write;
      other = readWebPrefs("bob").followUp;
      write(key, value);
    };
    const first = await signIn("ann");
    other ??= await signIn("bob");
    expect([first, other]).toEqual(["queue", "steer"]);
  });

  it("stays with the first account when its page could not note that", async () => {
    const storage = browser({ followUp: "queue" });
    const write = storage.setItem;
    storage.setItem = (key, value) => {
      if (key.endsWith(".handed-over")) throw new Error("QuotaExceededError");
      write(key, value);
    };
    await signIn("ann");
    storage.setItem = write;
    expect([await signIn("bob"), await signIn("ann")]).toEqual(["steer", "queue"]);
  });

  it("does not hold a sign-in up where IndexedDB never answers", async () => {
    browser({ followUp: "queue" });
    vi.stubGlobal("indexedDB", { open: () => ({}) });
    vi.useFakeTimers();
    try {
      let done = false;
      void prefs.claimOldPrefs?.("ann").then(() => { done = true; });
      await vi.advanceTimersByTimeAsync(10_000);
      expect(done).toBe(true);
      expect(readWebPrefs("ann").followUp).toBe("steer");
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not let an IndexedDB open claim the old entry after timing out", async () => {
    browser({ followUp: "queue" });
    const opens: (() => void)[] = [];
    vi.stubGlobal("indexedDB", fakeIndexedDb((open) => { opens.push(open); }));
    vi.useFakeTimers();
    try {
      const stalled = prefs.claimOldPrefs("first-account");
      await vi.advanceTimersByTimeAsync(3000);
      await stalled;
      opens.shift()!();
      await vi.advanceTimersByTimeAsync(100);

      const next = prefs.claimOldPrefs("second-account");
      opens.shift()!();
      await vi.advanceTimersByTimeAsync(100);
      await next;
      expect(["first-account", "second-account"].map((account) => readWebPrefs(account).followUp))
        .toEqual(["steer", "queue"]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("merges another tab's changes from the same account key (#6445)", async () => {
    const storage = browser({ followUp: "queue" });
    storage.setItem(`${STORAGE_KEY}.account.first-account`, JSON.stringify({ fontScale: 1.2 }));
    storage.setItem(`${STORAGE_KEY}.account.second-account`, JSON.stringify({ fontScale: 1.4 }));
    await savePrefs(DEFAULT_PREFS, { followUp: "queue" }, "first-account");
    expect(readWebPrefs("first-account")).toMatchObject({ fontScale: 1.2, followUp: "queue" });
    expect(readWebPrefs("second-account")).toMatchObject({ fontScale: 1.4, followUp: "steer" });
  });

  it("does not hand an account what the browser saved since without one", async () => {
    browser();
    await savePrefs(DEFAULT_PREFS, { followUp: "queue" });
    expect(await signIn("ann")).toBe("steer");
    expect((await loadPrefs()).followUp).toBe("queue");
  });

  it("paints first from where a browser without an account saves", async () => {
    const storage = browser({ theme: "light" });
    await savePrefs(DEFAULT_PREFS, { theme: "dark" });
    expect(JSON.parse(storage.getItem(prefs.themeStorageKey?.() ?? STORAGE_KEY)!).theme).toBe("dark");
  });
});
