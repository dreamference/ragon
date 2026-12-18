// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { GoalRow, goalTime } from "./GoalRow";
import type { ThreadGoal } from "./protocol/v2/ThreadGoal";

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

function makeGoal(overrides: Partial<ThreadGoal> = {}): ThreadGoal {
  return {
    threadId: "thread-1", objective: "Finish verification suite", status: "active",
    tokenBudget: null, tokensUsed: 420, timeUsedSeconds: 125, createdAt: 1000, updatedAt: 1125,
    ...overrides,
  };
}

type RowProps = Parameters<typeof GoalRow>[0];

function renderRow(overrides: Partial<RowProps> = {}): RowProps {
  const props: RowProps = {
    goal: makeGoal(), editing: false, setEditing: vi.fn(),
    onSet: vi.fn(), onStatus: vi.fn(), onClear: vi.fn(), ...overrides,
  };
  act(() => root.render(<GoalRow {...props} />));
  return props;
}

function setInputValue(input: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  act(() => {
    if (setter) setter.call(input, value);
    else input.value = value;
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
    input.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
}

describe("goalTime", () => {
  it("formats seconds, minutes, and hours", () => {
    expect([goalTime(0), goalTime(59), goalTime(60), goalTime(3599), goalTime(3600), goalTime(5490)]).toEqual([
      "0s", "59s", "1m", "59m", "1h 0m", "1h 31m",
    ]);
  });
});

describe("GoalRow", () => {
  it("renders nothing when there is no goal and editing is false", () => {
    renderRow({ goal: null, editing: false });
    expect(host.innerHTML).toBe("");
  });

  it("renders each goal status, token budget summary, and action visibility", () => {
    const cases: Array<[ThreadGoal["status"], string, string[]]> = [
      ["active", "working on it", ["Pause", "Edit"]],
      ["paused", "paused", ["Resume", "Edit"]],
      ["blocked", "blocked", ["Resume", "Edit"]],
      ["usageLimited", "stopped at a usage limit", ["Edit"]],
      ["budgetLimited", "stopped at its token budget", ["Edit"]],
      ["complete", "complete", ["Edit"]],
    ];
    for (const [status, label, buttons] of cases) {
      renderRow({ goal: makeGoal({ status, tokenBudget: status === "active" ? 900 : null }) });
      expect(host.querySelector(`.goal-row.status-${status}`)).not.toBeNull();
      expect(host.querySelector(".goal-objective")?.getAttribute("title")).toBe("Finish verification suite");
      expect(host.querySelector(".goal-status")?.textContent).toBe(
        `${label} · ${status === "active" ? "420 of 900 tokens" : "420 tokens"} · 2m`,
      );
      expect(Array.from(host.querySelectorAll("button.link-button")).map((b) => b.textContent)).toEqual(buttons);
    }
  });

  it("fires Pause, Resume (paused and blocked), Edit, and Clear callbacks", () => {
    const active = renderRow({ goal: makeGoal({ status: "active" }) });
    act(() => host.querySelector<HTMLButtonElement>("button.link-button")?.click());
    expect(active.onStatus).toHaveBeenCalledWith("paused");
    const blocked = renderRow({ goal: makeGoal({ status: "blocked" }) });
    act(() => host.querySelector<HTMLButtonElement>("button.link-button")?.click());
    expect(blocked.onStatus).toHaveBeenCalledWith("active");
    const paused = renderRow({ goal: makeGoal({ status: "paused" }) });
    const buttons = Array.from(host.querySelectorAll<HTMLButtonElement>("button.link-button"));
    act(() => buttons[0]?.click());
    expect(paused.onStatus).toHaveBeenCalledWith("active");
    act(() => buttons[1]?.click());
    expect(paused.setEditing).toHaveBeenCalledWith(true);
    act(() => host.querySelector<HTMLButtonElement>('button[aria-label="Clear the goal"]')?.click());
    expect(paused.onClear).toHaveBeenCalledTimes(1);
  });

  it("validates, submits, cancels, and refreshes objective text in editing mode", () => {
    const props = renderRow({ goal: null, editing: true });
    const input = host.querySelector<HTMLInputElement>('input[aria-label="Goal objective"]')!;
    const [submit, cancel] = Array.from(host.querySelectorAll<HTMLButtonElement>("button"));
    expect(submit.disabled).toBe(true);
    setInputValue(input, "   ");
    act(() => { input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
    expect(props.onSet).not.toHaveBeenCalled();
    setInputValue(input, "  Ship clean tests  ");
    expect(submit.disabled).toBe(false);
    act(() => submit.click());
    act(() => { input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
    expect(props.onSet).toHaveBeenCalledTimes(2);
    expect(props.onSet).toHaveBeenLastCalledWith("Ship clean tests");
    act(() => { input.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    act(() => cancel.click());
    expect(props.setEditing).toHaveBeenCalledTimes(2);
    expect(props.setEditing).toHaveBeenLastCalledWith(false);
    renderRow({ goal: makeGoal({ objective: "Updated objective" }), editing: false });
    renderRow({ goal: makeGoal({ objective: "Updated objective" }), editing: true });
    expect(host.querySelector<HTMLInputElement>('input[aria-label="Goal objective"]')?.value).toBe("Updated objective");
  });
});
