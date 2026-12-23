// @vitest-environment happy-dom
// Unit tests for ContinueDialog target rendering, focus behaviour, busy state, and close interactions.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ContinueDialog } from "./ContinueDialog";
import type { ContinueTarget } from "./continueproject";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type DialogProps = Parameters<typeof ContinueDialog>[0];

const TARGETS: ContinueTarget[] = [
  { id: "proj-alpha", name: "Alpha Service", folder: "/workspace/alpha" },
  { id: "proj-beta", name: "Beta Client", folder: "/workspace/beta" },
];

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

function renderDialog(overrides: Partial<DialogProps> = {}): DialogProps {
  const props: DialogProps = {
    question: "How is the retry policy configured?",
    targets: TARGETS,
    busy: false,
    onPick: vi.fn<(target: ContinueTarget) => void>(),
    onClose: vi.fn<() => void>(),
    ...overrides,
  };
  act(() => root.render(<ContinueDialog {...props} />));
  return props;
}

describe("ContinueDialog", () => {
  it("renders question note, project targets, focuses first target once, and invokes onPick", () => {
    const props = renderDialog();
    const dialog = host.querySelector<HTMLElement>('[role="dialog"][aria-label="Continue in a project"]');
    expect(dialog?.querySelector("h3")?.textContent).toBe("Continue in a project");
    expect(dialog?.querySelector(".dialog-note")?.textContent).toContain(`“${props.question}”`);

    const buttons = Array.from(host.querySelectorAll<HTMLButtonElement>(".continue-target"));
    expect(buttons).toHaveLength(2);
    expect(buttons[0]?.getAttribute("aria-label")).toBe("Continue in Alpha Service");
    expect(buttons[0]?.querySelector(".continue-name")?.textContent).toBe("Alpha Service");
    expect(buttons[0]?.querySelector(".continue-folder")?.textContent).toBe("/workspace/alpha");
    expect(document.activeElement).toBe(buttons[0]);

    buttons[1]?.focus();
    act(() => root.render(<ContinueDialog {...props} question="Updated streaming prompt" />));
    expect(document.activeElement).toBe(buttons[1]);

    act(() => buttons[1]?.click());
    expect(props.onPick).toHaveBeenCalledTimes(1);
    expect(props.onPick).toHaveBeenCalledWith(TARGETS[1]);
    expect(props.onClose).not.toHaveBeenCalled();
  });

  it("renders empty-folder notice and focuses Cancel when no project targets exist", () => {
    renderDialog({ targets: [] });
    expect(host.querySelector(".continue-targets")).toBeNull();
    const notes = Array.from(host.querySelectorAll(".dialog-note")).map((el) => el.textContent);
    expect(notes[1]).toContain("No project has a folder yet.");
    const cancel = host.querySelector<HTMLButtonElement>(".dialog-actions button");
    expect(cancel?.textContent).toBe("Cancel");
    expect(document.activeElement).toBe(cancel);
  });

  it("disables target buttons when busy while keeping Cancel enabled", () => {
    const props = renderDialog({ busy: true });
    const targets = Array.from(host.querySelectorAll<HTMLButtonElement>(".continue-target"));
    expect(targets.every((btn) => btn.disabled)).toBe(true);
    act(() => targets[0]?.click());
    expect(props.onPick).not.toHaveBeenCalled();

    const cancel = host.querySelector<HTMLButtonElement>(".dialog-actions button");
    expect(cancel?.disabled).toBe(false);
    act(() => cancel?.click());
    expect(props.onClose).toHaveBeenCalledTimes(1);
  });

  it("closes on backdrop click or Escape with latest onClose, ignoring dialog body clicks and other keys", () => {
    const firstClose = vi.fn<() => void>();
    const nextClose = vi.fn<() => void>();
    const props = renderDialog({ onClose: firstClose });

    act(() => host.querySelector<HTMLElement>('[role="dialog"]')?.click());
    expect(firstClose).not.toHaveBeenCalled();

    act(() => host.querySelector<HTMLElement>(".dialog-backdrop")?.click());
    expect(firstClose).toHaveBeenCalledTimes(1);

    act(() => root.render(<ContinueDialog {...props} onClose={nextClose} />));
    const enterEvent = new window.KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    act(() => {
      window.dispatchEvent(enterEvent);
    });
    expect(enterEvent.defaultPrevented).toBe(false);
    expect(nextClose).not.toHaveBeenCalled();

    const escEvent = new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    act(() => {
      window.dispatchEvent(escEvent);
    });
    expect(escEvent.defaultPrevented).toBe(true);
    expect(nextClose).toHaveBeenCalledTimes(1);

    act(() => root.unmount());
    act(() => {
      window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    expect(nextClose).toHaveBeenCalledTimes(1);
  });
});
