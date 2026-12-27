import { describe, expect, it, vi } from "vitest";

import { Destination, modeAt } from "./destination";

const window = () => { const place = new Destination(vi.fn()); place.launched({ folder: "/w/launch" }); return place; };
const local = { mode: "local", base: null, withChanges: true, environment: null, cloudEnvironment: null } as const;

describe("where the next chat goes", () => {
  it("is held at the start until the launch folder is known, which gives way to a choice", () => {
    const place = new Destination(vi.fn());
    expect(place.current.held).not.toBeNull();
    place.choose(place.asks(), { folder: "/w/a" });
    place.launched({ folder: "/w/launch" });
    expect(place.current).toMatchObject({ folder: "/w/a", held: null });
  });

  it("counts one answer of the newest choice only", () => {
    const place = window();
    const older = place.begin(place.asks(), "looking");
    const newer = place.begin(place.asks(), "making", { folder: "/w/a" });
    expect(older.resolve({ folder: "/w/old" })).toBe(false);
    expect(older.fail("gone.")).toBe(false);
    expect(place.current).toMatchObject({ folder: "/w/a", held: "making" });
    expect(newer.fail("gone.")).toBe(true);
    expect(place.current.held).toBe("gone. Choose a folder or a project for this chat first.");
    place.choose(place.asks(), { project: "p1" });
    expect(newer.resolve({ folder: "/w/late" })).toBe(false);
    expect(place.current).toMatchObject({ project: "p1", folder: "", held: null });
  });

  it("goes back behind links to the place before them, with the answer that place got meanwhile", () => {
    const place = window();
    const home = place.begin(place.asks(), "looking");
    place.begin(place.asks(), "a link", {}, true);
    const link = place.begin(place.asks(), "another link", {}, true);
    expect(home.resolve({ folder: "/home" })).toBe(false);
    place.withoutLink(place.asks());
    expect(place.current).toMatchObject({ folder: "/home", held: null });
    expect(link.resolve({ folder: "/w/link" })).toBe(false);
    // Nothing to go back from: a place the user asked for stays asked for.
    place.begin(place.asks(), "making");
    place.withoutLink(place.asks());
    expect(place.current.held).toBe("making");
  });

  it("is a permanent worktree's own checkout until a mode is picked for it, also while it is made", () => {
    const place = window();
    const worktree = { ...local, mode: "worktree" } as const;
    const making = place.begin(place.asks(), "making", { folder: "/w/a", checkout: true });
    expect(modeAt(place.current, "/w/a", [], worktree).mode).toBe("local");
    place.pick(place.asks());
    making.resolve({ folder: "/w/made", checkout: true });
    expect(modeAt(place.current, "/w/made", [], worktree).mode).toBe("worktree");
    place.choose(place.asks(), { folder: "/w/made/sub" });
    expect(modeAt(place.current, "/w/made/sub", ["/w/made"], worktree).mode).toBe("local");
    expect(modeAt(place.current, "/w/other", ["/w/made"], worktree).mode).toBe("worktree");
  });

  it("lets a late answer put its chat in front only while nothing newer was asked for or chosen (#3795, #3874)", () => {
    const place = window();
    const newer: Record<string, () => unknown> = {
      "a place": () => place.choose(place.asks(), { folder: "/w/b" }), "a place that is looked up": () => place.begin(place.asks(), "looking"), "a link's prompt": () => place.withoutLink(place.asks()),
      "a mode": () => place.pick(place.asks()), "a named project left": () => place.leaveProject(place.asks()), "another chat, or another start": () => place.asks(),
    };
    for (const [what, choose] of Object.entries(newer)) {
      const front = place.asks();
      expect(front.holds(), what).toBe(true);
      choose();
      expect(front.holds(), what).toBe(false);
    }
    // The answer to a place asked for before is no choice, and looking on takes nothing's turn.
    const home = place.begin(place.asks(), "looking");
    const front = place.asks();
    home.resolve({ folder: "/home" });
    expect(place.watch().holds()).toBe(true);
    expect(front.holds()).toBe(true);
    // Going back to the place before a link does not bring an older answer back to the front.
    place.begin(place.asks(), "looking", {}, true);
    place.withoutLink(place.asks());
    expect(front.holds()).toBe(false);
  });
  it("changes nothing for a choice that something newer went before", () => {
    const place = window();
    const old = place.asks();
    place.choose(place.asks(), { folder: "/w/a" });
    place.choose(old, { folder: "/w/old" });
    place.leaveProject(old);
    place.pick(old);
    const late = place.begin(old, "looking", { folder: "/w/old" });
    expect(late.resolve({ folder: "/w/old" })).toBe(false);
    expect(place.current).toMatchObject({ folder: "/w/a", held: null, picked: false });
    place.begin(place.asks(), "a link", {}, true);
    place.withoutLink(old);
    expect(place.current.held).toBe("a link");
  });

  it("lets one choice make several changes, and go on from its own answer", () => {
    const place = window();
    const front = place.asks();
    const claim = place.begin(front, "making", { folder: "/w/a" });
    expect(front.holds()).toBe(true);
    expect(claim.resolve({ folder: "/w/made" })).toBe(true);
    place.choose(front, { folder: "/w/made/sub" });
    expect(place.current).toMatchObject({ folder: "/w/made/sub", held: null });
  });

  it("counts a folder picker from when it was opened, and only once it picks (#3874)", () => {
    const place = window();
    const before = place.asks();
    // Opened and closed again: nothing was chosen, and what was asked for before still counts.
    const closed = place.offer(place.watch());
    expect(closed.fail("nothing chosen")).toBe(false);
    expect(before.holds()).toBe(true);
    expect(place.current).toMatchObject({ folder: "/w/launch", held: null });
    const opened = place.offer(place.watch());
    expect(opened.resolve({ folder: "/w/picked" })).toBe(true);
    expect(before.holds()).toBe(false);
    expect(place.current).toMatchObject({ folder: "/w/picked", held: null });
    const late = place.offer(place.watch());
    place.choose(place.asks(), { folder: "/w/b" });
    expect(late.resolve({ folder: "/w/late" })).toBe(false);
    expect(place.current.folder).toBe("/w/b");
  });

  it("puts a place behind the chat that is in front only while that place is the one it was asked for", () => {
    const place = window();
    const { turn } = place.current;
    const chat = place.asks();
    place.chooseBehind(turn, { project: "p1" });
    expect(place.current).toMatchObject({ project: "p1", folder: "" });
    expect(chat.holds()).toBe(true);
    place.chooseBehind(turn, { project: "p2" });
    expect(place.current.project).toBe("p1");
  });

  it("keeps the chat of a window made for one chat", () => {
    const place = window();
    const only = place.onlyChat();
    place.choose(place.asks(), { folder: "/w/b" });
    expect(only.holds()).toBe(true);
    expect(only.take()).toBe(true);
  });
});
