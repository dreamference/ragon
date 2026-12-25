import { describe, expect, it } from "vitest";

import { activeMessage } from "./position";

const view = (scrollTop: number) => ({ scrollTop, clientHeight: 400, scrollHeight: 2000 });

describe("the position rail", () => {
  it("has no tick without messages", () => expect(activeMessage([], view(0))).toBeNull());
  it("follows the scrolling through the messages", () => {
    const tops = [0, 500, 1000, 1500];
    expect(activeMessage(tops, view(0))).toBe(0);
    expect(activeMessage(tops, view(400))).toBe(1);
    expect(activeMessage(tops, view(900))).toBe(2);
  });
  it("lights the last tick once the end is in view", () => expect(activeMessage([0, 500, 1000, 1500], view(1600))).toBe(3));
});
