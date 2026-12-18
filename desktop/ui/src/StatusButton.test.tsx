// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { StatusButton, statusLines, type StatusLine } from "./StatusButton";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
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
      { key: "context", label: "Context 89%", detail: `${(450).toLocaleString()} of ${(1000).toLocaleString()} tokens`, tone: "ok" },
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
