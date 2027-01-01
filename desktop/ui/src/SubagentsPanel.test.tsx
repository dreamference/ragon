// @vitest-environment happy-dom
// Unit tests for SubagentsPanel rendered states, label fallbacks, and action callbacks.
import { act, type ComponentProps } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SubagentsPanel } from "./SubagentsPanel";
import { agentMark } from "./agentmarks";
import type { Thread } from "./protocol/v2/Thread";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type PanelProps = ComponentProps<typeof SubagentsPanel>;

function makeAgent(id: string, overrides: Partial<Thread> = {}): Thread {
  return {
    id, environments: null, extra: null, sessionId: "session-1", forkedFromId: null,
    parentThreadId: "parent-1", preview: "", ephemeral: false, section: null,
    sectionEnteredAt: null, projectId: null, historyMode: "paginated", modelProvider: "ragon",
    model: null, reasoningEffort: null, createdAt: 1_700_000_000, updatedAt: 1_700_000_000,
    recencyAt: null, status: { type: "idle" }, path: null, cwd: "/workspace/app",
    cliVersion: "0.9.11", originator: null, source: "appServer", canAcceptDirectInput: null,
    threadSource: null, agentNickname: null, agentRole: null, gitInfo: null, name: null,
    daybreakEnabled: null, turns: [], ...overrides,
  };
}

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

function renderPanel(overrides: Partial<PanelProps> = {}): PanelProps {
  const props: PanelProps = {
    agents: [], working: () => false,
    onOpen: vi.fn<(id: string) => void>(),
    onStop: vi.fn<(id: string) => void>(),
    onClose: vi.fn<() => void>(),
    ...overrides,
  };
  act(() => root.render(<SubagentsPanel {...props} />));
  return props;
}

describe("SubagentsPanel", () => {
  it("renders nothing when the agents list is empty", () => {
    renderPanel({ agents: [] });
    expect(host.innerHTML).toBe("");
  });

  it("renders working counts, status icons, agent marks, roles, and name fallback priority", () => {
    const agents = [
      makeAgent("sub-1", { agentNickname: "scout", name: "Title", preview: "Prompt", agentRole: "explorer" }),
      makeAgent("sub-2", { agentNickname: "", name: "Named thread", preview: "Prompt", agentRole: null }),
      makeAgent("sub-3", { preview: "Inspect schema" }),
      makeAgent("sub-4", {}),
    ];
    renderPanel({ agents, working: (id) => id === "sub-1" || id === "sub-3" });

    expect(host.querySelector('.subagents[aria-label="Subagents"]')).not.toBeNull();
    expect(host.querySelector("header .planned-note")?.textContent).toBe("2 of 4 working");
    expect(host.querySelector("header button.danger")?.textContent).toBe("Stop all");

    const rows = Array.from(host.querySelectorAll<HTMLDivElement>(".subagent"));
    expect(rows).toHaveLength(4);
    expect(rows.map((r) => r.querySelector(".subagent-name")?.textContent)).toEqual([
      "scout", "Named thread", "Inspect schema", "subagent",
    ]);
    expect(rows.map((r) => r.querySelector(".agent-mark")?.textContent)).toEqual(
      agents.map((a) => agentMark(a.id).glyph),
    );
    // One mark per row (#2217 V076): the subagent's own coloured mark, which also says whether it works.
    expect(rows.every((r) => r.querySelectorAll(".agent-mark").length === 1)).toBe(true);
    expect(rows.every((r) => r.querySelector(".subagent-state, .running, svg.icon-check") === null)).toBe(true);
    expect(rows.map((r) => r.querySelector(".agent-mark")?.classList.contains("working"))).toEqual([true, false, true, false]);
    expect(rows.map((r) => r.querySelector('.agent-mark[role="img"]')?.getAttribute("aria-label"))).toEqual(["working", "idle", "working", "idle"]);
    expect(rows[0]?.querySelector(".planned-note")?.textContent).toBe("explorer");
    expect(rows[1]?.querySelector(".planned-note")).toBeNull();
    expect(rows[1]?.querySelector("button.danger")).toBeNull();
  });

  it("hides Stop all and per-row Stop controls when no subagents are working", () => {
    renderPanel({ agents: [makeAgent("sub-1", { agentNickname: "helper" })], working: () => false });
    expect(host.querySelector("header .planned-note")?.textContent).toBe("0 of 1 working");
    expect(host.querySelector("button.danger")).toBeNull();
    expect(host.querySelector("header svg.icon-x")).not.toBeNull();
  });

  it("invokes onOpen, onStop, Stop all for busy agents only, and onClose callbacks", () => {
    const agents = [makeAgent("sub-a"), makeAgent("sub-b"), makeAgent("sub-c")];
    const props = renderPanel({ agents, working: (id) => id !== "sub-b" });
    const rows = Array.from(host.querySelectorAll<HTMLDivElement>(".subagent"));

    act(() => rows[1]?.querySelector<HTMLButtonElement>("button.link-button")?.click());
    expect(props.onOpen).toHaveBeenCalledTimes(1);
    expect(props.onOpen).toHaveBeenCalledWith("sub-b");

    act(() => rows[0]?.querySelector<HTMLButtonElement>("button.danger")?.click());
    expect(props.onStop).toHaveBeenCalledTimes(1);
    expect(props.onStop).toHaveBeenCalledWith("sub-a");

    act(() => host.querySelector<HTMLButtonElement>("header button.danger")?.click());
    expect(props.onStop).toHaveBeenCalledTimes(3);
    expect(props.onStop).toHaveBeenNthCalledWith(2, "sub-a");
    expect(props.onStop).toHaveBeenNthCalledWith(3, "sub-c");

    act(() => host.querySelector<HTMLButtonElement>('button[aria-label="Hide the subagents"]')?.click());
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });
});
