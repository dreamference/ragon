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
