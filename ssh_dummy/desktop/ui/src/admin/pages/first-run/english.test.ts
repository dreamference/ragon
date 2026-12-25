import { describe, expect, it } from "vitest";
import { firstRunText } from "./english";

const STEP_KEYS = ["account", "host", "model", "role", "remote", "bridge", "check"] as const;

describe("firstRunText", () => {
  it("has plain English titles for the static labels", () => {
    expect(firstRunText.title).toBe("Set up this node");
    expect(firstRunText.next).toBe("Continue");
    expect(firstRunText.back).toBe("Back");
    expect(firstRunText.finish).toBe("Finish setup");
    expect(firstRunText.done).toBe("Done");
    expect(firstRunText.skipped).toBe("Skipped");
    expect(firstRunText.open).toBe("Not done yet");
  });

  it("names every step and gives each one a hint", () => {
    for (const key of STEP_KEYS) {
      expect(firstRunText.steps[key].length).toBeGreaterThan(0);
      expect(firstRunText.hints[key].length).toBeGreaterThan(0);
    }
    expect(Object.keys(firstRunText.steps)).toEqual([...STEP_KEYS]);
    expect(Object.keys(firstRunText.hints)).toEqual([...STEP_KEYS]);
  });

  it("fills the node name into the intro and offer messages", () => {
    expect(firstRunText.intro("alpha")).toContain("get alpha ready");
    expect(firstRunText.offer("alpha")).toBe("alpha has not been through first-run setup yet.");
    expect(firstRunText.primaryNow("alpha")).toContain("alpha is the primary now");
    expect(firstRunText.accountsOff("alpha")).toContain("Accounts are off on alpha");
    expect(firstRunText.accountRefused("alpha")).toContain("The first account of alpha");
  });

  it("fills the progress counter", () => {
    expect(firstRunText.progress(2, 7)).toBe("Step 2 of 7");
    expect(firstRunText.progress(7, 7)).toBe("Step 7 of 7");
  });

  it("fills user and area values", () => {
    expect(firstRunText.accountExists("sample-admin")).toContain("is sample-admin.");
    expect(firstRunText.doLater("Nodes")).toBe("Do this later in Nodes.");
    expect(firstRunText.openArea("Nodes")).toBe("Open Nodes");
  });

  it("keeps the account command untranslated", () => {
    expect(firstRunText.accountCommand).toBe("ragon-admin node user add <name>");
  });

  it("offers the choices and summary labels", () => {
    expect(firstRunText.primaryChoice).toMatch(/primary/);
    expect(firstRunText.secondaryChoice).toMatch(/joins/);
    expect(firstRunText.secondaryHow).toContain("ragon-admin node add <name>");
    expect(firstRunText.secondaryHow).not.toMatch(/code|scan/i);
    expect(firstRunText.summaryTitle).toBe("Steps");
    expect(firstRunText.laterTitle).toBe("Left for later");
    expect(firstRunText.allDone).toBe("Every step is done.");
  });

  it("offers skip and start controls", () => {
    expect(firstRunText.skip).toBe("Skip for now");
    expect(firstRunText.skipSetup).toBe("Skip setup");
    expect(firstRunText.start).toBe("Start setup");
    expect(firstRunText.later).toBe("Not now");
    expect(firstRunText.reopen).toBe("Run first-run setup again");
    expect(firstRunText.optional).toBe("Optional");
    expect(firstRunText.missing).toMatch(/does not offer/);
  });
});
