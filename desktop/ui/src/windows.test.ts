// Several windows (DESKTOP_ELECTRON §13): a thread's composer, and which one window answers the server.
import { describe, expect, it } from "vitest";

import { answersFor, composerOf } from "./windows";

describe("a thread's composer", () => {
  const state = { self: "2", owners: { t1: "1", t2: "2" }, fallback: "1" };

  it("is here when this window holds it, nobody does, or the page is not in the app; elsewhere otherwise", () => {
    expect(composerOf(state, "t1")).toBe("elsewhere");
    expect(composerOf(state, "t2")).toBe("here");
    expect(composerOf(state, "t3")).toBe("here");
    expect(composerOf(state, null)).toBe("here");
    expect(composerOf(null, "t1")).toBe("here");
  });

  it("decides the one window that answers the server's unasked requests", () => {
    expect(answersFor(state, "t1")).toBe(false);
    expect(answersFor(state, "t2")).toBe(true);
    // Nobody shows t3: the most recent window answers, here window 1.
    expect(answersFor(state, "t3")).toBe(false);
    expect(answersFor({ ...state, self: "1" }, "t3")).toBe(true);
    expect(answersFor({ ...state, self: "1" }, null)).toBe(true);
    expect(answersFor({ ...state, fallback: null }, "t3")).toBe(true);
    // A browser page always answers.
    expect(answersFor(null, "t1")).toBe(true);
  });
});
