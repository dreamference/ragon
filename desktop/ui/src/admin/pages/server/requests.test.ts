import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { chipFrom, readMonitor, maxMonitorBytes } from "../../../../../shared/monitor";
import { mockPrimary } from "../../transport";
import { statusLines } from "../../../StatusButton";
import { RequestsView, ServerPage } from "./ServerPage";
import { parseRequests, readPercent, requestsLine } from "./requests";

const good = { id: "r1", read_done: 50, read_total: 200, cached: 100, generated: 7, wait_ms: 2500, reason: "memory" };

describe("R4 live request rows", () => {
  it("parses rows and drops malformed ones", () => {
    const view = parseRequests({ sessions: 2, queue: 1, requests: [good, { ...good, id: "bad id" }, { ...good, read_done: 300 }, { ...good, id: "r2", wait_ms: -1 }, 5] });
    expect(view.perRequest).toBe(true);
    expect(view.rows.map(r => r.id)).toEqual(["r1"]);
    expect(readPercent(view.rows[0])).toBe(25);
    expect([view.residents, view.waiting]).toEqual([2, 1]);
  });
  it("without a requests list shows counts only", () => {
    const view = parseRequests({ sessions: 1, queue: 0 });
    expect(view.perRequest).toBe(false);
    expect(parseRequests(undefined).running).toBeUndefined();
  });
  it("bounds the row count", () => {
    const many = Array.from({ length: 200 }, (_, i) => ({ ...good, id: `r${i}` }));
    expect(parseRequests({ requests: many })).toEqual({ rows: [], perRequest: false });
  });
  it("popover line is quiet when idle and warns on a queue", () => {
    expect(requestsLine(parseRequests({ sessions: 0, queue: 0 }))).toBeUndefined();
    const line = requestsLine(parseRequests({ running: 1, queue: 2, requests: [good] }))!;
    expect(line.label).toBe("1 running, 2 waiting");
    expect(line.warn).toBe(true);
    expect(line.detail).toContain("reading 50 of 200");
  });
});

describe("R4 on the Server page", () => {
  it("renders rows with percent, cached, generated and the wait reason", () => {
    const html = render(h(RequestsView, { view: parseRequests({ sessions: 1, queue: 1, requests: [good] }) }));
    expect(html).toContain("1 resident session, 1 waiting");
    expect(html).toContain("r1: Reading 50 of 200 (25%), Cached 100, Generated 7, Waited 2.5 s, Waiting for memory");
  });
  it("renders counts only when the node sends no rows", () => {
    const html = render(h(RequestsView, { view: parseRequests({ sessions: 1, queue: 0 }) }));
    expect(html).toContain("reports request counts only");
    expect(html).not.toContain("<ul");
  });
  it("renders unavailable without status and an empty list as no requests", () => {
    expect(render(h(RequestsView, { view: parseRequests(undefined) }))).toContain("Unavailable");
    expect(render(h(RequestsView, { view: parseRequests({ sessions: 0, queue: 0, requests: [] }) }))).toContain("No requests right now.");
  });
  it("the page mounts the section", () => {
    const t = mockPrimary();
    const html = render(h(ServerPage, { node: t.nodes[0], session: { role: "admin" } as never, transport: t, openJob: () => {} }));
    expect(html).toContain("Live requests");
  });
  it("the sidebar popover lists the request line", () => {
    const base = { working: 0, monitor: null, airgap: null, usage: null, onCompress: null };
    expect(statusLines(base)).toEqual([]);
    const monitor = chipFrom({ node: { state: "ok" }, items: [{ name: "engine_counters", state: "ok",
      values: { sessions_resident: 1, num_running_reqs: 0, num_queue_reqs: 2 } }] });
    const lines = statusLines({ ...base, monitor }).filter(line => line.key === "requests");
    expect(lines).toEqual([{ key: "requests", label: "0 running, 2 waiting", detail: "The server reports counts only.", tone: "warn" }]);
    const idle = parseRequests({ sessions: 1, queue: 0 });
    expect(requestsLine(idle)).toBeUndefined();
    expect(render(h(RequestsView, { view: idle }))).not.toContain("1 running");
  });
  it("discards monitor responses that cross the byte limit across chunks", async () => {
    const json = JSON.stringify({ node: { state: "ok" }, items: [] });
    const body = new ReadableStream({ start(c) {
      c.enqueue(new TextEncoder().encode(json.padEnd(maxMonitorBytes, " ")));
      c.enqueue(new Uint8Array([32]));
      c.close();
    } });
    expect(await readMonitor(async () => new Response(body), "/status")).toEqual({ state: "unknown", lines: [] });
  });
});
