import type { ReactElement, ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { mockNight } from "./api";
import { NightPage, NightView, type NightHandlers } from "./NightPage";

type Controls = NonNullable<Parameters<typeof NightView>[0]["controls"]>;
const all: Controls = { order: true, report: true, decide: true, hours: true, pause: true, resume: true };

function recorder(): { handlers: NightHandlers; calls: string[] } {
  const calls: string[] = [];
  const handlers: NightHandlers = {
    moveTask: (index, by) => calls.push(`move:${index}:${by}`),
    saveOrder: () => calls.push("save"),
    setWindow: window => calls.push(`window:${window}`),
    togglePause: () => calls.push("pause"),
    readReport: name => calls.push(`read:${name}`),
    decide: (id, decision) => calls.push(`decide:${id}:${decision}`),
  };
  return { handlers, calls };
}

interface Found { props: { onClick?: () => void; children?: ReactNode; disabled?: boolean } }
/** Expands function components and collects every button element in the tree. */
function buttons(node: ReactNode, out: Found[] = []): Found[] {
  if (Array.isArray(node)) { node.forEach(child => buttons(child, out)); return out; }
  if (node === null || typeof node !== "object") return out;
  const element = node as ReactElement<{ children?: ReactNode }>;
  if (element.type === "button") out.push(element as unknown as Found);
  buttons(element.props.children, out);
  return out;
}
const text = (node: ReactNode): string => Array.isArray(node) ? node.map(text).join("") : typeof node === "string" ? node : "";
const find = (found: Found[], label: string): Found => {
  const hit = found.find(button => text(button.props.children) === label);
  if (!hit) throw new Error(`no button ${label}`);
  return hit;
};

function view(extra: { controls?: Controls; message?: string; report?: string; order?: string[]; status?: ReturnType<typeof mockNight>["state"] } = {}) {
  const status = extra.status ?? mockNight().state;
  const { handlers, calls } = recorder();
  const props = { status, order: extra.order ?? status.queue.map(task => task.id), node: "Primary", handlers, ...extra };
  return { props, calls, tree: NightView(props), html: renderToStaticMarkup(<NightView {...props} />) };
}

describe("NightView", () => {
  it("renders the status, queue, reports and results", () => {
    const { html } = view();
    for (const part of ["Night Shift", "first (queued)", "2026-12-01.md", "done earlier (done)", "22:00-06:00"]) expect(html).toContain(part);
  });
  it("shows a message and a report body when given", () => {
    const { html } = view({ message: "Saved now", report: "report body" });
    expect(html).toContain('<p role="status">Saved now</p>');
    expect(html).toContain("<pre>report body</pre>");
  });
  it("skips ids missing from the status when ordering the queue", () => {
    const { html } = view({ order: ["t2", "gone", "t1"] });
    expect(html.indexOf("second")).toBeLessThan(html.indexOf("first"));
    expect(html).not.toContain("third (");
  });
  it("shows the pause state with a resume button", () => {
    const status = mockNight({ pausedUntil: "later" }).state;
    const { html } = view({ status });
    expect(html).toContain("Paused until later.");
    expect(html).toContain("Resume");
  });
  it("shows a decision instead of the take and drop buttons", () => {
    const status = mockNight({ finished: [{ id: "t9", text: "old", status: "done", decision: "dropped" }] }).state;
    const { html } = view({ status });
    expect(html).toContain("old (done) · ");
    expect(html).not.toContain("Take the result");
  });
  it("hides every control the node does not offer", () => {
    const off: Controls = { order: false, report: false, decide: false, hours: false, pause: false, resume: false };
    const { tree, html } = view({ controls: off });
    expect(buttons(tree)).toHaveLength(0);
    expect(html).not.toContain("<form");
    expect(html).toContain("<p>22:00-06:00</p>");
  });
  it("calls the handlers from its buttons", () => {
    const { tree, calls } = view({ controls: all });
    const found = buttons(tree);
    expect(found[0]?.props.disabled).toBe(true);
    const down = found.filter(button => text(button.props.children) === "Move down");
    down[0]?.props.onClick?.();
    find(found, "Save order").props.onClick?.();
    find(found, "Read").props.onClick?.();
    find(found, "Take the result").props.onClick?.();
    find(found, "Drop the result").props.onClick?.();
    expect(calls).toEqual(["move:0:1", "save", "read:2026-12-02.md", "decide:t0:taken", "decide:t0:dropped"]);
  });
  it("disables saving an empty queue and names the effect of a confirmation", () => {
    const status = mockNight({ queue: [] }).state;
    const { tree, html } = view({ status, controls: all });
    expect(find(buttons(tree), "Save order").props.disabled).toBe(true);
    const confirmed = renderToStaticMarkup(<NightView {...view().props} confirm={{ id: "t0", decision: "dropped" }} />);
    expect(confirmed).toContain('role="alertdialog"');
    expect(html).toContain("No tasks are waiting.");
  });
});

describe("NightPage", () => {
  it("shows the loading text before the status arrives", () => {
    const html = renderToStaticMarkup(<NightPage api={mockNight()} node="Primary" nodeId="n1" />);
    expect(html).toContain('role="status"');
  });
});
