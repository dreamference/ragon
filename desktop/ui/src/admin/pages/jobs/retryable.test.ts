import { describe, expect, it } from "vitest";
import { isJobRetryable } from "./jobs";

const failed = (inputs: Record<string, string | boolean | number | string[]>) =>
  ({ state: "failed" as const, action: "backup.restore", inputs });

describe("a failed job's Retry button", () => {
  it("is offered for plain inputs", () => {
    expect(isJobRetryable(failed({ backup: "b1", force: true }))).toBe(true);
  });

  it("is withheld when an input was recorded as a placeholder instead of its value", () => {
    expect(isJobRetryable(failed({ key: "<secret>" }))).toBe(false);
    expect(isJobRetryable(failed({ file: "<upload>" }))).toBe(false);
    expect(isJobRetryable(failed({ files: ["<upload>", "<upload>"] }))).toBe(false);
    expect(isJobRetryable(failed({ tokens: ["<secret>"] }))).toBe(false);
  });
});
