// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { StatusButton, statusLines, type StatusLine } from "./StatusButton";
import { ContextRing } from "./ComposerView";
import { usePromptEstimate } from "./contextRing";
import type { ThreadTokenUsage } from "./protocol/v2/ThreadTokenUsage";
import { ServerPage } from "./admin/pages/server/ServerPage";
import { mockPrimary, type Session } from "./admin/transport";

const switches = vi.hoisted(() => ({ estimate: false, requests: false }));
vi.mock("./releaseSwitches", () => ({
  get NEXT_PROMPT_IN_STATUS() { return switches.estimate; },
  get SERVER_REQUEST_COUNTS() { return switches.requests; },
  SERVER_REQUEST_ROWS: false,
}));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  switches.estimate = false;
  switches.requests = false;
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function renderStatus(lines: StatusLine[]): void {
  act(() => root.render(<StatusButton lines={lines} />));
}

describe("statusLines", () => {
  it("omits quiet states including single active worker and inactive monitor states", () => {
    const base = { working: 1, monitor: null, airgap: null, usage: null, onCompress: null };
    expect(statusLines({ ...base, working: 0 })).toEqual([]);
    expect(statusLines(base)).toEqual([]);
    expect(statusLines({ ...base, monitor: { state: "unknown", lines: ["pending"] } })).toEqual([]);
    expect(statusLines({ ...base, monitor: { state: "off", lines: [] } })).toEqual([]);
  });

  it("formats working, monitor, airgap, and context usage lines with warn thresholds", () => {
    const onCompress = vi.fn<() => void>();
    const okLines = statusLines({
      working: 2, monitor: { state: "ok", lines: [] }, airgap: { level: "strict", source: "workspace policy" },
      usage: { used: 450, window: 1000, percent: 89 }, onCompress: null,
    });
    expect(okLines).toEqual([
      { key: "working", label: "2 working", detail: "Chats and subagents working at once share the one model server." },
      { key: "node", label: "Node ok", detail: "Node monitor: everything is ok", tone: "ok" },
      { key: "airgap", label: "Air-gapped strict", detail: "workspace policy", tone: "ok" },
      { key: "context", label: "Context 89%", detail: `${(450).toLocaleString()} of ${(1000).toLocaleString()} tokens`, percent: 89, tone: "ok" },
    ]);

    const warnLines = statusLines({
      working: 0, monitor: { state: "degraded", lines: ["Memory pressure", "Queue full"] },
      airgap: null, usage: { used: 9000, window: 10000, percent: 90 }, onCompress,
    });
    expect(warnLines).toHaveLength(2);
    expect(warnLines[0]).toEqual({ key: "node", label: "Node degraded", detail: "Memory pressure\nQueue full", tone: "warn" });
    expect(warnLines[1]?.tone).toBe("warn");
    expect(warnLines[1]?.label).toBe("Context 90%");
    expect(warnLines[1]?.detail).toBe(`${(9000).toLocaleString()} of ${(10000).toLocaleString()} tokens`);
    expect(warnLines[1]?.action?.label).toBe("Compress");
    warnLines[1]?.action?.run();
    expect(onCompress).toHaveBeenCalledTimes(1);
  });
});

describe("StatusButton", () => {
  it("renders nothing when lines is empty and omits warn dot when no line warns", () => {
    renderStatus([]);
    expect(host.innerHTML).toBe("");

    renderStatus([
      { key: "working", label: "2 working", detail: "Shared server" },
      { key: "airgap", label: "Air-gapped on", detail: "policy", tone: "ok" },
    ]);
    const button = host.querySelector<HTMLButtonElement>('button.status-button[aria-label="Status"]');
    expect(button).not.toBeNull();
    expect(button?.classList.contains("warn")).toBe(false);
    expect(button?.getAttribute("aria-haspopup")).toBe("menu");
    expect(button?.getAttribute("aria-expanded")).toBe("false");
    expect(button?.querySelector("svg")).not.toBeNull();
    expect(host.querySelector(".status-dot")).toBeNull();
    expect(host.querySelector('[role="menu"]')).toBeNull();
  });

  it("shows warn indicator, toggles popover lines, runs action and closes, and closes on Escape", () => {
    const runCompress = vi.fn<() => void>();
    renderStatus([
      { key: "node", label: "Node ok", detail: "Healthy", tone: "ok" },
      { key: "context", label: "Context 95%", detail: "950 of 1,000 tokens", tone: "warn", action: { label: "Compress", run: runCompress } },
    ]);

    const trigger = host.querySelector<HTMLButtonElement>("button.status-button")!;
    expect(trigger.classList.contains("warn")).toBe(true);
    expect(trigger.querySelector('.status-dot[aria-hidden="true"]')).not.toBeNull();

    act(() => trigger.click());
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    const menu = host.querySelector<HTMLElement>('[role="menu"][aria-label="Status"]');
    expect(menu).not.toBeNull();
    const renderedLines = Array.from(menu!.querySelectorAll<HTMLElement>(".status-line"));
    expect(renderedLines.map((el) => el.querySelector("strong")?.textContent)).toEqual(["Node ok", "Context 95%"]);
    expect(renderedLines.map((el) => el.getAttribute("title"))).toEqual(["Healthy", "950 of 1,000 tokens"]);
    expect(renderedLines[0]?.classList.contains("ok")).toBe(true);
    expect(renderedLines[1]?.classList.contains("warn")).toBe(true);

    const items = Array.from(menu!.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'));
    expect(items.map((item) => item.textContent)).toEqual(["Compress"]);
    act(() => items[0]!.click());
    expect(runCompress).toHaveBeenCalledTimes(1);
    expect(host.querySelector('[role="menu"]')).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");

    act(() => trigger.click());
    act(() => trigger.click());
    expect(host.querySelector('[role="menu"]')).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");

    act(() => trigger.click());
    const reopened = host.querySelector<HTMLElement>('[role="menu"]')!;
    act(() => { reopened.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
    expect(host.querySelector('[role="menu"]')).not.toBeNull();
    act(() => { reopened.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    expect(host.querySelector('[role="menu"]')).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
  });
});


describe("0.9.12 status switches", () => {
  const snapshot = { working: 0, monitor: null, airgap: null, usage: null, onCompress: null };
  const n = (value: number) => value.toLocaleString();

  it("ships both additions off", async () => {
    const shipped = await vi.importActual<typeof import("./releaseSwitches")>("./releaseSwitches");
    expect([shipped.NEXT_PROMPT_IN_STATUS, shipped.SERVER_REQUEST_COUNTS]).toEqual([false, false]);
  });

  it.each([true, false])("shares the Work composer estimate with the open status popover when enabled = %s", enabled => {
    switches.estimate = enabled;
    const tokens = { totalTokens: 240, inputTokens: 240, cachedInputTokens: 0, cacheWriteInputTokens: 0, outputTokens: 0, reasoningOutputTokens: 0 };
    const usage: ThreadTokenUsage = { last: tokens, total: tokens, modelContextWindow: 8192 };
    function WorkStatus() {
      const { count } = usePromptEstimate(usage, "read", [
        { kind: "file", text: "note ".repeat(120) },
        { kind: "image" },
      ], "minimal", true);
      return <><ContextRing count={count} />
        <StatusButton lines={statusLines({ ...snapshot, usage: { used: 240, window: 8192, percent: 3 }, nextPrompt: count })} />
      </>;
    }
    act(() => root.render(<WorkStatus />));
    act(() => host.querySelector<HTMLButtonElement>(".status-button")!.click());
    const menu = host.querySelector('[role="menu"]')!;
    expect(menu.textContent).toContain("Context 3%");
    const tip = host.querySelector(".context-ring")!.getAttribute("title")!;
    expect(tip).toContain("Images 1,500");
    expect(tip).toContain("Draft 210");
    expect(tip.includes("Draft, images and effort reserve are estimates.")).toBe(enabled);
    if (enabled) {
      expect(menu.textContent).toContain("Next prompt estimate");
      expect(menu.textContent).toContain(`${n(1950)} of ${n(8192)} tokens (history 240 + draft 210 + images ${n(1500)} + effort reserve 0)`);
      expect(tip).toContain("Context: 1,950 of 8,192 tokens");
    } else {
      expect(menu.textContent).not.toContain("Next prompt estimate");
    }
  });

  it.each([true, false])("shows the engine counters in the sidebar when enabled = %s", enabled => {
    switches.requests = enabled;
    const monitor = { state: "ok", lines: [], requests: { running: 2, queue: 4 } };
    renderStatus(statusLines({ ...snapshot, working: 5, monitor }));
    const trigger = host.querySelector<HTMLButtonElement>(".status-button")!;
    act(() => trigger.click());
    expect(host.querySelector('[role="menu"]')!.textContent).toContain("5 working");
    const counts = Array.from(host.querySelectorAll(".status-line")).find(line => line.textContent === "2 active, 4 queued");
    expect(counts?.classList.contains("warn") ?? false).toBe(enabled);
    const idle = { ...monitor, requests: { running: 0, queue: 0 } };
    expect(statusLines({ ...snapshot, monitor: idle }).map(line => line.key)).toEqual(["node"]);
  });

  it.each([true, false])("separates resident sessions and active requests in Admin when enabled = %s", async enabled => {
    switches.requests = enabled;
    const preview = mockPrimary();
    const transport = {
      ...preview,
      read: async (_node: string, action: string) => action === "status"
        ? { port: 4200, health: "ok", sessions: 7, running: 2, queue: 4 }
        : { events: [] },
    };
    const session: Session = { reachable: true, accounts: true, local: true, signedIn: true, user: "sample", role: "admin", apiKey: false };
    await act(async () => root.render(<ServerPage node={transport.nodes[0]} session={session} transport={transport} openJob={() => {}} />));
    const values = Object.fromEntries(Array.from(host.querySelectorAll("dt"), dt => [dt.textContent, dt.nextElementSibling?.textContent]));
    expect(values["Queue depth"]).toBe("4");
    if (enabled) {
      expect(values["Resident sessions"]).toBe("7");
      expect(values["Active requests"]).toBe("2");
    } else {
      expect(values["Sessions in use"]).toBe("7");
      expect(values["Active requests"]).toBeUndefined();
    }
  });
});
