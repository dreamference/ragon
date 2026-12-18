// First-run page and Getting started checklist: visibility rule, steps, rendered states, callbacks.
import { isValidElement, type ReactElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import { GettingStarted, WELCOME_STEPS, WelcomeDialog, gettingStartedSteps, showsWelcome } from "./WelcomeDialog";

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

const steps = gettingStartedSteps({ nodeReady: true, hasFolder: false, hasTask: false });

describe("showsWelcome", () => {
  it("shows only when unseen, empty and in a full window", () => {
    expect(showsWelcome(false, 0, true)).toBe(true);
    expect(showsWelcome(true, 0, true)).toBe(false);
    expect(showsWelcome(false, 2, true)).toBe(false);
    expect(showsWelcome(false, 0, false)).toBe(false);
  });
});

describe("gettingStartedSteps", () => {
  it("ticks each step from what the window knows", () => {
    expect(steps.map((step) => step.id)).toEqual(["node", "folder", "task"]);
    expect(steps.map((step) => step.done)).toEqual([true, false, false]);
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

  it("calls onChoose with later from Not now", () => {
    const onChoose = vi.fn();
    const tree = WelcomeDialog({ quickShortcut: "Ctrl+Space", onChoose }) as ReactElement<Record<string, unknown>>;
    const skip = findAll(tree, "button").find((button) => button.props.className === "link-button welcome-skip");
    (skip?.props.onClick as () => void)();
    expect(onChoose).toHaveBeenCalledWith("later");
  });
});

describe("GettingStarted", () => {
  const render = (state: "open" | "collapsed" | "done") =>
    renderToStaticMarkup(<GettingStarted steps={steps} state={state} onState={vi.fn()} onStep={vi.fn()} />);

  it("renders nothing once dismissed", () => {
    expect(render("done")).toBe("");
  });

  it("lists the steps when open, with a count and action labels", () => {
    const html = render("open");
    expect(html).toContain("1 of 3");
    expect(html).toContain("Find the node");
    expect(html).toContain(">Choose<");
    expect(html).toContain(">Start<");
    expect(html).toContain('aria-expanded="true"');
  });

  it("hides the list when collapsed and says all done when complete", () => {
    expect(render("collapsed")).not.toContain("Find the node");
    const all = gettingStartedSteps({ nodeReady: true, hasFolder: true, hasTask: true });
    expect(renderToStaticMarkup(<GettingStarted steps={all} state="collapsed" onState={vi.fn()} onStep={vi.fn()} />)).toContain("all done");
  });

  it("reports state changes and step clicks", () => {
    const onState = vi.fn();
    const onStep = vi.fn();
    const tree = GettingStarted({ steps, state: "open", onState, onStep }) as ReactElement<Record<string, unknown>>;
    const buttons = findAll(tree, "button");
    (buttons[0]?.props.onClick as () => void)();
    (buttons[1]?.props.onClick as () => void)();
    expect(onState).toHaveBeenNthCalledWith(1, "collapsed");
    expect(onState).toHaveBeenNthCalledWith(2, "done");
    (buttons[2]?.props.onClick as () => void)();
    expect(onStep).toHaveBeenCalledWith("folder");
  });
});
