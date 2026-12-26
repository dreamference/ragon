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

const button = (label: string) => host.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);
const press = (element: HTMLElement | null | undefined) => act(async () => { element!.click(); });
const buttonText = (text: string) => Array.from(host.querySelectorAll("button")).find((entry) => entry.textContent?.trim() === text);
const news = (event: Record<string, unknown>) => act(async () => say({ id: "tab-1", ...event }));

/** The tab as the window shows it, with what it sends the main process. */
async function openTab(overrides: Partial<PreviewTabProps> = {}) {
  const sent = fakeBridge();
  const props: PreviewTabProps = {
    id: "tab-1", url: "http://localhost:5173/one", thread: "thread-1", cwd: "/project", visible: true, layoutKey: "",
    devTools: false, onTitle: () => {}, onAlways: () => {}, onComment: vi.fn(), onShortcut: () => {}, notice: vi.fn(), ...overrides,
  };
  await act(async () => root.render(<PreviewTab {...props} />));
  /** What the tab asked of the page since it opened; where the view sits (`preview/place`) is left out. */
  const asked = () => sent.filter((message) => !["preview/open", "preview/place"].includes(message.type));
  return { sent, asked, props };
}

describe("the preview tab's toolbar", () => {
  it("Back, Forward and Reload ask the main process for that step of this tab's page, once the page has somewhere to go (#3429)", async () => {
    const { asked, props } = await openTab();
    expect(button("Back")!.disabled).toBe(true);
    expect(button("Forward")!.disabled).toBe(true);

    await news({ kind: "state", url: "http://localhost:5173/two", title: "Two", canGoBack: true, canGoForward: false });
    expect(button("Back")!.disabled).toBe(false);
    expect(button("Forward")!.disabled).toBe(true);
    await press(button("Back"));
    expect(asked()).toEqual([{ type: "preview/go", id: "tab-1", step: "back" }]);

    await news({ kind: "state", url: "http://localhost:5173/one", title: "One", canGoBack: false, canGoForward: true });
    expect(button("Back")!.disabled).toBe(true);
    await press(button("Forward"));
    await press(button("Reload"));
    expect(asked()).toEqual([
      { type: "preview/go", id: "tab-1", step: "back" },
      { type: "preview/go", id: "tab-1", step: "forward" },
      { type: "preview/reload", id: "tab-1", fresh: false },
    ]);
    expect(props.notice).not.toHaveBeenCalled();
  });

  it("Copy the address puts the page's present address on the clipboard (#3431)", async () => {
    const write = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
    await openTab();
    await news({ kind: "state", url: "http://localhost:5173/two?q=1", title: "Two", canGoBack: true, canGoForward: false });
    await press(button("Copy the address"));
    expect(write.mock.calls).toEqual([["http://localhost:5173/two?q=1"]]);
    write.mockRestore();
  });

  it("Developer tools asks the main process to open them for this tab, and shows only in Developer mode (#3431)", async () => {
    const off = await openTab();
    expect(button("Developer tools")).toBeNull();
    await act(async () => root.render(<PreviewTab {...off.props} devTools={true} />));
    await press(button("Developer tools"));
    expect(off.asked()).toEqual([{ type: "preview/devtools", id: "tab-1" }]);
  });

  it("Drop throws the waiting comments away, so nothing of them reaches the composer (#3431)", async () => {
    const { props } = await openTab();
    window.electronBridge!.sendMessageFromView = (async (message: Message) =>
      message.type === "preview/pick" ? { selector: "h1", text: "Title", url: "http://localhost:5173/one" } : null) as never;
    await press(button("Comment on the page"));
    const area = host.querySelector<HTMLTextAreaElement>("textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, "make it blue");
      area.dispatchEvent(new Event("input", { bubbles: true }));
    });
    // Add another keeps the comment waiting and picks again: this time the page's picker is left with nothing.
    window.electronBridge!.sendMessageFromView = (async () => null) as never;
    await press(buttonText("Add another"));
    expect(host.textContent).toContain("1 comment waiting.");
    await press(buttonText("Drop"));
    expect(host.textContent).not.toContain("waiting");
    expect(buttonText("Send it to the composer")).toBeUndefined();
    expect(props.onComment).not.toHaveBeenCalled();
  });

  it("Dismiss takes the blocked notice away (#3431)", async () => {
    await openTab();
    await news({ kind: "blocked", reason: "That site is blocked." });
    expect(host.querySelector(".preview-blocked")?.textContent).toBe("That site is blocked.");
    await press(button("Dismiss"));
    expect(host.querySelector(".preview-blocked")).toBeNull();
  });
});
