import { describe, expect, it, vi } from "vitest";

import { Destination, modeAt } from "./destination";

const window = () => { const place = new Destination(vi.fn()); place.launched({ folder: "/w/launch" }); return place; };
const local = { mode: "local", base: null, withChanges: true, environment: null, cloudEnvironment: null } as const;

describe("where the next chat goes", () => {
  it("is held at the start until the launch folder is known, which gives way to a choice", () => {
    const place = new Destination(vi.fn());
    expect(place.current.held).not.toBeNull();
    place.choose({ folder: "/w/a" });
    place.launched({ folder: "/w/launch" });
    expect(place.current).toMatchObject({ folder: "/w/a", held: null });
  });

  it("counts one answer of the newest choice only", () => {
    const place = window();
    const older = place.begin("looking");
    const newer = place.begin("making", { folder: "/w/a" });
    expect(older.resolve({ folder: "/w/old" })).toBe(false);
    expect(older.fail("gone.")).toBe(false);
    expect(place.current).toMatchObject({ folder: "/w/a", held: "making" });
    expect(newer.fail("gone.")).toBe(true);
    expect(place.current.held).toBe("gone. Choose a folder or a project for this chat first.");
    place.choose({ project: "p1" });
    expect(newer.resolve({ folder: "/w/late" })).toBe(false);
    expect(place.current).toMatchObject({ project: "p1", folder: "", held: null });
  });

  it("goes back behind links to the place before them, with the answer that place got meanwhile", () => {
    const place = window();
    const home = place.begin("looking");
    place.begin("a link", {}, true);
    const link = place.begin("another link", {}, true);
    expect(home.resolve({ folder: "/home" })).toBe(false);
    place.withoutLink();
    expect(place.current).toMatchObject({ folder: "/home", held: null });
    expect(link.resolve({ folder: "/w/link" })).toBe(false);
    // Nothing to go back from: a place the user asked for stays asked for.
    place.begin("making");
    place.withoutLink();
    expect(place.current.held).toBe("making");
  });

  it("is a permanent worktree's own checkout until a mode is picked for it, also while it is made", () => {
    const place = window();
    const worktree = { ...local, mode: "worktree" } as const;
    const making = place.begin("making", { folder: "/w/a", checkout: true });
    expect(modeAt(place.current, "/w/a", [], worktree).mode).toBe("local");
    place.pick();
    making.resolve({ folder: "/w/made", checkout: true });
    expect(modeAt(place.current, "/w/made", [], worktree).mode).toBe("worktree");
    place.choose({ folder: "/w/made/sub" });
    expect(modeAt(place.current, "/w/made/sub", ["/w/made"], worktree).mode).toBe("local");
    expect(modeAt(place.current, "/w/other", ["/w/made"], worktree).mode).toBe("worktree");
  });

  it("lets a late answer put its chat in front only while nothing newer was asked for or chosen (#3795, #3874)", () => {
    const place = window();
    const newer: Record<string, () => unknown> = {
      "a place": () => place.choose({ folder: "/w/b" }), "a place that is looked up": () => place.begin("looking"), "a link's prompt": () => place.withoutLink(),
      "another chat": () => place.moved(), "a mode": () => place.pick(), "a named project left": () => place.leaveProject(), "another start": () => place.asks(),
    };
    for (const [what, choose] of Object.entries(newer)) {
      const front = place.asks();
      expect(front(), what).toBe(true);
      choose();
      expect(front(), what).toBe(false);
    }
    // The answer to a place asked for before is no choice, and looking on takes nothing's turn.
    const home = place.begin("looking");
    const front = place.asks();
    home.resolve({ folder: "/home" });
    expect(place.watch()()).toBe(true);
    expect(front()).toBe(true);
    // Going back to the place before a link does not bring an older answer back to the front.
    place.begin("looking", {}, true);
    place.withoutLink();
    expect(front()).toBe(false);
  });
});
