// @vitest-environment happy-dom
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { PromptHistory } from "./composer";
import { Composer, type ComposerProps } from "./ComposerView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  vi.useFakeTimers();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.useRealTimers();
});

function DraftComposer(props: Omit<ComposerProps, "draft" | "setDraft">) {
  const [draft, setDraft] = useState("");
  return <Composer {...props} draft={draft} setDraft={setDraft} />;
}

function typeDraft(area: HTMLTextAreaElement, value: string) {
  act(() => {
    // Use the native setter so React observes an edit from outside the controlled input.
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, value);
    area.setSelectionRange(value.length, value.length);
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

/** Presses a key on the textarea as a keyboard does, with the caret where a browser leaves it: at the end of the text. */
function press(area: HTMLTextAreaElement, key: string): KeyboardEvent {
  // A browser moves the caret to the end when a script changes a textarea's text, as restoring a prompt does.
  area.setSelectionRange(area.value.length, area.value.length);
  const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
  act(() => { area.dispatchEvent(event); });
  return event;
}

// Earlier prompts with the arrow keys (tracker #3459): ↑ walks back through the shown thread's prompts,
// newest first, ↓ walks forward to what was typed before, and with text typed ↑ stays the caret's key.
describe("earlier prompts with the arrow keys", () => {
  it("restores the thread's earlier prompts with ↑ and walks back with ↓, and leaves typed text alone", () => {
    const onSend = vi.fn();
    const noop = () => {};

    act(() => root.render(
      <DraftComposer
        placeholder="" running={false} sending={false} enterBehaviour="enter" followUp="steer"
        root={null} browser={null} context={{ view: "work", hasThread: true }}
        history={new PromptHistory()} threadTexts={["first", "second"]} attachments={[]} onRemoveAttachment={noop}
        queue={[]} onSteerQueued={noop} onDropQueued={noop} onEditQueued={noop} onMoveQueued={noop}
        approvalOpen={false} onApprovalKey={noop} onSend={onSend} onStop={noop} onEditPrevious={noop}
        onCommand={noop} onFiles={noop} onPaste={noop} searchFiles={async () => []} skills={[]}
        leading={null} onAttach={noop} onWorkInProject={null} models={[]} model={null} effort={null}
        recentModels={[]} picker="closed" setPicker={noop} onPick={noop} plan={null} onTogglePlan={noop}
      />,
    ));
    const area = host.querySelector("textarea")!;

    // The composer is empty: ↑ brings back the newest prompt and keeps the key from the caret.
    expect(press(area, "ArrowUp").defaultPrevented).toBe(true);
    expect(area.value).toBe("second");
    press(area, "ArrowUp");
    expect(area.value).toBe("first");
    // Nothing older: the oldest stays.
    press(area, "ArrowUp");
    expect(area.value).toBe("first");

    press(area, "ArrowDown");
    expect(area.value).toBe("second");
    // Past the newest: what the composer held before the walk, here nothing.
    press(area, "ArrowDown");
    expect(area.value).toBe("");
    press(area, "ArrowDown");
    expect(area.value).toBe("");
    expect(onSend).not.toHaveBeenCalled();

    // Text typed and nothing walked: ↑ is the caret's, and does not fetch a prompt.
    typeDraft(area, "what I am typing");
    expect(press(area, "ArrowUp").defaultPrevented).toBe(false);
    expect(area.value).toBe("what I am typing");
  });
});
