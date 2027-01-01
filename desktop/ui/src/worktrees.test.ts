// Worktree threads in the page (DESKTOP_PARITY §2.6): the folder a turn runs in after a hand-off,
// the project a worktree thread is listed under, the cleanup's choice, and the [desktop] settings.
// The git half runs against scratch repositories in desktop/electron/src/worktree.test.ts.
import { describe, expect, it } from "vitest";

import type { WorktreeLink } from "./prefs";
import type { Thread } from "./protocol/v2/Thread";
import { initialState, projects, reduce } from "./store";
import { ACROSS_REPOS_KEY, carry, cleanupPool, cleanupVictims, DEFAULT_KEEP, defaultCheckout, projectFolder, protectedOwners, sourceFolder, turnCwd, worktreeSettings } from "./worktrees";

const link: WorktreeLink = {
  checkout: "/home/u/.ragon/worktrees/ab12/app", cwd: "/home/u/.ragon/worktrees/ab12/app/src",
  source: "/home/u/src/app", sourceCwd: "/home/u/src/app/src", location: "worktree", snapshot: null,
};

describe("worktree threads", () => {
  it("run their turns in the worktree, or in the same folder of the local checkout after a hand-off", () => {
    expect(turnCwd(link)).toBe("/home/u/.ragon/worktrees/ab12/app/src");
    expect(turnCwd({ ...link, location: "local" })).toBe("/home/u/src/app/src");
    expect(turnCwd(undefined)).toBeNull();
    expect(carry("/a/b", "/a/b", "/c")).toBe("/c");
    expect(carry("/a/bc/d", "/a/b", "/c")).toBe("/a/bc/d");
    // Windows folders: a hand-off moves a turn in a subfolder to the same subfolder of the local checkout.
    expect(carry("C:\\wt\\ab12\\app\\src", "C:\\wt\\ab12\\app", "C:\\src\\app")).toBe("C:\\src\\app\\src");
    expect(carry("C:\\wt\\ab12\\app2\\src", "C:\\wt\\ab12\\app", "C:\\src\\app")).toBe("C:\\wt\\ab12\\app2\\src");
  });

  it("carry no folder whose name only begins like another's and goes on with a backslash (#3795)", () => {
    expect(carry(String.raw`/w/app\copy`, "/w/app", "/c")).toBe(String.raw`/w/app\copy`);
  });

  it("are listed under the project they were started for", () => {
    const thread = (id: string, cwd: string) => ({ id, cwd, updatedAt: 1, recencyAt: null, ephemeral: false, parentThreadId: null, turns: [] } as unknown as Thread);
    const state = reduce(initialState, { type: "threads", list: [thread("w", link.cwd), thread("l", link.sourceCwd)] });
    const links = { w: link };
    expect(projectFolder({ id: "w", cwd: link.cwd }, links)).toBe(link.sourceCwd);
    expect(projects(state, null, (entry) => projectFolder(entry, links)).map((project) => [project.cwd, project.threads.map((entry) => entry.id).sort()])).toEqual([
      [link.sourceCwd, ["l", "w"]],
    ]);
  });

  it("are listed under the folder they were asked for, spelled as the app server spells it (#2944)", () => {
    const app = String.raw`D:\p\app`;
    for (const named of ["D:/p/app", "D:/p/app/", "D:/p//app", String.raw`D:\p/app`, String.raw`D:\p\app` + "\\", app]) expect(sourceFolder(named, app, []), named).toBe(app);
    expect(sourceFolder("D:/", "D:\\", [])).toBe("D:\\");
    expect(sourceFolder("//srv/share/app/", String.raw`\\srv\share\app`, [])).toBe(String.raw`\\srv\share\app`);
    expect(sourceFolder("//srv/share", "\\\\srv\\share\\", [])).toBe("\\\\srv\\share\\");
    // The drive letter's case is the listed group's; the case of a folder's name is not guessed (#2803).
    expect(sourceFolder("d:/p/app", app, [app])).toBe(app);
    expect(sourceFolder("d:/p/app", app, [app, String.raw`d:\p\app`])).toBe(String.raw`d:\p\app`);
    expect(sourceFolder("d:/p/app", app, [])).toBe(String.raw`d:\p\app`);
    expect(sourceFolder("D:/P/app", app, [app])).toBe(String.raw`D:\P\app`);
    for (const named of [String.raw`\\?\C:\work\sample.`, String.raw`\\?\UNC\server\share\sample.`]) expect(sourceFolder(named, String.raw`C:\work\sample`, [])).toBe(named);
    // Elsewhere a backslash is part of a name.
    expect(sourceFolder("/p/app/", "/p/app", [])).toBe("/p/app");
    expect(sourceFolder("/", "/", [])).toBe("/");
    expect(sourceFolder("/w/app\\", "/w/app\\", [])).toBe("/w/app\\");
  });

  it("are cleaned up oldest first beyond the limit, never a running, pinned, permanent or new one", () => {
    const entries = [
      { root: "/w/1", owner: "t1", modified: 1 },
      { root: "/w/2", owner: "t2", modified: 2 },
      { root: "/w/3", owner: "t3", modified: 3 },
      { root: "/w/4", owner: null, modified: 4 },
      { root: "/w/5", owner: "t5", modified: 5 },
    ];
    expect(cleanupVictims(entries, 3, new Set(), [], null)).toEqual(["/w/1", "/w/2"]);
    expect(cleanupVictims(entries, 3, new Set(["t1"]), ["/w/2"], null)).toEqual(["/w/3", "/w/4"]);
    expect(cleanupVictims(entries, 5, new Set(), [], null)).toEqual([]);
    // Marked permanent on disk, with no preference that says so (#4000).
    expect(cleanupVictims([{ ...entries[0], permanent: true }, ...entries.slice(1)], 3, new Set(), [], null)).toEqual(["/w/2", "/w/3"]);
    expect(cleanupVictims(entries, 4, new Set(), [], "/w/1")).toEqual(["/w/2"]);
    // A pinned thread's worktree is kept like a running or shown one's (§9.3).
    expect([...protectedOwners(["t1"], "t2", ["t3"])].sort()).toEqual(["t1", "t2", "t3"]);
    expect(protectedOwners([], null, [])).toEqual(new Set());
    expect(cleanupVictims(entries, 3, protectedOwners([], null, ["t1"]), [], null)).toEqual(["/w/2", "/w/3"]);
  });

  it("read the [desktop] settings the codex-worktree crate reads, with its defaults", () => {
    expect(worktreeSettings(null)).toEqual({ root: null, autoCleanup: true, keep: DEFAULT_KEEP, acrossRepos: false });
    expect(DEFAULT_KEEP).toBe(15);
    expect(worktreeSettings({ "git-worktree-root": " /data/wt ", "worktree-auto-cleanup-enabled": false, "worktree-keep-count": 4 })).toEqual({ root: "/data/wt", autoCleanup: false, keep: 4, acrossRepos: false });
    expect(worktreeSettings({ "worktree-keep-count": 0 }).keep).toBe(DEFAULT_KEEP);
  });

  it("start a new thread Local unless the user chose worktrees (`/worktree on`)", () => {
    expect(defaultCheckout(null)).toBe("local");
    expect(defaultCheckout({})).toBe("local");
    expect(defaultCheckout({ "ragon-worktree-mode": "local" })).toBe("local");
    expect(defaultCheckout({ "ragon-worktree-mode": "nonsense" })).toBe("local");
    expect(defaultCheckout({ "ragon-worktree-mode": "worktree" })).toBe("worktree");
  });
});

describe("the keep-count across repositories (DESKTOP §16 B25)", () => {
  it("is off unless config.toml says so, so the count stays per repository", () => {
    expect(worktreeSettings(null).acrossRepos).toBe(false);
    expect(worktreeSettings({ [ACROSS_REPOS_KEY]: true }).acrossRepos).toBe(true);
    expect(worktreeSettings({ [ACROSS_REPOS_KEY]: "yes" }).acrossRepos).toBe(false);
  });

  it("weighs every repository's worktrees together, each once, and removes the oldest of all", () => {
    const a = [{ root: "/w/a/1", owner: null, modified: 5 }, { root: "/w/a/2", owner: null, modified: 9 }];
    const b = [{ root: "/w/b/1", owner: null, modified: 1 }, { root: "/w/a/2", owner: null, modified: 9 }];
    const pool = cleanupPool([a, b]);
    expect(pool.map((entry) => entry.root)).toEqual(["/w/a/1", "/w/a/2", "/w/b/1"]);
    expect(cleanupVictims(pool, 2, new Set(), [], null)).toEqual(["/w/b/1"]);
  });
});
