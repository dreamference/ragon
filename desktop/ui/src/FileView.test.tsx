// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { FileView, LINE_HEIGHT } from "./FileView";
import { LARGEST_SHOWN } from "./files";
import type { RpcClient } from "./rpc";

vi.mock("./bridge", () => ({
  fileSize: vi.fn(),
  openInEditor: vi.fn(),
  fileEditable: vi.fn(),
  saveFileEdit: vi.fn(),
  git: { available: vi.fn() },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type ViewProps = Parameters<typeof FileView>[0];
type Request = (method: string, params?: unknown) => Promise<{ dataBase64: string }>;

const PATH = "/work/project/src/sample.txt";

let host: HTMLDivElement;
let root: Root;
let request: ReturnType<typeof vi.fn<Request>>;

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(bridge.fileSize).mockResolvedValue(null);
  vi.mocked(bridge.git.available).mockReturnValue(true);
  vi.mocked(bridge.fileEditable).mockResolvedValue(false); // editing is opt-in
  request = vi.fn<Request>().mockResolvedValue({ dataBase64: btoa("alpha\nbeta\ngamma") });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

async function renderView(overrides: Partial<ViewProps> = {}): Promise<ViewProps> {
  const props: ViewProps = {
    path: PATH,
    line: null,
    root: "/work/project",
    client: { request } as unknown as RpcClient,
    listen: vi.fn(() => vi.fn()),
    editor: null,
    onMention: vi.fn(),
    notice: vi.fn(),
    ...overrides,
  };
  await act(async () => root.render(<FileView {...props} />));
  return props;
}

const buttonByText = (label: string) => Array.from(host.querySelectorAll("button")).find((button) => button.textContent?.trim() === label);

/** Types `text` into the file's editor as a keyboard does: the controlled area hears of the change. */
async function typeInto(text: string): Promise<void> {
  const area = () => host.querySelector<HTMLTextAreaElement>("textarea.file-edit");
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
  await act(async () => {
    setter?.call(area(), text);
    area()?.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

describe("FileView", () => {
  it("offers Edit only when the host says the file is editable, and saves what was read", async () => {
    await renderView();
    expect(buttonByText("Edit")).toBeUndefined();
    act(() => root.unmount());
    root = createRoot(host);

    vi.mocked(bridge.fileEditable).mockResolvedValue(true);
    vi.mocked(bridge.saveFileEdit).mockResolvedValue({ saved: true });
    await renderView();
    await act(async () => buttonByText("Edit")!.click());
    await act(async () => buttonByText("Save")!.click());
    expect(bridge.saveFileEdit).toHaveBeenCalledWith(PATH, btoa("alpha\nbeta\ngamma"), "alpha\nbeta\ngamma");
  });

  it("closes the editor without saving when Cancel edit is pressed, with the file as it was read", async () => {
    vi.mocked(bridge.fileEditable).mockResolvedValue(true);
    await renderView();
    await act(async () => buttonByText("Edit")!.click());
    await typeInto("typed, not saved");
    expect(host.querySelector<HTMLTextAreaElement>(".file-edit")?.value).toBe("typed, not saved");
    await act(async () => buttonByText("Cancel edit")!.click());
    expect(host.querySelector(".file-edit")).toBeNull();
    expect(host.querySelector(".code-view")).not.toBeNull();
    expect(host.querySelector("code")?.textContent).toBe("alpha\nbeta\ngamma");
    expect(host.textContent).not.toContain("typed, not saved");
    expect(buttonByText("Cancel edit")).toBeUndefined();
    expect(buttonByText("Save")).toBeUndefined();
    expect(buttonByText("Edit")).toBeDefined();
    expect(host.querySelector<HTMLButtonElement>("button[aria-label='Reload the file']")?.disabled).toBe(false);
    expect(bridge.saveFileEdit).not.toHaveBeenCalled();
  });

  it("forgets a save conflict along with the edit, so the next edit starts over from the file as read", async () => {
    vi.mocked(bridge.fileEditable).mockResolvedValue(true);
    vi.mocked(bridge.saveFileEdit).mockResolvedValue({ saved: false, current: btoa("alpha\nbeta\ngamma\n") });
    const question = () => host.querySelector('[role="group"][aria-label="File changed on disk"]');
    await renderView();
    await act(async () => buttonByText("Edit")!.click());
    await typeInto("changed here");
    await act(async () => buttonByText("Save")!.click());
    expect(question()).not.toBeNull();
    expect(buttonByText("Save")!.disabled).toBe(true);
    await act(async () => buttonByText("Cancel edit")!.click());
    expect(question()).toBeNull();
    expect(host.querySelector(".file-edit")).toBeNull();
    expect(host.textContent).not.toContain("changed here");
    await act(async () => buttonByText("Edit")!.click());
    expect(host.querySelector<HTMLTextAreaElement>(".file-edit")?.value).toBe("alpha\nbeta\ngamma");
    expect(question()).toBeNull();
    expect(buttonByText("Save")!.disabled).toBe(false);
    expect(bridge.saveFileEdit).toHaveBeenCalledTimes(1);
  });

  it("holds Cancel edit back while a save is in flight, and lets it go once the save is done", async () => {
    vi.mocked(bridge.fileEditable).mockResolvedValue(true);
    let finish: (answer: { saved: true } | { saved: false; current: string }) => void = () => {};
    vi.mocked(bridge.saveFileEdit).mockImplementation(() => new Promise<{ saved: true } | { saved: false; current: string }>((resolve) => { finish = resolve; }));
    await renderView();
    await act(async () => buttonByText("Edit")!.click());
    await act(async () => buttonByText("Save")!.click());
    expect(bridge.saveFileEdit).toHaveBeenCalledTimes(1);
    expect(buttonByText("Cancel edit")!.disabled).toBe(true);
    await act(async () => buttonByText("Cancel edit")!.click());
    expect(host.querySelector(".file-edit")).not.toBeNull();
    await act(async () => finish({ saved: true }));
    expect(host.querySelector(".file-edit")).toBeNull();
    expect(buttonByText("Cancel edit")).toBeUndefined();
    expect(buttonByText("Edit")).toBeDefined();
  });

  it("shows a loading note while reading", async () => {
    request.mockImplementation((method) => (method === "fs/readFile" ? new Promise(() => {}) : Promise.resolve({ dataBase64: "" })));
    await renderView();
    expect(host.textContent).toContain("Reading…");
  });

  it("shows the lines, the relative path and the metadata, and follows the file", async () => {
    await renderView();
    expect(host.querySelector(".file-path")?.textContent).toBe("src/sample.txt");
    expect(host.querySelectorAll(".code-gutter span")).toHaveLength(3);
    expect(host.querySelector(".file-meta")?.textContent).toContain("3 lines");
    expect(host.querySelector("code")?.textContent).toContain("beta");
    expect(request).toHaveBeenCalledWith("fs/readFile", { path: PATH });
    expect(request).toHaveBeenCalledWith("fs/watch", expect.objectContaining({ path: PATH }));
    await act(async () => host.querySelector<HTMLButtonElement>("button[aria-label='Reload the file']")?.click());
    expect(request.mock.calls.filter(([method]) => method === "fs/readFile")).toHaveLength(2);
  });

  it("shows the error message when the read fails", async () => {
    request.mockImplementation((method) => (method === "fs/readFile" ? Promise.reject(new Error("no such file")) : Promise.resolve({ dataBase64: "" })));
    await renderView();
    expect(host.querySelector(".notice")?.textContent).toBe("no such file");
  });

  it.fails("#5834 shows UTF-16 in Source without offering UTF-8 editing", async () => {
    request.mockResolvedValue({ dataBase64: btoa("\xff\xfeh\0\xe9\0") });
    vi.mocked(bridge.fileEditable).mockResolvedValue(true);
    await renderView();
    expect(host.querySelector("code")?.textContent).toBe("hé");
    expect(buttonByText("Edit")).toBeUndefined();
  });

  it("explains a binary file instead of showing it", async () => {
    request.mockResolvedValue({ dataBase64: btoa("ab\u0000cd") });
    await renderView();
    expect(host.textContent).toContain("A binary file");
    expect(host.querySelector(".code-view")).toBeNull();
  });

  it("offers to show a large file anyway and reads it after the click", async () => {
    vi.mocked(bridge.fileSize).mockResolvedValue(LARGEST_SHOWN + 1);
    await renderView();
    expect(host.textContent).toContain("too large to show here");
    expect(request).not.toHaveBeenCalledWith("fs/readFile", expect.anything());
    await act(async () => buttonByText("Show it anyway")?.click());
    expect(request).toHaveBeenCalledWith("fs/readFile", { path: PATH });
    expect(host.querySelector(".code-view")).not.toBeNull();
  });

  it("marks the asked-for line, clamping one past the end, and mentions it with the line", async () => {
    const props = await renderView({ line: 500 });
    expect(host.querySelector(".code-gutter .marked")?.textContent).toBe("3");
    expect((host.querySelector(".line-mark") as HTMLElement).style.top).toBe(`${2 * LINE_HEIGHT}px`);
    await act(async () => buttonByText("Mention")?.click());
    expect(props.onMention).toHaveBeenCalledWith(`${PATH}:3`);
  });

  it("toggles the mark by clicking a line number and mentions the bare path when unmarked", async () => {
    const props = await renderView();
    const numbers = () => Array.from(host.querySelectorAll<HTMLElement>(".code-gutter span"));
    await act(async () => numbers()[1]?.click());
    expect(host.querySelector(".code-gutter .marked")?.textContent).toBe("2");
    await act(async () => numbers()[1]?.click());
    expect(host.querySelector(".marked")).toBeNull();
    await act(async () => buttonByText("Mention")?.click());
    expect(props.onMention).toHaveBeenCalledWith(PATH);
  });

  it("opens the editor on the marked line, reports a failure, and hides the button without a host", async () => {
    vi.mocked(bridge.openInEditor).mockRejectedValue(new Error("no editor"));
    const props = await renderView({ line: 2, editor: "ed" });
    await act(async () => buttonByText("Open in editor")?.click());
    expect(bridge.openInEditor).toHaveBeenCalledWith("/work/project", "src/sample.txt", 2, "ed");
    expect(props.notice).toHaveBeenCalledWith(expect.any(Error));
    vi.mocked(bridge.git.available).mockReturnValue(false);
    await renderView({ line: 2 });
    expect(buttonByText("Open in editor")).toBeUndefined();
  });
});
