// @vitest-environment happy-dom
// Unit tests for NightArchive search debouncing, empty/error states, path/date helpers, and run/report expansion.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as bridge from "./bridge";
import { NightArchive } from "./NightArchive";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type ArchiveResult = Awaited<ReturnType<typeof bridge.night.archive>>;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.useFakeTimers();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

async function flush(ms = 0): Promise<void> {
  await act(async () => { vi.advanceTimersByTime(ms); await Promise.resolve(); });
}

function buttonByText(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === label);
  if (!found) throw new Error(`Button not found: ${label}`);
  return found;
}

function setSearch(value: string): void {
  const input = host.querySelector<HTMLInputElement>('input[aria-label="Search the archive"]');
  if (!input) throw new Error("Search input not found");
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  act(() => {
    setter ? setter.call(input, value) : (input.value = value);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
    input.dispatchEvent(new window.Event("change", { bubbles: true }));
  });
}

describe("NightArchive", () => {
  it("renders initial blank state, empty states, 250ms trimmed query debounce, and error fallback", async () => {
    let resolveFirst!: (value: ArchiveResult) => void;
    const archiveSpy = vi.spyOn(bridge.night, "archive").mockImplementationOnce(
      () => new Promise<ArchiveResult>((resolve) => { resolveFirst = resolve; }),
    );
    const notice = vi.fn<(error: unknown) => void>();
    act(() => root.render(<NightArchive notice={notice} />));
    await flush(0);
    expect(archiveSpy).not.toHaveBeenCalled();
    expect(host.querySelector("input")).toBeNull();
    act(() => buttonByText("Archive").click());
    expect(host.querySelector("section.night-archive h3")?.textContent).toBe("Archive");
    expect(host.querySelector(".empty")).toBeNull();
    expect(host.querySelector("table.shortcut-table")).toBeNull();

    await flush(0);
    expect(archiveSpy).toHaveBeenCalledWith("");
    await act(async () => { resolveFirst({ tasks: [], reports: [] }); });
    expect(host.querySelector(".empty")?.textContent).toBe("The archive is empty.");

    archiveSpy.mockResolvedValueOnce({ tasks: [], reports: [] });
    setSearch("  cache  ");
    await flush(249);
    expect(archiveSpy).toHaveBeenCalledTimes(1);
    await flush(1);
    expect(archiveSpy).toHaveBeenLastCalledWith("cache");
    expect(host.querySelector(".empty")?.textContent).toBe("Nothing in the archive holds these words.");

    const boom = new Error("archive offline");
    archiveSpy.mockRejectedValueOnce(boom);
    setSearch("retry");
    await flush(250);
    expect(notice).toHaveBeenCalledWith(boom);
  });

  it("formats POSIX/Windows/empty repo folders, first-line tasks, optional dates, and toggles run details", async () => {
    const tasks: bridge.NightTask[] = [
      { id: "t1", repo: "/srv/repos/core-app/", task: "Fix cache race\nExtra notes", status: "done", branch: "night/t1", test: null, on: null, at: "2026-03-14T04:20:00Z", result: null },
      { id: "t2", repo: "C:\\work\\widget-kit", task: "Clean lints", status: "failed", branch: "night/t2", test: null, on: null, at: null, result: null },
      { id: "t3", repo: "", task: "Root check", status: "queued", branch: "night/t3", test: null, on: null, at: null, result: null },
    ];
    vi.spyOn(bridge.night, "archive").mockResolvedValue({ tasks, reports: [] });
    const detailsSpy = vi.spyOn(bridge.night, "details").mockResolvedValue({ result: "Done.", diff: null, transcript: null, session: "thr-9" });
    const onOpenThread = vi.fn<(threadId: string) => void>();
    act(() => root.render(<NightArchive notice={vi.fn()} onOpenThread={onOpenThread} />));
    act(() => buttonByText("Archive").click());
    await flush(0);

    const rows = Array.from(host.querySelectorAll("tr.night-run.archived"));
    expect(rows.map((r) => r.querySelector(".planned-note")?.textContent)).toEqual(["core-app · night/t1 · 2026-03-14", "widget-kit · night/t2", " · night/t3"]);
    expect(rows[0].querySelector(".night-status.done")?.textContent).toBe("done");

    await act(async () => { buttonByText("Fix cache race").click(); });
    expect(detailsSpy).toHaveBeenCalledWith("t1", true);
    expect(buttonByText("Fix cache race").getAttribute("aria-expanded")).toBe("true");
    act(() => buttonByText("Open as a chat").click());
    expect(onOpenThread).toHaveBeenCalledWith("thr-9");
    act(() => buttonByText("Fix cache race").click());
    expect(host.querySelector("tr.night-details")).toBeNull();
  });

  it("expands archived reports, renders markdown, collapses on re-click, and forwards report errors", async () => {
    vi.spyOn(bridge.night, "archive").mockResolvedValue({ tasks: [], reports: [{ name: "2026-04-01.md", lines: ["2 runs", "All green"] }] });
    let resolveReport!: (text: string) => void;
    const reportSpy = vi.spyOn(bridge.night, "report").mockImplementationOnce(() => new Promise<string>((r) => { resolveReport = r; }));
    const notice = vi.fn<(error: unknown) => void>();
    act(() => root.render(<NightArchive notice={notice} />));
    act(() => buttonByText("Archive").click());
    await flush(0);

    expect(host.querySelector("tr.night-archived-report .planned-note")?.textContent).toBe("2 runs … All green");
    act(() => buttonByText("The report of 2026-04-01").click());
    expect(reportSpy).toHaveBeenCalledWith("2026-04-01.md", true);
    expect(host.querySelector("tr.night-details .empty")?.textContent).toBe("Reading the report…");
    await act(async () => { resolveReport("## Digest\n\nChecks passed."); });
    expect(host.querySelector(".markdown.night-report h2")?.textContent).toBe("Digest");
    act(() => buttonByText("The report of 2026-04-01").click());
    expect(host.querySelector("tr.night-details")).toBeNull();

    const fail = new Error("missing report");
    reportSpy.mockRejectedValueOnce(fail);
    await act(async () => { buttonByText("The report of 2026-04-01").click(); });
    expect(notice).toHaveBeenCalledWith(fail);
  });
});
