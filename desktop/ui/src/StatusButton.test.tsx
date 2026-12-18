// The status button (APP_UI_MATCH R9): the helper that turns what the page knows into the lines its
// popover lists, and the button itself, which shows a dot on the worst state.
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";

import { StatusButton, statusLines, type StatusLine } from "./StatusButton";

const monitor = (state: string, lines: string[] = []): { state: string; lines: string[] } => ({ state, lines });

describe("statusLines", () => {
  it("adds nothing for a quiet page", () => {
    expect(statusLines({ working: 1, monitor: null, airgap: null, usage: null, onCompress: null })).toEqual([]);
    expect(statusLines({ working: 2, monitor: { state: "off", lines: [] }, airgap: null, usage: null, onCompress: null }).map((line) => line.key)).toEqual(["working"]);
  });

  it("lists the working count only when more than one is working", () => {
    const line = statusLines({ working: 3, monitor: null, airgap: null, usage: null, onCompress: null })[0];
    expect(line).toEqual({ key: "working", label: "3 working", detail: "Chats and subagents working at once share the one model server." });
  });

  it("lists the node state, coloured ok or warn, with its lines or a quiet detail", () => {
    const ok = statusLines({ working: 1, monitor: monitor("ok"), airgap: null, usage: null, onCompress: null })[0];
    expect(ok).toEqual({ key: "node", label: "Node ok", detail: "Node monitor: everything is ok", tone: "ok" });
    const warn = statusLines({ working: 1, monitor: monitor("degraded", ["link down"]), airgap: null, usage: null, onCompress: null })[0];
    expect(warn).toEqual({ key: "node", label: "Node degraded", detail: "link down", tone: "warn" });
    expect(statusLines({ working: 1, monitor: monitor("unknown"), airgap: null, usage: null, onCompress: null })).toEqual([]);
  });

  it("lists the air-gap state with its source", () => {
    expect(statusLines({ working: 1, monitor: null, airgap: { level: "on", source: "config" }, usage: null, onCompress: null })).toEqual([
      { key: "airgap", label: "Air-gapped on", detail: "config", tone: "ok" },
    ]);
  });

  it("lists context use, warns at ninety percent and offers the compress action", () => {
    const calm = statusLines({ working: 1, monitor: null, airgap: null, usage: { used: 90_000, window: 200_000, percent: 45 }, onCompress: null })[0];
    expect(calm).toEqual({ key: "context", label: "Context 45%", detail: "90,000 of 200,000 tokens", tone: "ok" });
    const hot = statusLines({ working: 1, monitor: null, airgap: null, usage: { used: 180_000, window: 200_000, percent: 95 }, onCompress: null })[0];
    expect(hot).toEqual({ key: "context", label: "Context 95%", detail: "180,000 of 200,000 tokens", tone: "warn" });
    let runs = 0;
    const withAction = statusLines({ working: 1, monitor: null, airgap: null, usage: { used: 90_000, window: 200_000, percent: 45 }, onCompress: () => { runs += 1; } })[0];
    expect(withAction.action).toEqual({ label: "Compress", run: expect.any(Function) });
    withAction.action?.run();
    expect(runs).toBe(1);
  });
});

describe("StatusButton", () => {
  const okLines: StatusLine[] = [{ key: "airgap", label: "Air-gapped off", detail: "config", tone: "ok" }];
  const warnLines: StatusLine[] = [
    { key: "context", label: "Context 95%", detail: "180,000 of 200,000 tokens", tone: "warn" },
    { key: "working", label: "2 working", detail: "shared server" },
  ];

  it("renders nothing when there are no lines", () => {
    expect(renderToStaticMarkup(<StatusButton lines={[]} />)).toBe("");
  });

  it("renders a quiet button with no dot, closed by default", () => {
    const html = renderToStaticMarkup(<StatusButton lines={okLines} />);
    expect(html).toContain('class="menu-anchor status-anchor"');
    expect(html).toContain('class="icon status-button"');
    expect(html).toContain('aria-label="Status" title="Status" aria-haspopup="menu" aria-expanded="false"');
    expect(html).toContain('class="icon-svg icon-activity" width="16"');
    expect(html).not.toContain("status-dot");
    expect(html).not.toContain('role="menu"');
    expect(html).not.toContain("menu-line");
  });

  it("renders the warn class and dot when any line is warn-toned", () => {
    const html = renderToStaticMarkup(<StatusButton lines={warnLines} />);
    expect(html).toContain('class="icon status-button warn"');
    expect(html).toContain('<span class="status-dot" aria-hidden="true"></span>');
    expect(html).not.toContain('role="menu"');
  });

});
