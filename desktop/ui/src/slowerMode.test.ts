import { describe, expect, it } from "vitest";

import { slowerModeLabel } from "./slowerMode";

const SENTENCE =
  "Older-Mac mode: the node's Mac is older Apple silicon, so conversations are limited to 64K tokens of context and answers come more slowly than on an M5, and it serves one conversation at a time (a second one waits for the first).";

describe("the Older-Mac mode label", () => {
  it("is shown for the launcher's sentence, short in the line and whole on hover", () => {
    const label = slowerModeLabel(SENTENCE);
    expect(label?.text).toBe("Older-Mac mode: 64K context, one conversation at a time");
    expect(label?.detail).toBe(SENTENCE);
  });

  it("drops the one-conversation words when the launcher's sentence does not say them", () => {
    expect(slowerModeLabel("Older-Mac mode: the node's Mac is older Apple silicon, so conversations are limited to 64K tokens of context and answers come more slowly than on an M5.")?.text).toBe("Older-Mac mode: 64K context");
  });

  it("shows no cap when the sentence names none", () => {
    expect(slowerModeLabel("Older-Mac mode: the node's Mac is older Apple silicon, so answers come more slowly than on an M5.")?.text).toBe("Older-Mac mode: older Mac");
  });

  it("is hidden when the node says nothing (fast path or a missing field)", () => {
    expect(slowerModeLabel(null)).toBeNull();
    expect(slowerModeLabel(undefined)).toBeNull();
    expect(slowerModeLabel("")).toBeNull();
  });
});
