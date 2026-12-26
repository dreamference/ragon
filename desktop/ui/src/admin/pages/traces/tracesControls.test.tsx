// @vitest-environment happy-dom
// The Traces page's controls over the app's own transport: a trace opened from the list, the way back, the period
// and Refresh. Only the primary's answers are stood in for.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { connectAdmin } from "../../production";
import { fakeNode, PRIMARY } from "../fakeNode.testkit";
import { TracesPage } from "./TracesPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const root = (operation: string) => ({ component: "client", operation, duration_ns: 2_000_000, outcome: "ok", error_kind: null });
const stored = [["a".repeat(32), "turn"], ["b".repeat(32), "search"], ["c".repeat(32), "advice"]].map(([id, operation], index) => ({
  id, start_ms: 1_766_700_000_000 - index * 60_000, root: root(operation), spans: 1, errors: 0, retries: 0, first_word_ns: null,
}));

let host: HTMLDivElement;
let reactRoot: Root;
let asked: Record<string, unknown>[];
let listed: typeof stored;
let status: number;

const control = <E extends HTMLElement>(id: string) => [...host.querySelectorAll<E>(`[data-admin-control="traces.${id}"]`)];
const press = (id: string, at = 0) => act(async () => control<HTMLButtonElement>(id)[at].click());
/** The operations of the rows on screen: of the list, or of the opened trace. */
const operations = () => [...host.querySelectorAll("table:first-of-type tbody tr td:nth-child(2) code")].map(cell => cell.textContent);
const alerts = () => [...host.querySelectorAll("[role=alert]")].map(note => note.textContent);
const shownTrace = () => host.querySelector("dl code")?.textContent ?? null;

beforeEach(async () => {
  asked = [];
  listed = stored;
  status = 200;
  const fake = fakeNode({ risks: {}, read: () => undefined, act: () => { throw new Error("a trace changes nothing"); } });
  const transport = await connectAdmin(async message => {
    const m = message as Record<string, unknown>;
    if (m.type !== "admin/v1/traces" && m.type !== "admin/v1/trace") return fake.send(message);
    asked.push(m);
    if (status !== 200) return { status, body: { error: { code: "not_found" } } };
    if (m.type === "admin/v1/traces") {
      return { status, body: { traces: listed, total: listed.length, charts: {}, nodeCharts: null, errors: [], written: 3, dropped: {} } };
    }
    const found = stored.find(trace => trace.id === m.trace)!;
    return { status, body: { id: found.id, start_ms: found.start_ms, total: 1, first_word_ns: null, engine_first_token_ns: null, queue_wait_ns: null,
      spans: [{ depth: 0, span_id: "1".repeat(16), offset_ns: 0, attempt: null, ...found.root }] } };
  }, true);
  host = document.body.appendChild(document.createElement("div"));
  reactRoot = createRoot(host);
  await act(async () => reactRoot.render(<TracesPage transport={transport} />));
  expect(asked).toEqual([{ type: "admin/v1/traces", node: PRIMARY, days: 1 }]);
});

afterEach(async () => {
  await act(async () => reactRoot.unmount());
  host.remove();
});

describe("the Traces page", () => {
  it("opens the trace that was pressed and goes back to the same list without asking again", async () => {
    expect(operations()).toEqual(["turn", "search", "advice"]);
    await press("open", 1);
    expect(asked[1]).toEqual({ type: "admin/v1/trace", node: PRIMARY, trace: stored[1].id });
    expect(shownTrace()).toBe(stored[1].id);
    expect(operations()).toEqual(["search"]);
    expect(control("open")).toHaveLength(0);
    await press("back");
    expect(shownTrace()).toBeNull();
    expect(operations()).toEqual(["turn", "search", "advice"]);
    expect(asked).toHaveLength(2);
  });

  it("says that a trace is no longer stored and keeps the list", async () => {
    status = 404;
    await press("open", 2);
    expect(alerts()).toEqual(["This trace is no longer stored, or telemetry was switched off."]);
    expect(operations()).toEqual(["turn", "search", "advice"]);
    status = 502;
    await press("open", 2);
    expect(alerts()).toEqual(["The traces could not be loaded."]);
    status = 200;
    await press("open", 2);
    expect(alerts()).toEqual([]);
    expect(shownTrace()).toBe(stored[2].id);
  });

  it("asks for the chosen period, and Refresh asks for the same one", async () => {
    await press("open", 0);
    listed = stored.slice(0, 2);
    const days = control<HTMLSelectElement>("days")[0];
    await act(async () => {
      days.value = [...days.options].find(option => option.textContent === "7 days")!.value;
      days.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(asked[2]).toEqual({ type: "admin/v1/traces", node: PRIMARY, days: 7 });
    expect(shownTrace()).toBeNull(); // the list of the new period, not the trace of the old one
    expect(operations()).toEqual(["turn", "search"]);
    listed = [];
    await press("refresh");
    expect(asked[3]).toEqual(asked[2]);
    expect(host.textContent).toContain("No traces in this period.");
  });
});
