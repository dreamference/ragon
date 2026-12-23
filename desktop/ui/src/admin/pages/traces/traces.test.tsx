import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import vector from "../../../../../../ragon-rs/vectors/logging/trace-view.json";
import { AdminLayout, AdminPage } from "../../AdminShell";
import { areas } from "../../english";
import { connectAdmin, webAdminMessage } from "../../production";
import { mockPrimary, type AdminTransport, type Session } from "../../transport";
import { durationText, readingText, tracesText as t } from "./text";
import { TraceOverview, TraceView } from "./TracesPage";
import { chartOf, parseOverview, parseTrace } from "./traces";

const admin: Session = { accounts: true, local: false, signedIn: true, reachable: true, apiKey: false, role: "admin", user: "ana" };
const overview = { ...vector.overview, nodeCharts: { "ragon.node.memory_free": { unit: "By", kind: "gauge", points: [[1, 2 ** 31], [2, 2 ** 30]] } } };
const rows = (html: string) => [...html.matchAll(/<tr data-trace-span="(\w+)">(.*?)<\/tr>/g)].map(([, kind, body]) => ({ kind, text: body.replace(/<[^>]+>/g, "|").replace(/\|+/g, "|") }));
const node = "11111111-1111-4111-8111-111111111111";
const id = vector.trace.id;

describe("the traces page (O-D1)", () => {
  it("draws the fixture trace as the node serves it, with each broken span shown as missing", () => {
    const html = render(h(TraceView, { trace: parseTrace(vector.trace) }));
    const drawn = rows(html);
    expect(drawn.map(row => row.kind)).toEqual(vector.trace.spans.map(span =>
      "missing" in span ? "missing" : span.outcome === "ok" ? "recorded" : "failed"));
    expect(drawn.filter(row => row.kind === "missing")).toHaveLength(2);
    for (const row of drawn.filter(item => item.kind === "missing")) expect(row.text).toBe(`|${t.missing}|${t.missingWhy}|`);
    // Durations, offset, outcome with its error kind, and the retry's attempt.
    expect(drawn[0].text).toBe("|web|web.submit|+0 ms|4.2 s|ok|");
    expect(drawn[4].text).toBe("|gate|gate.forward|+560 ms|2.4 s|error| · |upstream_error|");
    expect(drawn[7].text).toBe("|launcher|provider.retry|+3 s|1 s|ok|2|");
    // The first word a person saw and the model server's first token are two readings.
    expect(html).toContain(`<dt>${t.firstWord}</dt><dd>1.9 s</dd>`);
    expect(html).toContain(`<dt>${t.engineFirstToken}</dt><dd>180 ms</dd>`);
    expect(html).toContain(`<dt>${t.queueWait}</dt><dd>250 ms</dd>`);
  });

  it("says what was not recorded instead of drawing a zero", () => {
    const bare = { ...vector.trace, first_word_ns: null, engine_first_token_ns: null, queue_wait_ns: null };
    const html = render(h(TraceView, { trace: parseTrace(bare) }));
    expect(html.match(/<dd>not recorded<\/dd>/g)).toHaveLength(3);
    const cut = render(h(TraceView, { trace: parseTrace({ ...vector.trace, total: 1200 }) }));
    expect(cut).toContain("Showing the first 6 of 1,200 steps.");
    expect(html).not.toContain("Showing the first");
  });

  it("lists the traces, the charts, the errors and what was not kept by reason", () => {
    const html = render(h(TraceOverview, { overview: parseOverview(overview), open: () => {} }));
    expect(html).toContain("Showing 1 of 1 trace, newest first.");
    expect(html).toContain("<code>web.submit</code>");
    expect(html).toContain(`<th scope="row">Free memory</th><td>1 GiB</td>`);
    expect(html).toContain(`<th scope="row">${t.charts["ragon.client.first_word"]}</th><td>1.9 s</td>`);
    expect(html).toContain(`<th scope="row">Temperature</th><td colSpan="2">No samples</td>`);
    expect(html).toContain(`<th scope="row">gate</th><td>error</td><td><code>upstream_error</code></td><td>1</td>`);
    expect(html).toContain(`<th scope="row"><code>queue_full</code></th><td>2</td>`);
    expect(html).toContain(`<th scope="row"><code>expired</code></th><td>3</td>`);
    const none = render(h(TraceOverview, { overview: parseOverview({ ...overview, traces: [], total: 0, errors: [], dropped: {}, nodeCharts: null }), open: () => {} }));
    for (const said of [t.none, t.noErrors, t.nothingDropped, t.noNode]) expect(none).toContain(said);
    // A trace whose first step was lost is still listed.
    const lost = parseOverview({ ...overview, traces: [{ ...vector.overview.traces[0], root: null, first_word_ns: null }] });
    expect(render(h(TraceOverview, { overview: lost, open: () => {} }))).toContain(t.noRoot);
  });

  it("refuses an answer of another shape", () => {
    for (const bad of [undefined, null, [], {}, { ...overview, traces: [{}] }, { ...overview, total: "1" }, { ...overview, dropped: { expired: -1 } }]) {
      expect(() => parseOverview(bad)).toThrow();
    }
    for (const bad of [undefined, {}, { ...vector.trace, spans: [{ depth: 0, span_id: "a" }] }]) expect(() => parseTrace(bad)).toThrow();
    expect(chartOf(parseOverview({ ...overview, charts: {} }), "ragon.queue.wait")).toBeUndefined();
  });

  it("writes durations and readings in their unit", () => {
    expect([durationText(1_500_000), durationText(250_000_000), durationText(1_234_000_000)]).toEqual(["1.5 ms", "250 ms", "1.23 s"]);
    expect([readingText(0.25, "s"), readingText(12.34, "{token}/s"), readingText(3, "{request}"), readingText(61.6, "Cel"), readingText(7, "%"), readingText(80, "W")])
      .toEqual(["250 ms", "12.3 tokens/s", "3", "62 °C", "7 %", "80 W"]);
  });
});

describe("the traces page and the telemetry switch", () => {
  const layout = (transport: AdminTransport) => render(h(AdminLayout, { session: admin, transport, modes: null, phone: false, initialArea: "traces" }));

  it("is hidden while telemetry is off, also when the address names it", () => {
    const off = layout(mockPrimary());
    expect(off).not.toContain('data-admin-control="area-traces"');
    expect(off).toContain("<h1>Fleet overview</h1>");
    const direct = render(h(AdminPage, { area: "traces", node: mockPrimary().nodes[0], session: admin, transport: mockPrimary(), openJob: () => {} }));
    expect(direct).toContain("Area unavailable");
    expect(direct).not.toContain("traces.refresh");
    const on = layout({ ...mockPrimary(), telemetry: () => true, traces: async () => overview, trace: async () => vector.trace });
    expect(on).toContain('data-admin-control="area-traces"');
    expect(on).toContain(`<h1>${areas.traces}</h1>`);
    expect(on).toContain("traces.refresh");
  });

  it("reads the switch from the node's answer and asks the primary for the traces", async () => {
    const sent: unknown[] = [];
    const connect = (telemetry: unknown) => connectAdmin(async message => {
      if (message.type === "admin/nodes") return { status: 200, body: { primary: node, nodes: [{ id: node, name: "studio" }], ...(telemetry !== undefined && { telemetry }) } };
      if (message.type === "admin/catalogue") return { status: 200, body: { actions: {}, messages: {} } };
      sent.push(message);
      return message.type === "admin/v1/trace" ? { status: 200, body: vector.trace } : message.type === "admin/v1/traces" ? { status: 200, body: overview } : { status: 404, body: null };
    }, true);
    for (const said of [undefined, false, "true", 1]) expect((await connect(said)).telemetry!(), String(said)).toBe(false);
    const on = await connect(true);
    expect(on.telemetry!()).toBe(true);
    sent.length = 0;
    expect(parseOverview(await on.traces!(7)).total).toBe(1);
    expect(parseTrace(await on.trace!(id)).id).toBe(id);
    expect(sent).toEqual([{ type: "admin/v1/traces", node, days: 7 }, { type: "admin/v1/trace", node, trace: id }]);
  });

  it("calls the two v1 routes on the web page", async () => {
    const before = globalThis.fetch;
    const urls: string[] = [];
    globalThis.fetch = (async (url: string) => {
      urls.push(String(url));
      return new Response("{}", { status: 200, headers: { "content-type": "application/json" } });
    }) as typeof fetch;
    Object.defineProperty(globalThis, "localStorage", { value: { getItem: () => null }, configurable: true });
    try {
      await webAdminMessage({ type: "admin/v1/traces", node, days: 7 });
      await webAdminMessage({ type: "admin/v1/trace", node, trace: id });
    } finally {
      globalThis.fetch = before;
      delete (globalThis as { localStorage?: unknown }).localStorage;
    }
    expect(urls).toEqual([`/api/admin/v1/nodes/${node}/traces?days=7`, `/api/admin/v1/nodes/${node}/traces/${id}`]);
  });
});
