// @vitest-environment happy-dom
// Unit tests for FileSearch rendered states, debounced search filtering, and keyboard/pointer callbacks.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { FileSearch } from "./FileSearch";
import type { FuzzyFileSearchResult } from "./protocol/FuzzyFileSearchResult";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type FileSearchProps = Parameters<typeof FileSearch>[0];

function makeMatch(path: string, overrides: Partial<FuzzyFileSearchResult> = {}): FuzzyFileSearchResult {
  const parts = path.split("/");
  return { root: "/workspace", path, match_type: "file", file_name: parts[parts.length - 1] ?? path, score: 100, indices: null, ...overrides };
}

let host: HTMLDivElement;
let root: Root;
let seq = 0;

beforeEach(() => {
  vi.useFakeTimers();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

function renderSearch(overrides: Partial<FileSearchProps> = {}) {
  const props: FileSearchProps = {
    root: "/workspace",
    search: vi.fn<(query: string) => Promise<FuzzyFileSearchResult[]>>().mockResolvedValue([]),
    front: null,
    onOpen: vi.fn<(path: string, line: number | null) => void>(),
    onClose: vi.fn<() => void>(),
    ...overrides,
  };
  act(() => root.render(<FileSearch key={++seq} {...props} />));
  return props;
}

function setInput(value: string) {
  const input = host.querySelector<HTMLInputElement>('input[aria-label="File name"]')!;
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  act(() => {
    if (setter) setter.call(input, value);
    else input.value = value;
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
}

function pressKey(key: string): KeyboardEvent {
  const input = host.querySelector<HTMLInputElement>('input[aria-label="File name"]')!;
  const event = new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  act(() => { input.dispatchEvent(event); });
  return event;
}

describe("FileSearch", () => {
  it("renders placeholders by front state, ignores :line without front, and handles Escape and backdrop clicks", () => {
    const bare = renderSearch({ front: null, initial: ":20" });
    expect(host.querySelector('input[aria-label="File name"]')?.getAttribute("placeholder")).toBe("A file's name, or name:line");
    expect(host.querySelector('[role="listbox"]')?.children).toHaveLength(0);
    pressKey("Enter");
    expect(bare.onOpen).not.toHaveBeenCalled();
    expect(bare.search).not.toHaveBeenCalled();

    const props = renderSearch({ front: "/workspace/src/main.ts", initial: "notes" });
    const input = host.querySelector<HTMLInputElement>('input[aria-label="File name"]')!;
    expect(input.placeholder).toBe("A file's name, name:line, or :line in this file");
    expect(input.value).toBe("notes");
    act(() => { host.querySelector<HTMLElement>('[role="dialog"]')!.click(); });
    expect(props.onClose).not.toHaveBeenCalled();
    act(() => { host.querySelector<HTMLElement>(".dialog-backdrop")!.click(); });
    expect(props.onClose).toHaveBeenCalledTimes(1);
    expect(pressKey("Escape").defaultPrevented).toBe(true);
    expect(props.onClose).toHaveBeenCalledTimes(2);
  });

  it("debounces queries, excludes directories, caps results at 50, and shows empty state on failure", async () => {
    const batch = [makeMatch("docs", { match_type: "directory" }), ...Array.from({ length: 55 }, (_, i) => makeMatch(`src/mod-${i}.ts`))];
    const search = vi.fn<(query: string) => Promise<FuzzyFileSearchResult[]>>().mockResolvedValueOnce(batch).mockRejectedValueOnce(new Error("err"));
    renderSearch({ search });
    setInput("mo");
    await act(async () => { await vi.advanceTimersByTimeAsync(40); });
    setInput("mod");
    await act(async () => { await vi.advanceTimersByTimeAsync(80); });
    expect(search).toHaveBeenCalledTimes(1);
    expect(search).toHaveBeenCalledWith("mod");
    const options = host.querySelectorAll('[role="option"]');
    expect(options).toHaveLength(50);
    expect(options[0]?.querySelector(".command-label")?.textContent).toBe("mod-0.ts");
    expect(options[0]?.querySelector(".command-detail")?.textContent).toBe("src/mod-0.ts");
    setInput("fail");
    await act(async () => { await vi.advanceTimersByTimeAsync(80); });
    expect(host.querySelector(".empty.small")?.textContent).toBe("No file matches.");
    setInput("");
    expect(host.querySelector(".empty.small")).toBeNull();
  });

  it("navigates via arrows and hover, resolves root fallback, and opens on Enter or mousedown including :line", async () => {
    const search = vi.fn<(query: string) => Promise<FuzzyFileSearchResult[]>>().mockResolvedValue([makeMatch("src/alpha.ts"), makeMatch("src/beta.ts", { root: "" })]);
    const props = renderSearch({ root: "/fallback", front: "/fallback/open.ts", search, initial: ":34" });
    const jump = host.querySelector<HTMLElement>('[role="option"].selected')!;
    expect(jump.textContent).toBe("Go to line 34");
    act(() => { jump.dispatchEvent(new window.MouseEvent("mousedown", { bubbles: true, cancelable: true })); });
    expect(props.onOpen).toHaveBeenCalledWith("/fallback/open.ts", 34);
    setInput("src:12");
    await act(async () => { await vi.advanceTimersByTimeAsync(80); });
    expect(search).toHaveBeenCalledWith("src");
    pressKey("ArrowDown");
    expect(host.querySelectorAll('[role="option"]')[1]?.getAttribute("aria-selected")).toBe("true");
    pressKey("ArrowDown");
    pressKey("ArrowUp");
    pressKey("Enter");
    expect(props.onOpen).toHaveBeenLastCalledWith("/fallback/src/beta.ts", 12);
    const first = host.querySelectorAll<HTMLElement>('[role="option"]')[0]!;
    act(() => { first.dispatchEvent(new window.MouseEvent("mouseover", { bubbles: true })); });
    expect(first.getAttribute("aria-selected")).toBe("true");
    act(() => { first.dispatchEvent(new window.MouseEvent("mousedown", { bubbles: true, cancelable: true })); });
    expect(props.onOpen).toHaveBeenLastCalledWith("/workspace/src/alpha.ts", 12);
  });
});
