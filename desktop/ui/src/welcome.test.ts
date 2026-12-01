// The first-run page shows once, to someone with nothing to come back to (DESKTOP §16 B6).
import { describe, expect, it } from "vitest";

import { gettingStartedSteps, showsWelcome, WELCOME_STEPS } from "./WelcomeDialog";

describe("the first-run page", () => {
  it("shows in a full window to someone with no threads who has not seen it", () => {
    expect(showsWelcome(false, 0, true)).toBe(true);
    expect(showsWelcome(true, 0, true)).toBe(false);
    expect(showsWelcome(false, 3, true)).toBe(false);
    expect(showsWelcome(false, 0, false)).toBe(false);
  });
});

describe("the first run's steps and the Getting started checklist (owner answer 10)", () => {
  it("has three steps for the dots", () => {
    expect(WELCOME_STEPS).toHaveLength(3);
  });

  it("ticks our own steps from what the window knows", () => {
    const steps = (nodeReady: boolean, hasFolder: boolean, hasTask: boolean) => gettingStartedSteps({ nodeReady, hasFolder, hasTask });
    expect(steps(false, false, false).map((step) => [step.label, step.done])).toEqual([["Find the node", false], ["Pick a folder", false], ["Run your first task", false]]);
    expect(steps(true, false, true).map((step) => step.done)).toEqual([true, false, true]);
  });
});
