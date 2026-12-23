// @vitest-environment happy-dom
// Unit tests for NightCards: rendered states, the note, polling, Apply and Open the result.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { NightTask } from "./bridge";

const list = vi.fn();
const note = vi.fn();
const apply = vi.fn();
vi.mock("./bridge", () => ({ night: { list: (): unknown => list(), note: (id: string): unknown => note(id), apply: (cwd: string, id: string): unknown => apply(cwd, id) } }));

import { NightCards } from "./NightCards";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.useFakeTimers();
  list.mockReset(); note.mockReset(); apply.mockReset();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => { act(() => root.unmount()); host.remove(); vi.useRealTimers(); });

function task(id: string, status: string, extra: Partial<NightTask> = {}): NightTask {
  return { id, repo: "/work/demo", task: `Fix the widget\nmore context`, status, branch: null, test: null, on: null, at: null, result: null, ...extra };
}

async function show(ids: string[], cwd: string | null, props: { notice?: (e: unknown) => void; onOpenResult?: (id: string) => void } = {}) {
  await act(async () => {
    root.render(<NightCards ids={ids} cwd={cwd} notice={props.notice ?? vi.fn()} onOpenResult={props.onOpenResult ?? vi.fn()} />);
  });
}

function button(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((b) => b.textContent === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
}

describe("NightCards", () => {
  it("renders nothing without ids and skips the list call", async () => {
    await show([], null);
    expect(host.innerHTML).toBe("");
    expect(list).not.toHaveBeenCalled();
  });

  it("shows a queued card for an id the list does not have, without buttons", async () => {
    list.mockResolvedValue({ tasks: [], reports: [] });
    await show(["n1"], "/work/demo");
    const card = host.querySelector("section.night-card");
    expect(card?.className).toContain("waiting");
    expect(card?.textContent).toContain("Queued for tonight");
    expect(host.querySelector("button")).toBeNull();
  });

  it("shows an ended card with attempts, branch, note and the retry command", async () => {
    list.mockResolvedValue({ tasks: [task("n1", "done", { result: { branch: "night/n1", attempts: 2 } })], reports: [] });
    note.mockResolvedValue({ report: "2030-01-02.md", text: "### n1 — done\n- Changes: widget fixed\n- Task: Fix" });
    await show(["n1"], "/work/demo");
    const text = host.textContent ?? "";
    expect(host.querySelector("section")?.className).toContain("ended");
    expect(text).toContain("Fix the widget");
    expect(text).toContain("2 attempts");
    expect(host.querySelector("code")?.textContent).toBe("night/n1");
    expect(host.querySelector(".night-card-summary")?.textContent).toBe("Changes: widget fixed");
    expect(text).toContain("From the night's report, 2030-01-02");
    expect(text).toContain("/night retry n1");
    expect(text).toContain("/night apply n1 --attempt 1");
  });

  it("Apply runs in the thread folder, shows the answer and reloads; failures go to notice", async () => {
    list.mockResolvedValue({ tasks: [task("n1", "done", { result: { branch: "night/n1" } })], reports: [] });
    note.mockResolvedValue(null);
    apply.mockResolvedValueOnce("applied cleanly");
    await show(["n1"], "/work/demo");
    await act(async () => { button("Apply").click(); });
    expect(apply).toHaveBeenCalledWith("/work/demo", "n1");
    expect(host.querySelector(".night-card-said")?.textContent).toBe("applied cleanly");
    expect(list).toHaveBeenCalledTimes(2);
    const failure = new Error("conflict");
    apply.mockRejectedValueOnce(failure);
    const notice = vi.fn();
    await show(["n1"], "/work/demo", { notice });
    await act(async () => { button("Apply").click(); });
    expect(notice).toHaveBeenCalledWith(failure);
  });

  it("disables Apply without a folder and Open the result reports the id", async () => {
    list.mockResolvedValue({ tasks: [task("n1", "done", { result: { branch: "night/n1" } })], reports: [] });
    note.mockResolvedValue(null);
    const onOpenResult = vi.fn();
    await show(["n1"], null, { onOpenResult });
    expect(button("Apply").disabled).toBe(true);
    await act(async () => { button("Open the result").click(); });
    expect(onOpenResult).toHaveBeenCalledWith("n1");
  });

  it("offers no Apply for a task without a branch", async () => {
    list.mockResolvedValue({ tasks: [task("n1", "no-change")], reports: [] });
    note.mockResolvedValue(null);
    await show(["n1"], "/work/demo");
    expect(host.textContent).toContain("Done, with nothing to change");
    expect(Array.from(host.querySelectorAll("button")).map((b) => b.textContent)).toEqual(["Open the result"]);
  });

  it("polls every minute while a task is in flight", async () => {
    list.mockResolvedValue({ tasks: [task("n1", "running")], reports: [] });
    await show(["n1"], "/work/demo");
    expect(list).toHaveBeenCalledTimes(1);
    await act(async () => { vi.advanceTimersByTime(60_000); });
    expect(list).toHaveBeenCalledTimes(2);
  });
});
