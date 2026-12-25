// First-run page: visibility rule, steps, rendered states, callbacks.
import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import { WELCOME_STEPS, WelcomeDialog, showsWelcome } from "./WelcomeDialog";

/** Collects every element of `type` in a rendered tree, expanding no components. */
function findAll(node: ReactNode, type: string, out: ReactElement<Record<string, unknown>>[] = []): ReactElement<Record<string, unknown>>[] {
  if (Array.isArray(node)) node.forEach((child) => findAll(child as ReactNode, type, out));
  else if (isValidElement<Record<string, unknown>>(node)) {
    if (node.type === type) out.push(node);
    findAll(node.props.children as ReactNode, type, out);
  }
  return out;
}

// Lets the component function be called directly: state stays at its initial value.
vi.mock("react", async (importOriginal) => {
  const actual = await importOriginal<typeof import("react")>();
  return { ...actual, useState: <T,>(initial: T): [T, () => void] => [initial, () => undefined] };
});

describe("showsWelcome", () => {
  it("shows only when unseen, empty and in a full window", () => {
    expect(showsWelcome(false, 0, true)).toBe(true);
    expect(showsWelcome(true, 0, true)).toBe(false);
    expect(showsWelcome(false, 2, true)).toBe(false);
    expect(showsWelcome(false, 0, false)).toBe(false);
  });
});

describe("WELCOME_STEPS", () => {
  it("has three steps for the dots", () => {
    expect(WELCOME_STEPS).toHaveLength(3);
  });
});

describe("WelcomeDialog", () => {
  it("renders the first step with four choices and a disabled Continue", () => {
    const html = renderToStaticMarkup(<WelcomeDialog quickShortcut="Ctrl+Space" onChoose={vi.fn()} />);
    expect(html).toContain("Welcome to Ragon");
    expect(html).toContain("How do you want to start?");
    expect(html.match(/role="radio"/g)).toHaveLength(4);
    expect(html).toContain("Step 1 of 3");
    expect(html).toMatch(/<button class="primary" disabled="">Continue<\/button>/);
    expect(html).not.toContain("Back");
  });

  it("says that all runs on this machine only where that is known (#1691)", () => {
    const html = (model?: { node: string | null; here: boolean }) => renderToStaticMarkup(<WelcomeDialog quickShortcut="Ctrl+Space" model={model} onChoose={vi.fn()} />);
    const here = "Everything runs on this machine";
    expect(html({ node: "spark-1", here: true })).toContain(here);
    expect(html({ node: "spark-1", here: false })).toContain("The model runs on spark-1");
    for (const unsure of [undefined, { node: null, here: false }, { node: "spark-1", here: false }]) {
      expect(html(unsure)).not.toContain(here);
    }
    expect(html()).toContain("The model runs on your node");
  });

  it("calls onChoose with later from Not now", () => {
    const onChoose = vi.fn();
    const tree = WelcomeDialog({ quickShortcut: "Ctrl+Space", onChoose }) as ReactElement<Record<string, unknown>>;
    const skip = findAll(tree, "button").find((button) => button.props.className === "link-button welcome-skip");
    (skip?.props.onClick as () => void)();
    expect(onChoose).toHaveBeenCalledWith("later");
  });
});
