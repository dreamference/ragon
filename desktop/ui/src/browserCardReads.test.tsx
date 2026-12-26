// @vitest-environment happy-dom
// A browser card reads its screenshot file once, however often the window renders again.
import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

import { BrowserCard } from "./BrowserCard";
import type { McpToolCallItem } from "./browserCardModel";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const HOME = "/home/x/.codex";
const SHOT = `${HOME}/browser/shots/thread-1/1.png`;
const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGP4z8DwHwAFAAH/iZk9HQAAAABJRU5ErkJggg==";

const item: McpToolCallItem = {
  type: "mcpToolCall", id: "c1", server: "ragon_browser", tool: "browser_screenshot", status: "completed",
  arguments: {} as McpToolCallItem["arguments"], appContext: null, mcpAppUi: null, pluginId: null, readOnlyHint: null,
  result: { content: [{ type: "text", text: SHOT }], structuredContent: null, _meta: null } as McpToolCallItem["result"],
  error: null, durationMs: 5,
};

describe("BrowserCard screenshot read", () => {
  it("does not read the file again when the window renders with a new readShot closure", async () => {
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const reads = vi.fn(async (_path: string) => PNG);
    const show = (): void => root.render(
      <BrowserCard item={item} codexHome={HOME} scopeBucket="thread-1" readShot={(path) => reads(path)} />,
    );
    await act(async () => { show(); });
    await act(async () => { show(); });
    await act(async () => { show(); });
    expect(host.querySelector("img")).not.toBeNull();
    expect(reads).toHaveBeenCalledTimes(1);
    act(() => root.unmount());
  });
});

describe("BrowserCard screenshot click (#3587)", () => {
  const show = async (onOpenShot?: (path: string) => void) => {
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    await act(async () => root.render(<BrowserCard item={item} codexHome={HOME} scopeBucket="thread-1" readShot={async () => PNG} onOpenShot={onOpenShot} />));
    const press = (selector: string) => act(() => host.querySelector<HTMLButtonElement>(selector)!.click());
    return { host, press, close: () => act(() => { root.unmount(); host.remove(); }) };
  };

  it("hands the file's path over from the thumbnail and from Open, and does not grow the preview", async () => {
    const opened: string[] = [];
    const { host, press, close } = await show((path) => opened.push(path));
    expect(host.querySelector(".browser-shot-trigger")!.getAttribute("title")).toBe("Open screenshot in a tab");
    press(".browser-shot-trigger");
    expect(opened).toEqual([SHOT]);
    expect(host.querySelector(".browser-shot")!.classList.contains("expanded")).toBe(false);
    press(".browser-shot-meta button");
    expect(opened).toEqual([SHOT, SHOT]);
    close();
  });

  it("grows and shrinks the preview where there is no tab to open it in", async () => {
    const { host, press, close } = await show();
    const grown = () => [host.querySelector(".browser-shot")!.classList.contains("expanded"), host.querySelector(".browser-shot-trigger")!.getAttribute("title")];
    expect(host.querySelector(".browser-shot-meta button")).toBeNull();
    expect(grown()).toEqual([false, "Expand screenshot preview"]);
    press(".browser-shot-trigger");
    expect(grown()).toEqual([true, "Shrink screenshot preview"]);
    press(".browser-shot-trigger");
    expect(grown()).toEqual([false, "Expand screenshot preview"]);
    close();
  });
});
