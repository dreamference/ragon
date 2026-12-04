import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { mockPrimary, type Request } from "../../transport";
import { IndexesView } from "./IndexesPage";
import { indexRequest, readIndexes, runIndexChange } from "./indexes";

const initial = { indexes: [{ name: "Code", sizeBytes: 120 }], memoryMb: 512, paused: false };

describe("T15 indexes", () => {
  it("shows each target's index inventory, size, budget and pause state", async () => {
    const run = vi.fn(async ({ node }: Request) => ({
      summary: "", fields: node === "member" ? { ...initial, indexes: [], paused: true } : initial,
    }));
    const transport = { ...mockPrimary(), run };
    const primary = await readIndexes(transport, "primary");
    const member = await readIndexes(transport, "member");
    expect(run.mock.calls.map(([request]) => request)).toEqual([
      { node: "primary", action: "index.status", inputs: {} },
      { node: "member", action: "index.status", inputs: {} },
    ]);
    const change = vi.fn();
    const html = render(h(IndexesView, { status: primary, busy: false, change }));
    expect(html).toContain("Code");
    expect(html).toContain("120 byte");
    expect(html).toContain('value="512"');
    expect(html).toContain("Pause indexing");
    expect(html).toContain("Re-index now");
    expect(html).not.toMatch(/<select|name="dir"|type="text"|type="file"/);
    expect(html.match(/<input/g)).toHaveLength(1);
    const paused = render(h(IndexesView, { status: member, busy: false, change }));
    expect(paused).toContain("Nothing is indexed.");
    expect(paused).toContain("Resume indexing");
  });

  it("keeps all mutations on the selected node and re-indexes without a folder argument", async () => {
    const run = vi.fn(async (request: Request) => ({
      summary: "", job: request.action === "index" ? "job-1" : undefined,
    }));
    const transport = { ...mockPrimary(), run };
    await runIndexChange(transport, "member", "index.pause");
    await runIndexChange(transport, "member", "index.resume");
    await runIndexChange(transport, "member", 1024);
    await expect(runIndexChange(transport, "member", "index")).resolves.toMatchObject({ job: "job-1" });
    expect(run.mock.calls.map(([request]) => request)).toEqual([
      { node: "member", action: "index.pause", inputs: {} },
      { node: "member", action: "index.resume", inputs: {} },
      { node: "member", action: "index.budget", inputs: { memory: 1024 } },
      { node: "member", action: "index", inputs: { force: true } },
    ]);
  });

  it("checks budget limits and refuses malformed status or an unstarted job", async () => {
    for (const value of [255, 65537, 256.5, NaN]) expect(() => indexRequest("member", value)).toThrow(RangeError);
    for (const value of [256, 65536]) expect(indexRequest("member", value).inputs).toEqual({ memory: value });
    const transport = {
      ...mockPrimary(),
      async run() { return { summary: "", fields: { ...initial, indexes: [{ name: "Code", sizeBytes: -1 }] } }; },
    };
    await expect(readIndexes(transport, "member")).rejects.toThrow();
    await expect(runIndexChange(transport, "member", "index")).rejects.toThrow();
  });
});
