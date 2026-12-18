// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { NightRunDetails } from "./NightRunDetails";

type Details = Awaited<ReturnType<typeof bridge.night.details>>;

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const baseEntry: bridge.NightTask = {
  id: "run-101",
  repo: "/workspace/repos/sample-service/",
  task: "Tighten parser checks",
  status: "done",
  branch: "night/run-101",
  test: "npm test",
  on: null,
  at: "2026-05-01T02:00:00Z",
  result: null,
};

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

const button = (label: string): HTMLButtonElement => {
  const match = Array.from(host.querySelectorAll("button")).find((el) => el.textContent?.trim() === label);
  if (!match) throw new Error(`Missing button: ${label}`);
  return match;
};

describe("NightRunDetails", () => {
  it("loads queue details, renders markdown/diff/transcript tabs, and opens session chat", async () => {
    let resolveDetails!: (value: Details) => void;
    const spy = vi.spyOn(bridge.night, "details").mockImplementation(
      () => new Promise<Details>((resolve) => { resolveDetails = resolve; }),
    );
    const notice = vi.fn<(error: unknown) => void>();
    const onOpenThread = vi.fn<(threadId: string) => void>();

    act(() => root.render(<NightRunDetails entry={baseEntry} notice={notice} onOpenThread={onOpenThread} />));

    expect(spy).toHaveBeenCalledWith("run-101", false);
    expect(host.querySelector(".empty")?.textContent).toBe("Reading the run…");
    expect(host.querySelector(".planned-note")?.textContent).toContain(
      "Not merged: the changes are on night/run-101. ragon night apply run-101 in sample-service",
    );
    expect(host.textContent).not.toContain("Open as a chat");

    await act(async () => {
      resolveDetails({
        result: "**Verified** output",
        diff: ["--- a/mod.ts", "+++ b/mod.ts", "@@ -1,2 +1,2 @@", "-oldLine", "+newLine", " context"].join("\n"),
        transcript: "step 1: ok",
        session: "thread-42",
      });
    });

    expect(button("Result").getAttribute("aria-pressed")).toBe("true");
    expect(host.querySelector(".markdown strong")?.textContent).toBe("Verified");
    act(() => button("Open as a chat").click());
    expect(onOpenThread).toHaveBeenCalledWith("thread-42");

    act(() => button("Changes").click());
    expect(button("Changes").className).toBe("selected");
    expect(Array.from(host.querySelectorAll("pre.night-diff > span")).map((s) => s.className)).toEqual([
      "", "", "hunk", "del", "add", "",
    ]);
    act(() => button("Transcript").click());
    expect(host.querySelector("pre.night-transcript")?.textContent).toBe("step 1: ok");
    expect(notice).not.toHaveBeenCalled();
  });

  it("reads archived runs with Windows repo paths, hides chat without callback, and shows empty states", async () => {
    const spy = vi.spyOn(bridge.night, "details").mockResolvedValue(
      { result: null, diff: null, transcript: null, session: "thread-99" },
    );
    const entry: bridge.NightTask = { ...baseEntry, id: "run-202", repo: "C:\\builds\\widget-kit\\" };

    await act(async () => root.render(<NightRunDetails entry={entry} archived notice={vi.fn()} />));

    expect(spy).toHaveBeenCalledWith("run-202", true);
    expect(host.querySelector(".planned-note")?.textContent).toBe(
      "Archived: the run's branch stays, night/run-101 in widget-kit.",
    );
    expect(host.textContent).not.toContain("Open as a chat");
    expect(host.querySelector(".empty")?.textContent).toBe("The run left no message.");

    act(() => button("Changes").click());
    expect(host.querySelector(".empty")?.textContent).toBe("No changes.");

    act(() => button("Transcript").click());
    expect(host.querySelector(".empty")?.textContent).toBe("No transcript was kept.");
  });

  it("omits banner for non-done runs, handles empty repo folder, forwards errors, and drops stale resolves", async () => {
    const boom = new Error("bridge unavailable");
    const notice = vi.fn<(error: unknown) => void>();
    const spy = vi.spyOn(bridge.night, "details").mockRejectedValue(boom);

    await act(async () => root.render(<NightRunDetails entry={{ ...baseEntry, status: "failed" }} notice={notice} />));
    expect(host.querySelector(".planned-note")).toBeNull();
    expect(notice).toHaveBeenCalledWith(boom);

    await act(async () => root.render(<NightRunDetails entry={{ ...baseEntry, repo: "" }} notice={notice} />));
    expect(host.querySelector(".planned-note")?.textContent).toContain("ragon night apply run-101 in  brings");

    let stale!: (value: Details) => void;
    spy.mockReset().mockImplementationOnce(() => new Promise<Details>((r) => { stale = r; })).mockImplementationOnce(() => new Promise<Details>(() => {}));
    act(() => root.render(<NightRunDetails entry={{ ...baseEntry, id: "run-303" }} notice={notice} />));
    act(() => root.render(<NightRunDetails entry={{ ...baseEntry, id: "run-304" }} notice={notice} />));
    await act(async () => stale({ result: "stale-body", diff: null, transcript: null, session: null }));
    expect(host.textContent).not.toContain("stale-body");
  });
});
