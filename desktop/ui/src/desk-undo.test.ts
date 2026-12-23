import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import type { DeskUndoRecord } from "./bridge";
import { DeskUndoButtons } from "./DeskView";
import { runDeskUndo, undoErrorWords, undoState, type DeskUndoApi } from "./desk-undo";

const record = (id: number, kind: DeskUndoRecord["kind"]): DeskUndoRecord => ({ id, created_at: id, task_id: "t", kind, task_start: kind === "before_change" });
const api = (overrides: Partial<DeskUndoApi> = {}): DeskUndoApi => ({
  list: vi.fn(async () => []),
  change: vi.fn(async () => ({ restored: 2, savedPresent: 3 })),
  task: vi.fn(async () => ({ restored: 1, savedPresent: 4 })),
  ...overrides,
});

describe("the state of the buttons", () => {
  it("has nothing to undo without a snapshot, and no task to undo without a change of Ragon's", () => {
    expect(undoState([])).toEqual({ canChange: false, canTask: false });
    expect(undoState([record(1, "before_undo")])).toEqual({ canChange: true, canTask: false });
    expect(undoState([record(1, "before_change"), record(2, "before_undo")])).toEqual({ canChange: true, canTask: true });
  });
});

describe("running an undo", () => {
  it("undoes the last change, then reads the folder again", async () => {
    const calls = api();
    const refresh = vi.fn();
    const outcome = await runDeskUndo("change", "/f", calls, refresh);
    expect(calls.change).toHaveBeenCalledWith("/f");
    expect(calls.task).not.toHaveBeenCalled();
    expect(refresh).toHaveBeenCalledOnce();
    expect(outcome).toEqual({ ok: true, message: "The change was undone. Undo it again to bring it back." });
  });
  it("undoes the whole task", async () => {
    const calls = api();
    const outcome = await runDeskUndo("task", "/f", calls, () => {});
    expect(calls.task).toHaveBeenCalledWith("/f");
    expect(outcome.ok).toBe(true);
    expect(outcome.message).toContain("whole task");
    expect(outcome.message).toContain("brings it back");
  });
  it("says a failure in plain words and does not refresh", async () => {
    const refresh = vi.fn();
    const failing = api({ task: vi.fn(async () => { throw new Error("Error invoking remote method 'ragon:request': Error: There is nothing to undo yet\nat stack"); }) });
    const outcome = await runDeskUndo("task", "/f", failing, refresh);
    expect(outcome).toEqual({ ok: false, message: "Undo did not work: there is nothing to undo yet" });
    expect(refresh).not.toHaveBeenCalled();
    expect(undoErrorWords(undefined)).toBe("Undo did not work.");
  });
  it("still reports success when the refresh throws", async () => {
    const outcome = await runDeskUndo("change", "/f", api(), () => { throw new Error("gone"); });
    expect(outcome.ok).toBe(true);
  });
});

describe("the buttons", () => {
  const html = (props: Partial<Parameters<typeof DeskUndoButtons>[0]> = {}) =>
    renderToStaticMarkup(createElement(DeskUndoButtons, { state: { canChange: true, canTask: true }, busy: false, message: null, onChange: () => {}, onTask: () => {}, ...props }));
  it("shows both words and enables them when there is something to undo", () => {
    const markup = html();
    expect(markup).toContain("Undo this change");
    expect(markup).toContain("Undo the whole task");
    expect(markup).not.toContain("disabled");
  });
  it("disables them with nothing to undo or while one runs", () => {
    expect(html({ state: { canChange: false, canTask: false } }).match(/disabled/g)).toHaveLength(2);
    expect(html({ busy: true }).match(/disabled/g)).toHaveLength(2);
  });
  it("shows what was said, as an alert when it failed, without the word thread", () => {
    const markup = html({ message: { ok: false, text: "Undo did not work: no snapshot" } });
    expect(markup).toContain('role="alert"');
    expect(markup).toContain("Undo did not work: no snapshot");
    expect(markup).not.toMatch(/thread/i);
  });
});
