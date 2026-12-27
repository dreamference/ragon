import fs from "node:fs";
import { afterEach, expect, test, vi } from "vitest";
import { forgetLinkProbe, linksAllowed, skipWithoutLinks } from "./symlink-support";

afterEach(() => {
  vi.restoreAllMocks();
  forgetLinkProbe();
});

function refuse(code: string) {
  vi.spyOn(fs, "symlinkSync").mockImplementation(() => {
    throw Object.assign(new Error(`${code}: operation not permitted, symlink`), { code });
  });
}

test("a system that answers EPERM to a link is one that refuses links, and the test is skipped with a reason", () => {
  refuse("EPERM");
  expect(linksAllowed()).toBe(false);
  const skip = vi.fn((note?: string) => { throw new Error(`skipped: ${note}`); });
  expect(() => skipWithoutLinks({ skip: skip as never })).toThrow(/refuses to create symbolic links/);
});

test("a system that allows links keeps running the test", () => {
  vi.spyOn(fs, "symlinkSync").mockImplementation(() => undefined);
  expect(linksAllowed()).toBe(true);
  const skip = vi.fn();
  skipWithoutLinks({ skip: skip as never });
  expect(skip).not.toHaveBeenCalled();
});

test("any other error from a link is a fault, not a reason to skip", () => {
  refuse("ENOSPC");
  expect(() => linksAllowed()).toThrow(/ENOSPC/);
});
