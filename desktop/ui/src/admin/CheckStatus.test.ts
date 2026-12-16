import { createElement as h } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { CheckStatus, updateCheck, type CheckedValue } from "./CheckStatus";
import { checkText } from "./english";
import { serverControlPort } from "./pages/server/ServerPage";

const checkMarkup = (check: CheckedValue<unknown>) => renderToStaticMarkup(
  h(CheckStatus, { check, id: "server-summary", retry: () => {}, stale: true }),
);

describe("Admin check status", () => {
  it("reports an initial attempt, and stamps only a successful read", () => {
    const start = updateCheck({ phase: "idle" }, { kind: "start", mode: "background" });
    expect(checkMarkup(start)).toContain(checkText.pending);
    expect(checkMarkup(start)).toContain(checkText.never);
    const complete = updateCheck(start, { kind: "accepted", value: { port: 3100 }, at: 1000 });
    expect(checkMarkup(complete)).toContain('dateTime="1970-01-01T00:00:01.000Z"');
    expect(checkMarkup(complete)).toContain(checkText.complete);
  });

  it("keeps a successful Server check and port steady through a background poll", () => {
    const complete: CheckedValue<Record<string, unknown>> = {
      phase: "complete", value: { port: 3100 }, lastSuccess: 1000,
    };
    const refreshing = updateCheck(complete, { kind: "start", mode: "background" });
    expect(refreshing).toBe(complete);
    expect(checkMarkup(refreshing)).not.toContain(checkText.stale);
    expect(serverControlPort(refreshing)).toBe(3100);
    const refreshed = updateCheck(refreshing, { kind: "accepted", value: { port: 3200 }, at: 2000 });
    expect(refreshed.lastSuccess).toBe(2000);
    expect(serverControlPort(refreshed)).toBe(3200);
  });

  it("keeps an unsuccessful Server poll failed without resurrecting its stale port", () => {
    const complete: CheckedValue<Record<string, unknown>> = {
      phase: "complete", value: { port: 3100 }, lastSuccess: 1000,
    };
    const failed = updateCheck(complete, { kind: "failed" });
    const polling = updateCheck(failed, { kind: "start", mode: "background" });
    expect(polling).toBe(failed);
    expect(checkMarkup(polling)).toMatch(/role="alert"/);
    expect(checkMarkup(polling)).toContain(checkText.stale);
    expect(checkMarkup(polling)).toContain('data-admin-control="retry-server-summary"');
    expect(checkMarkup(polling)).toContain('dateTime="1970-01-01T00:00:01.000Z"');
    expect(serverControlPort(polling)).toBeUndefined();

    const retry = updateCheck(polling, { kind: "start", mode: "interactive" });
    expect(checkMarkup(retry)).toContain(checkText.pending);
    expect(checkMarkup(retry)).not.toContain(checkText.stale);
    expect(retry.lastSuccess).toBe(1000);
    expect(serverControlPort(retry)).toBeUndefined();
    expect(serverControlPort(updateCheck(retry, { kind: "accepted", value: { port: 3200 }, at: 2000 }))).toBe(3200);
  });
});
