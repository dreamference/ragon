import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { LabsPage, LabsView, labsSaving, labsSettled, type LabsRows } from "./LabsPage";
import { labsEn, type LabsSource, type LabsSwitch } from "./labsSource";

const alpha: LabsSwitch = { name: "alpha", on: false, effect: "does alpha", rollback: "undo alpha" };
const beta: LabsSwitch = { name: "beta", on: true, effect: "does beta", rollback: "undo beta" };
const noop = (): void => undefined;

describe("labsSaving", () => {
  it("marks only the changed row as saving with the requested state", () => {
    const before: LabsRows = { beta: { phase: "saved", on: true, message: "ok" } };
    const rows = labsSaving(before, "alpha", true);
    expect(rows.alpha).toEqual({ phase: "saving", on: true, message: labsEn.saving });
    expect(rows.beta).toBe(before.beta);
  });
});

describe("labsSettled", () => {
  it("keeps the new state and uses the summary when saved", () => {
    const result = labsSettled([alpha, beta], {}, "alpha", true, { summary: "done" });
    expect(result.switches.find(item => item.name === "alpha")?.on).toBe(true);
    expect(result.rows.alpha).toEqual({ phase: "saved", on: true, message: labsEn.saved("done") });
  });
  it("falls back to the state name when the summary is empty", () => {
    const result = labsSettled([alpha], {}, "alpha", true, { summary: "" });
    expect(result.rows.alpha?.message).toBe(labsEn.saved(labsEn.on));
  });
  it("puts the old state back on failure", () => {
    const result = labsSettled([beta], {}, "beta", false, { failed: true });
    expect(result.switches).toEqual([beta]);
    expect(result.rows.beta).toEqual({ phase: "failed", on: true, message: labsEn.rowFailed(labsEn.on) });
  });
  it("assumes the opposite state when the switch is unknown", () => {
    const result = labsSettled([], {}, "gone", true, { failed: true });
    expect(result.rows.gone?.on).toBe(false);
  });
});

describe("LabsView", () => {
  it("renders each switch with state, effect and rollback", () => {
    const html = render(h(LabsView, { switches: [alpha, beta], rows: {}, toggle: noop }));
    expect(html).toContain('data-labs-row="alpha"');
    expect(html).toContain(`alpha · ${labsEn.off}`);
    expect(html).toContain(`beta · ${labsEn.on}`);
    expect(html).toContain("does alpha");
    expect(html).toContain("undo beta");
  });
  it("shows a saving row as busy, disabled and with the pending state", () => {
    const html = render(h(LabsView, { switches: [alpha], rows: labsSaving({}, "alpha", true), toggle: noop }));
    expect(html).toContain('aria-busy="true"');
    expect(html).toContain("disabled");
    expect(html).toContain(`alpha · ${labsEn.on}`);
    expect(html).toContain(labsEn.saving);
  });
  it("announces a failed row as an alert", () => {
    const rows: LabsRows = { alpha: { phase: "failed", on: false, message: "nope" } };
    const html = render(h(LabsView, { switches: [alpha], rows, toggle: noop }));
    expect(html).toContain('role="alert"');
    expect(html).toContain("nope");
  });
  it("disables every switch while locked", () => {
    const html = render(h(LabsView, { switches: [alpha, beta], rows: {}, locked: true, toggle: noop }));
    expect(html.match(/disabled/g)?.length).toBe(2);
  });
});

describe("LabsPage", () => {
  const source: LabsSource = { list: vi.fn(async () => [alpha]), set: vi.fn(async () => "saved") };
  it("renders the title and the initial switches without loading", () => {
    const html = render(h(LabsPage, { source, initial: [alpha, beta] }));
    expect(html).toContain(labsEn.title);
    expect(html).toContain("does beta");
    expect(html).not.toContain(labsEn.none);
  });
  it("says so when the node has no switches", () => {
    const html = render(h(LabsPage, { source, initial: [] }));
    expect(html).toContain('data-admin-state="empty"');
    expect(html).toContain(labsEn.none);
  });
  it("shows no rows before the first list arrives", () => {
    const html = render(h(LabsPage, { source }));
    expect(html).not.toContain("data-labs-row");
  });
});
