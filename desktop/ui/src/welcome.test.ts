// The first-run page shows once, to someone with nothing to come back to (DESKTOP §16 B6).
import { describe, expect, it } from "vitest";

import { DEFAULT_PREFS, sanitize } from "./prefs";
import { showsWelcome, WELCOME_STEPS } from "./WelcomeDialog";

describe("the first-run page", () => {
  it("shows in a full window to someone with no threads who has not seen it", () => {
    expect(showsWelcome(false, 0, true)).toBe(true);
    expect(showsWelcome(true, 0, true)).toBe(false);
    expect(showsWelcome(false, 3, true)).toBe(false);
    expect(showsWelcome(false, 0, false)).toBe(false);
  });
});

describe("the first run's steps (owner answer 10)", () => {
  it("has three steps for the dots", () => {
    expect(WELCOME_STEPS).toHaveLength(3);
  });
});

describe("an old profile that stored the removed Getting started state", () => {
  it("loads without it and without error", () => {
    const old = sanitize({ welcomed: true, gettingStarted: "collapsed" });
    expect(old.welcomed).toBe(true);
    expect(old).not.toHaveProperty("gettingStarted");
    expect(DEFAULT_PREFS).not.toHaveProperty("gettingStarted");
  });
});
