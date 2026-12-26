// @vitest-environment happy-dom
// The preview tab's question for a site on the internet (tracker #3520): a press on "Always allow" tells the
// window the site is allowed, closes the question and has the page loaded again. previewcomments.test.ts has
// the tab's pure helpers.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { PreviewTab, type PreviewTabProps } from "./PreviewTab";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

/** A message the tab sends to the main process. */
type Message = { type: string; [field: string]: unknown };

let host: HTMLDivElement;
let root: Root;

/** The main process's stand-in: every message the tab sends is noted and answered. */
function fakeBridge(): Message[] {
  const sent: Message[] = [];
  window.ragonWindowType = "electron";
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      sent.push(message);
      return null;
    },
  } as unknown as typeof window.electronBridge;
  return sent;
}

/** The main process's news for a tab (preview.ts), as the preload hands it to the page. */
function say(event: Record<string, unknown>): void {
  window.dispatchEvent(new MessageEvent("message", { data: { channel: "preview://event", payload: event } }));
}

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  // The tab keeps its view over its body with a resize observer: one that watches nothing stands in for it.
  vi.stubGlobal("ResizeObserver", class { observe = vi.fn(); disconnect = vi.fn(); });
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
});

describe("a site on the internet in the preview tab", () => {
  it("Always allow tells the window the site is allowed, closes the question and loads the page again", async () => {
    const sent = fakeBridge();
    const onAlways = vi.fn<PreviewTabProps["onAlways"]>();
    const notice = vi.fn();
    await act(async () => root.render(
      <PreviewTab id="tab-1" url="https://example.com/docs" thread="thread-1" cwd="/project" visible={true} layoutKey=""
        devTools={false} onTitle={() => {}} onAlways={onAlways} onComment={() => {}} onShortcut={() => {}} notice={notice} />,
    ));
    expect(sent.map((message) => message.type)).toContain("preview/open");

    // The page is out on the internet: the main process asks before it loads anything.
    await act(async () => {
      say({ id: "tab-1", kind: "ask", site: "example.com", reason: "The site is on the internet." });
    });
    const ask = host.querySelector(".preview-ask");
    expect(ask?.textContent).toContain("example.com is on the internet. Load it in the preview?");

    const always = Array.from(host.querySelectorAll<HTMLButtonElement>(".preview-ask button")).find((button) => button.textContent === "Always allow");
    expect(always).toBeDefined();
    await act(async () => {
      always!.click();
    });

    expect(onAlways).toHaveBeenCalledExactlyOnceWith("example.com", "allow");
    expect(host.querySelector(".preview-ask")).toBeNull();
    // With the site allowed, the page is asked for again. "Allow once" is the other button's road: not taken.
    await vi.waitFor(() => expect(sent.filter((message) => message.type === "preview/reload")).toEqual([{ type: "preview/reload", id: "tab-1", fresh: false }]));
    expect(sent.filter((message) => message.type === "preview/allow-once")).toEqual([]);
    expect(notice).not.toHaveBeenCalled();
  });
});
