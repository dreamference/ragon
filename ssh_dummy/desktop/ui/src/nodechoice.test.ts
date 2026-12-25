import { describe, expect, it } from "vitest";

import launcher from "../../../ragon-rs/queue/src/lib.rs?raw";
import refusals from "../../../ragon-rs/vectors/node-choice-refusals.txt?raw";
import type { NodeEntry } from "./bridge";
import { needsNodeChoice, pickable, primaryWait } from "./nodechoice";

describe("the start-up node picker", () => {
  it("asks only when the launcher refused for several nodes", () => {
    expect(needsNodeChoice(["Error: Several Ragon nodes are on this network:", "  1. a"])).toBe(true);
    expect(needsNodeChoice(["the model server stopped"])).toBe(false);
    expect(needsNodeChoice([])).toBe(false);
  });

  // Row 105 of the fake-tests audit: not a string typed here, but the headings the launcher's own `choose`
  // ends `ragon app-server` with (ragon-rs/vectors/node-choice-refusals.txt, asserted against `choose` by
  // the launcher's test `the_refusal_headings_are_the_ones_the_desktop_picker_reads`). Both are a stop
  // for want of a chosen node: a remembered node that is gone leaves the user with the same choice.
  describe("the launcher's refusals", () => {
    const headings = refusals.split("\n").filter(Boolean);
    it("has both of the launcher's headings", () => expect(headings).toHaveLength(2));
    it.each([0, 1])("shows the picker for refusal %i", (index) => {
      expect(needsNodeChoice([`Error: ${headings[index]}`])).toBe(true);
    });
  });

  it("offers the nodes that can be chosen by a name", () => {
    const node = (name: string, choice: string | null) => ({ name, id: name, choice }) as NodeEntry;
    expect(pickable([node("a", "a"), node("b", null)]).map((n) => n.name)).toEqual(["a"]);
  });
});

describe("the wait for the primary", () => {
  const waits = "⏳ Waiting for the primary (spark-1), which does not answer; Ragon goes on by itself when it is back.";

  it("is the launcher's sentence until its next progress line", () => {
    expect(primaryWait([])).toBeNull();
    expect(primaryWait(["⏳ Waiting for the model server at http://spark-1:8000: 0s"])).toBeNull();
    expect(primaryWait(["a note", waits, "a hint"])).toBe(waits.slice(2));
    expect(primaryWait([waits, "⏳ Waiting for the model server at http://spark-1:8000: 0s"])).toBeNull();
  });

  it("is said in the words the launcher uses", () => {
    expect(launcher).toContain('format!("⏳ Waiting for the primary ({primary}), {why};');
  });
});
