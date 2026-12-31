// @vitest-environment happy-dom
// Unit tests for PositionRail rendered states, scroll tracking, and jump callbacks.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, type RefObject } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { PositionRail } from "./PositionRail";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type ScrollSpy = ReturnType<typeof vi.fn<(options?: boolean | ScrollIntoViewOptions) => void>>;

interface MockScroller {
  ref: RefObject<HTMLElement | null>;
  element: HTMLDivElement;
  spies: ScrollSpy[];
  setScrollTop: (value: number) => void;
}

const makeRect = (top: number, height = 80): DOMRect => ({
  top, bottom: top + height, left: 0, right: 600, width: 600, height, x: 0, y: top, toJSON: () => ({}),
});

function makeScroller(offsets: number[], containerTop = 120): MockScroller {
  let currentScroll = 0;
  const element = document.createElement("div");
  Object.defineProperties(element, {
    scrollTop: { get: () => currentScroll, set: (v: number) => { currentScroll = v; } },
    clientHeight: { get: () => 400 },
    scrollHeight: { get: () => 2000 },
  });
  element.getBoundingClientRect = () => makeRect(containerTop, 400);
  const assistant = document.createElement("div");
  assistant.className = "item assistant";
  element.appendChild(assistant);

  const spies = offsets.map((offset) => {
    const node = document.createElement("div");
    node.className = "item user";
    node.getBoundingClientRect = () => makeRect(containerTop + offset - currentScroll);
    const spy: ScrollSpy = vi.fn();
    node.scrollIntoView = spy;
    element.appendChild(node);
    return spy;
  });
  return { ref: { current: element }, element, spies, setScrollTop: (v: number) => { currentScroll = v; } };
}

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

const ticks = (): HTMLButtonElement[] => Array.from(host.querySelectorAll<HTMLButtonElement>("button.position-tick"));
const activeIndex = (): number => ticks().findIndex((btn) => btn.getAttribute("aria-current") === "true");

describe("PositionRail", () => {
  it("renders nothing when count is fewer than two user messages", () => {
    const scroller = makeScroller([0]);
    act(() => root.render(<PositionRail container={scroller.ref} count={0} chat="chat-1" />));
    expect(host.querySelector("nav.position-rail")).toBeNull();
    act(() => root.render(<PositionRail container={scroller.ref} count={1} chat="chat-1" />));
    expect(host.querySelector("nav.position-rail")).toBeNull();
  });

  it("renders labeled ticks without active mark when container ref is null or has no user items", () => {
    const emptyRef: RefObject<HTMLElement | null> = { current: null };
    act(() => root.render(<PositionRail container={emptyRef} count={2} chat="chat-1" />));
    expect(host.querySelector('nav.position-rail[aria-label="Chat position"]')).not.toBeNull();
    expect(ticks().map((b) => b.getAttribute("aria-label"))).toEqual(["Jump to user message 1", "Jump to user message 2"]);
    expect(activeIndex()).toBe(-1);
    expect(() => act(() => ticks()[0]!.click())).not.toThrow();

    const noUsers = makeScroller([]);
    act(() => root.render(<PositionRail container={noUsers.ref} count={2} chat="chat-1" />));
    expect(activeIndex()).toBe(-1);
  });

  it("tracks active message across scroll events and removes passive listener on unmount", () => {
    const scroller = makeScroller([0, 500, 1000, 1500]);
    const addSpy = vi.spyOn(scroller.element, "addEventListener");
    const removeSpy = vi.spyOn(scroller.element, "removeEventListener");
    act(() => root.render(<PositionRail container={scroller.ref} count={4} chat="chat-1" />));
    expect(addSpy.mock.calls[0]?.[0]).toBe("scroll");
    expect(addSpy.mock.calls[0]?.[2]).toEqual({ passive: true });
    expect(activeIndex()).toBe(0);

    act(() => { scroller.setScrollTop(400); scroller.element.dispatchEvent(new Event("scroll")); });
    expect(activeIndex()).toBe(1);
    act(() => { scroller.setScrollTop(1600); scroller.element.dispatchEvent(new Event("scroll")); });
    expect(activeIndex()).toBe(3);

    act(() => root.render(<div />));
    expect(removeSpy).toHaveBeenCalledWith("scroll", addSpy.mock.calls[0]?.[1]);
  });

  it("recomputes active tick on chat or count change and scrolls target message smoothly on click", () => {
    const scroller = makeScroller([0, 500, 1000]);
    scroller.setScrollTop(450);
    act(() => root.render(<PositionRail container={scroller.ref} count={3} chat="chat-1" />));
    expect(activeIndex()).toBe(1);

    scroller.setScrollTop(0);
    act(() => root.render(<PositionRail container={scroller.ref} count={3} chat="chat-2" />));
    expect(activeIndex()).toBe(0);

    scroller.setScrollTop(900);
    act(() => root.render(<PositionRail container={scroller.ref} count={4} chat="chat-2" />));
    expect(activeIndex()).toBe(2);

    act(() => ticks()[1]!.click());
    expect(scroller.spies[1]).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
    expect(scroller.spies[0]).not.toHaveBeenCalled();
    expect(() => act(() => ticks()[3]!.click())).not.toThrow();
  });
});

describe("a rail longer than its cap", () => {
  const rule = (selector: string) => readFileSync(join(__dirname, "styles/p21-pages.css"), "utf8").split("\n").find((line) => line.startsWith(`${selector} {`)) ?? "";

  it.fails("can be scrolled to its later ticks (bug #6566)", () => {
    expect(rule(".position-rail")).toContain("overflow-y: auto");
    expect(rule(".position-tick")).toContain("flex: none");
  });

  it.fails("scrolls itself, not the chat, so that the current tick is in view (bug #6566)", () => {
    const offsets = Array.from({ length: 100 }, (_, index) => index * 100);
    const scroller = makeScroller(offsets);
    // Ticks of 8 px, 2 px apart, in a rail 200 px high.
    const top = vi.spyOn(HTMLElement.prototype, "offsetTop", "get").mockImplementation(function (this: HTMLElement) {
      return this.classList.contains("position-tick") ? [...this.parentElement!.children].indexOf(this) * 10 : 0;
    });
    const height = vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(8);
    const client = vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(200);
    try {
      act(() => root.render(<PositionRail container={scroller.ref} count={100} chat="c1" />));
      const rail = host.querySelector<HTMLElement>("nav.position-rail")!;
      const scroll = (to: number) => act(() => { scroller.setScrollTop(to); scroller.element.dispatchEvent(new Event("scroll")); });
      scroll(9_000);
      const at = [...rail.children].findIndex((tick) => tick.getAttribute("aria-current") === "true");
      expect(at).toBeGreaterThan(20);
      expect(rail.scrollTop).toBe(at * 10 + 8 - 200);
      // Back at the top the second message is the current one; its tick starts 10 px down.
      scroll(0);
      expect(rail.scrollTop).toBe(10);
      expect(scroller.element.scrollTop).toBe(0);
    } finally {
      top.mockRestore();
      height.mockRestore();
      client.mockRestore();
    }
  });
});
