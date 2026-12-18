import { describe, expect, it } from "vitest";

import { slowerModeLabel } from "./slowerMode";

const SENTENCE =
  "Slower mode: the node's Mac is older Apple silicon, so answers come more slowly than on an M5, and it serves one conversation at a time (a second one waits for the first).";

describe("the Slower mode label", () => {
  it("is shown for the launcher's sentence, short in the line and whole on hover", () => {
    const label = slowerModeLabel(SENTENCE);
    expect(label?.text).toBe("Slower mode: older Mac, one conversation at a time");
    expect(label?.detail).toBe(SENTENCE);
  });

  it("drops the one-conversation words when the launcher's sentence does not say them", () => {
    expect(slowerModeLabel("Slower mode: the node's Mac is older Apple silicon, so answers come more slowly than on an M5.")?.text).toBe("Slower mode: older Mac");
  });

  it("is hidden when the node says nothing (fast path or a missing field)", () => {
    expect(slowerModeLabel(null)).toBeNull();
    expect(slowerModeLabel(undefined)).toBeNull();
    expect(slowerModeLabel("")).toBeNull();
  });
});
