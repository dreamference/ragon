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

function completionLabels(): (string | null)[] {
  return Array.from(host.querySelectorAll(".completion-label"), (label) => label.textContent);
}

describe.each([
  { mode: "off", browser: null },
  { mode: "switchable", browser: "switchable" },
] as const)("browser switch $mode", ({ browser }) => {
  it.each(["Enter", "Tab"])("%s picks the existing file completion during a new search", async (key) => {
    const onSend = vi.fn();
    const searchFiles = vi.fn<ComposerProps["searchFiles"]>()
      .mockResolvedValueOnce([{
        root: "/project", path: "src/base.ts", file_name: "base.ts",
        match_type: "file", score: 1, indices: null,
      }])
      .mockImplementation(() => new Promise(() => {}));
    const noop = () => {};

    act(() => root.render(
      <DraftComposer
        placeholder="" running={false} sending={false} enterBehaviour="enter" followUp="steer"
        root="/project" browser={browser} context={{ view: "work", hasThread: true }}
        history={new PromptHistory()} threadTexts={[]} attachments={[]} onRemoveAttachment={noop}
        queue={[]} onSteerQueued={noop} onDropQueued={noop} onEditQueued={noop} onMoveQueued={noop}
        approvalOpen={false} onApprovalKey={noop} onSend={onSend} onStop={noop} onEditPrevious={noop}
        onCommand={noop} onFiles={noop} onPaste={noop} searchFiles={searchFiles} skills={[]}
        leading={null} onAttach={noop} onWorkInProject={null} models={[]} model={null} effort={null}
        recentModels={[]} picker="closed" setPicker={noop} onPick={noop} plan={null} onTogglePlan={noop}
      />,
    ));
    const area = host.querySelector("textarea")!;

    typeDraft(area, "@b");
    await act(() => vi.advanceTimersByTimeAsync(120));
    expect(searchFiles).toHaveBeenLastCalledWith("b");
    expect(completionLabels()).toEqual(browser ? ["@Browser", "base.ts"] : ["base.ts"]);

    typeDraft(area, "@ba");
    expect(searchFiles).toHaveBeenCalledTimes(1);
    expect(completionLabels()).toEqual(["base.ts"]);
    await act(() => vi.advanceTimersByTimeAsync(120));
    expect(searchFiles).toHaveBeenLastCalledWith("ba");
    expect(completionLabels()).toEqual(["base.ts"]);

    act(() => {
      area.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    });
    expect(onSend).not.toHaveBeenCalled();
    expect(area.value).toBe("@src/base.ts ");
    expect(completionLabels()).toEqual([]);
  });
});
