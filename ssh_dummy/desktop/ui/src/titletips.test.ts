// @vitest-environment happy-dom
// The app's own tooltip in place of the system's (ruling 12-21/6, tracker #79).
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { installTitleTips } from "./titletips";

let remove = () => {};
const over = (element: Element) => element.dispatchEvent(new Event("pointerover", { bubbles: true }));
const tip = () => document.querySelector(".title-tip");
const wait = () => vi.advanceTimersByTime(400);

beforeEach(() => {
  vi.useFakeTimers();
  document.body.innerHTML = '<button id="a" title="Hide sidebar"><svg></svg></button><button id="b" title="Two\nlines">Name</button><p id="c">text</p><button id="d" title="Copy" aria-label="copied"></button>';
  remove = installTitleTips(document);
});
afterEach(() => { remove(); vi.useRealTimers(); });
const get = (id: string) => document.getElementById(id)!;

describe("a title's own tooltip", () => {
  it("shows after a moment, holds the title away meanwhile and gives it back", () => {
    over(get("a").firstElementChild!);
    expect(tip()).toBeNull();
    expect(get("a").hasAttribute("title")).toBe(false);
    wait();
    expect(tip()!.textContent).toBe("Hide sidebar");
    over(get("c"));
    expect(tip()).toBeNull();
    expect(get("a").getAttribute("title")).toBe("Hide sidebar");
  });

  it("keeps the name of a button whose only name is its title, and nobody else's", () => {
    over(get("a"));
    expect(get("a").getAttribute("aria-label")).toBe("Hide sidebar");
    over(get("b"));
    expect(get("a").hasAttribute("aria-label")).toBe(false);
    expect(get("b").hasAttribute("aria-label")).toBe(false);
    expect(get("b").getAttribute("aria-description")).toBe("Two\nlines");
    over(get("d"));
    expect(get("d").getAttribute("aria-label")).toBe("copied");
    over(get("c"));
    expect(get("d").getAttribute("aria-label")).toBe("copied");
    expect(get("b").hasAttribute("aria-description")).toBe(false);
  });

  it("goes with a click and with a key, and stays away while the pointer rests there", () => {
    over(get("a")); wait();
    get("a").dispatchEvent(new Event("pointerdown", { bubbles: true }));
    expect(tip()).toBeNull();
    over(get("a")); wait();
    expect(tip()).toBeNull();
    over(get("c")); over(get("a")); wait();
    expect(tip()).not.toBeNull();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(tip()).toBeNull();
  });

  it("follows a title that changes under the pointer", async () => {
    over(get("a")); wait();
    get("a").setAttribute("title", "Show sidebar");
    await vi.advanceTimersByTimeAsync(0);
    expect(tip()!.textContent).toBe("Show sidebar");
    expect(get("a").hasAttribute("title")).toBe(false);
    over(get("c"));
    expect(get("a").getAttribute("title")).toBe("Show sidebar");
  });

  it("shows on a focus the Tab key made, not on one a click or the app made", () => {
    get("a").dispatchEvent(new FocusEvent("focusin", { bubbles: true })); wait();
    expect(tip()).toBeNull();
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
    get("a").dispatchEvent(new FocusEvent("focusin", { bubbles: true })); wait();
    expect(tip()!.textContent).toBe("Hide sidebar");
    get("a").dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
    expect(tip()).toBeNull();
    expect(get("a").getAttribute("title")).toBe("Hide sidebar");
  });

  it("does not show for a button that went meanwhile", () => {
    over(get("a")); get("a").remove(); wait();
    expect(tip()).toBeNull();
  });
});
