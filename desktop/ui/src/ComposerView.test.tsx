// @vitest-environment happy-dom
import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { PromptHistory } from "./composer";
import { Composer, ModelPicker, type ComposerProps } from "./ComposerView";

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

describe("files dropped on the message box (test gap #3468: images dropped with Shift)", () => {
  const noop = () => {};

  /** The composer with nothing typed and nothing running; `onFiles` is where what was dropped goes. */
  function mount(onFiles: ComposerProps["onFiles"]): HTMLTextAreaElement {
    act(() => root.render(
      <DraftComposer
        placeholder="" running={false} sending={false} enterBehaviour="enter" followUp="steer"
        root="/project" browser={null} context={{ view: "work", hasThread: true }}
        history={new PromptHistory()} threadTexts={[]} attachments={[]} onRemoveAttachment={noop}
        queue={[]} onSteerQueued={noop} onDropQueued={noop} onEditQueued={noop} onMoveQueued={noop}
        approvalOpen={false} onApprovalKey={noop} onSend={noop} onStop={noop} onEditPrevious={noop}
        onCommand={noop} onFiles={onFiles} onPaste={noop} searchFiles={async () => []} skills={[]}
        leading={null} onAttach={noop} onWorkInProject={null} models={[]} model={null} effort={null}
        recentModels={[]} picker="closed" setPicker={noop} onPick={noop} plan={null} onTogglePlan={noop}
      />,
    ));
    return host.querySelector("textarea")!;
  }

  /**
   * Drops `files` on `element` as the desktop hands them to the page, Shift held or not, and gives the event
   * back for what the page did with it. The composer reads two things off a drag, `dataTransfer.files` and
   * `shiftKey`: both are put on the event itself, so the test stands on nothing more of the DOM stand-in.
   */
  function drop(element: HTMLElement, files: File[], shiftKey: boolean): Event {
    const event = Object.assign(new Event("drop", { bubbles: true, cancelable: true }), { dataTransfer: { files }, shiftKey });
    act(() => { element.dispatchEvent(event); });
    return event;
  }

  it.each([{ shift: true }, { shift: false }])("Shift held: $shift: the files go to onFiles whole, in order and as images exactly then; the window does not open them", ({ shift }) => {
    const onFiles = vi.fn<ComposerProps["onFiles"]>();
    const shot = new File(["a screenshot"], "shot.png", { type: "image/png" });
    const notes = new File(["# Notes"], "notes.md", { type: "text/markdown" });
    expect(drop(mount(onFiles), [shot, notes], shift).defaultPrevented).toBe(true);
    expect(onFiles).toHaveBeenCalledTimes(1);
    expect(onFiles).toHaveBeenCalledWith([shot, notes], shift);
  });

  it("a drag over the message box is taken, or the desktop would never deliver the drop", () => {
    const event = new Event("dragover", { bubbles: true, cancelable: true });
    const box = mount(noop);
    act(() => { box.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
  });

  it("a drop with no files, as of text or a link, hands nothing on and still does not open", () => {
    const onFiles = vi.fn<ComposerProps["onFiles"]>();
    expect(drop(mount(onFiles), [], true).defaultPrevented).toBe(true);
    expect(onFiles).not.toHaveBeenCalled();
  });
});

// An open approval takes Enter and Esc while nothing is typed (tracker #3462): the keys go to the approval,
// not to what the composer does with the same keys (Enter sends; Esc Esc takes the last message back).
describe("an open approval", () => {
  const noop = () => {};

  /** Presses `key` on the textarea; the event says whether the composer claimed it. */
  const press = (area: HTMLTextAreaElement, key: string) => {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    act(() => {
      area.dispatchEvent(event);
    });
    return event;
  };

  /** The composer with an approval open or closed, and what it asked its handlers for. */
  const mount = (approvalOpen: boolean) => {
    const onApprovalKey = vi.fn<ComposerProps["onApprovalKey"]>();
    const onSend = vi.fn<ComposerProps["onSend"]>();
    const onEditPrevious = vi.fn();
    act(() => root.render(
      <DraftComposer
        placeholder="" running={false} sending={false} enterBehaviour="enter" followUp="steer"
        root="/project" browser={null} context={{ view: "work", hasThread: true }}
        history={new PromptHistory()} threadTexts={[]} attachments={[]} onRemoveAttachment={noop}
        queue={[]} onSteerQueued={noop} onDropQueued={noop} onEditQueued={noop} onMoveQueued={noop}
        approvalOpen={approvalOpen} onApprovalKey={onApprovalKey} onSend={onSend} onStop={noop} onEditPrevious={onEditPrevious}
        onCommand={noop} onFiles={noop} onPaste={noop} searchFiles={async () => []} skills={[]}
        leading={null} onAttach={noop} onWorkInProject={null} models={[]} model={null} effort={null}
        recentModels={[]} picker="closed" setPicker={noop} onPick={noop} plan={null} onTogglePlan={noop}
      />,
    ));
    return { area: host.querySelector("textarea")!, onApprovalKey, onSend, onEditPrevious };
  };

  it("Enter on nothing typed approves the request and sends nothing", () => {
    const { area, onApprovalKey, onSend } = mount(true);
    expect(press(area, "Enter").defaultPrevented).toBe(true);
    expect(onApprovalKey).toHaveBeenCalledExactlyOnceWith("approve");
    expect(onSend).not.toHaveBeenCalled();
  });

  it("Esc on nothing typed declines the request, as often as it is pressed, and never takes the last message back", () => {
    const { area, onApprovalKey, onEditPrevious } = mount(true);
    expect(press(area, "Escape").defaultPrevented).toBe(true);
    expect(press(area, "Escape").defaultPrevented).toBe(true);
    expect(onApprovalKey.mock.calls).toEqual([["decline"], ["decline"]]);
    expect(onEditPrevious).not.toHaveBeenCalled();
  });

  it("leaves the keys to the composer while something is typed", () => {
    const { area, onApprovalKey, onSend } = mount(true);
    typeDraft(area, "a note of my own");
    press(area, "Escape");
    press(area, "Enter");
    expect(onSend).toHaveBeenCalledExactlyOnceWith("a note of my own", "default");
    expect(onApprovalKey).not.toHaveBeenCalled();
  });

  it("takes no key while no approval is open", () => {
    const { area, onApprovalKey } = mount(false);
    press(area, "Enter");
    press(area, "Escape");
    expect(onApprovalKey).not.toHaveBeenCalled();
  });
});

describe("the model and effort menu", () => {
  const models = [{ id: "base", model: "base", displayName: "Base", description: "", supportedReasoningEfforts: [] }] as unknown as ComposerProps["models"];
  function Picker() {
    const [picker, setPicker] = useState<ComposerProps["picker"]>("closed");
    return <ModelPicker models={models} model="base" effort={null} recentModels={[]} picker={picker} setPicker={setPicker} onPick={() => setPicker("closed")} />;
  }

  it.each(["Escape", "a selection"])("gives focus back to its button when %s closes it (#6468)", (how) => {
    act(() => root.render(<Picker />));
    const chip = host.querySelector<HTMLButtonElement>(".model-chip")!;
    act(() => { chip.focus(); chip.click(); });
    const row = host.querySelector<HTMLButtonElement>("[role=menuitemradio]")!;
    act(() => row.focus());
    expect(document.activeElement).toBe(row);
    act(() => {
      if (how === "Escape") row.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      else row.click();
    });
    expect(host.querySelector("[role=menu]")).toBeNull();
    expect(document.activeElement).toBe(chip);
  });
});

describe("editing a queued message (bug #6549)", () => {
  const noop = () => {};

  it.fails("a queued message keeps its lines after an edit (bug #6549)", async () => {
    const onEditQueued = vi.fn();
    const text = "first line\nAttached file (in this thread's folder):\n- notes.txt";
    const item = { id: "queued-1", input: [{ type: "text", text, text_elements: [] }] } as unknown as ComposerProps["queue"][number];
    act(() => root.render(
      <DraftComposer
        placeholder="" running sending={false} enterBehaviour="enter" followUp="queue"
        root="/project" browser={null} context={{ view: "work", hasThread: true }}
        history={new PromptHistory()} threadTexts={[]} attachments={[]} onRemoveAttachment={noop}
        queue={[item]} onSteerQueued={noop} onDropQueued={noop} onEditQueued={onEditQueued} onMoveQueued={noop}
        approvalOpen={false} onApprovalKey={noop} onSend={noop} onStop={noop} onEditPrevious={noop}
        onCommand={noop} onFiles={noop} onPaste={noop} searchFiles={async () => []} skills={[]}
        leading={null} onAttach={noop} onWorkInProject={null} models={[]} model={null} effort={null}
        recentModels={[]} picker="closed" setPicker={noop} onPick={noop} plan={null} onTogglePlan={noop}
      />,
    ));
    const pencil = () => host.querySelector<HTMLButtonElement>(".queued button.icon")!;
    const editor = () => host.querySelector<HTMLInputElement | HTMLTextAreaElement>(".queued-edit")!;
    const press = (shiftKey: boolean) => act(async () => {
      editor().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", shiftKey, bubbles: true, cancelable: true }));
    });
    act(() => { pencil().click(); });
    // One character more than the editor itself holds, as a key typed at the end gives it.
    act(() => {
      Object.getOwnPropertyDescriptor(Object.getPrototypeOf(editor()), "value")!.set!.call(editor(), `${editor().value}!`);
      editor().dispatchEvent(new Event("input", { bubbles: true }));
    });
    await press(false);
    expect(onEditQueued).toHaveBeenCalledExactlyOnceWith(item, `${text}!`);
    // Shift+Enter belongs to the field (a new line): nothing is saved.
    act(() => { pencil().click(); });
    await press(true);
    expect(onEditQueued).toHaveBeenCalledTimes(1);
  });
});
