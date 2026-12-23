// @vitest-environment happy-dom
// The composer's look (tracker #971): the order of its foot, the two tones of the model chip, the pickers' icons and
// ticks, the main button while there is nothing to send, the subagents' one marker and the account menu's head.
import { act, type ComponentProps, type ReactElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as bridge from "./bridge";
import { PromptHistory } from "./composer";
import { AddMenu, Composer, ModelPicker, PermissionPicker } from "./ComposerView";
import type { Model } from "./protocol/v2/Model";
import { AvatarMenu, ModeSwitch } from "./SidebarParts";
import { ReviewPane } from "./ReviewPane";
import { StartRow } from "./StartRow";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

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
const show = (element: ReactElement) => act(() => root.render(element));
const click = (selector: string) => act(() => host.querySelector<HTMLButtonElement>(selector)!.click());
const noop = () => undefined;

const model = {
  id: "m", model: "m", displayName: "Local 27B", description: "", defaultReasoningEffort: "medium",
  supportedReasoningEfforts: ["low", "medium", "high"].map((reasoningEffort) => ({ reasoningEffort, description: "" })),
} as unknown as Model;

const composer = (over: Partial<ComponentProps<typeof Composer>> = {}) => (
  <Composer draft="" setDraft={noop} placeholder="" running={false} sending={false} enterBehaviour="enter" followUp="queue" root={null}
    context={{ view: "work", hasThread: true }} history={new PromptHistory()} threadTexts={[]} attachments={[]} onRemoveAttachment={noop}
    queue={[]} onSteerQueued={noop} onDropQueued={noop} onEditQueued={noop} onMoveQueued={noop} approvalOpen={false} onApprovalKey={noop}
    onSend={noop} onStop={noop} onEditPrevious={noop} onCommand={noop} onFiles={noop} onPaste={noop} searchFiles={async () => []} skills={[]}
    leading={<i className="leading" />} trailing={<i className="trailing" />} onAttach={noop} onWorkInProject={null} models={[model]} model="m" effort={null}
    recentModels={[]} picker="closed" setPicker={noop} onPick={noop} plan={null} onTogglePlan={noop} {...over} />
);

describe("the composer's foot", () => {
  it("has the model chip at the right, just before the microphone and the main button", () => {
    show(composer());
    const order = [...host.querySelector(".composer-actions")!.children].map((child) => (child.querySelector(".model-chip") ? "model" : child.className.split(" ").at(-1)));
    expect(order).toEqual(["add-anchor", "leading", "spacer", "model", "trailing", "send"]);
  });

  it("writes the model and its effort in two tones and keeps the chip's spoken name", () => {
    show(composer());
    const chip = host.querySelector(".model-chip")!;
    expect(chip.getAttribute("aria-label")).toBe("Model and effort: Local 27B · Medium");
    expect(chip.querySelector(".chip-label")!.textContent).toBe("Local 27B Medium");
    expect(chip.querySelector(".model-effort")!.textContent).toBe("Medium");
  });

  it("offers dictation on the main button only while there is nothing to send", () => {
    const onVoice = vi.fn();
    const onSend = vi.fn();
    show(composer({ onVoice, onSend }));
    expect(host.querySelector(".send .icon-audioLines")).not.toBeNull();
    expect(host.querySelector(".send")!.getAttribute("aria-label")).toBe("Start dictation");
    click(".send");
    expect(onVoice).toHaveBeenCalledTimes(1);
    expect(onSend).not.toHaveBeenCalled();
    const file = { id: 1, kind: "file", name: "a.txt", preview: null };
    for (const over of [{ draft: "hello" }, { attachments: [file] }, { onVoice: null }] as Partial<ComponentProps<typeof Composer>>[]) {
      show(composer({ onVoice, onSend, ...over }));
      expect(host.querySelector(".send .icon-arrowUp")).not.toBeNull();
      expect(host.querySelector(".send")!.getAttribute("aria-label")).toBe("Send");
    }
    click(".send");
    expect(onSend).toHaveBeenCalledTimes(1);
  });
});

describe("the composer's menus", () => {
  it("ticks the served model at the right and has no footnote", () => {
    show(<ModelPicker models={[model, { ...model, id: "n", model: "n", displayName: "Other" }]} model="m" effort={null} recentModels={[]} picker="open" setPicker={noop} onPick={noop} />);
    const rows = [...host.querySelectorAll(".picker > button")];
    expect(rows.map((row) => row.querySelector(".picker-check") !== null)).toEqual([true, false, false, true, false]);
    expect(host.querySelector(".picker p")).toBeNull();
  });

  it("gives every row of the + menu an icon and drops the repeated heading", () => {
    show(<AddMenu onAttach={noop} onWorkInProject={noop} incognito={{ on: false, toggle: noop }} plan onTogglePlan={noop} plugins={[]} />);
    click(".add-button");
    const rows = [...host.querySelectorAll(".add-menu > button")];
    expect(rows).toHaveLength(4);
    for (const row of rows) expect(row.firstElementChild!.matches(".icon-svg"), row.textContent!).toBe(true);
    expect(host.querySelector(".add-menu h3")).toBeNull();
    expect(rows.map((row) => row.querySelector(".picker-check") !== null)).toEqual([false, false, true, false]);
  });

  it("gives every permission an icon, a warning sign to full access, and one tick", () => {
    const row = (id: string, warning = false) => ({ id, label: id, detail: "What it does.", disabled: false, reason: null, warning });
    show(<PermissionPicker choices={[row(":workspace"), row(":danger-full-access", true), row(":read-only")]} value=":workspace" onChange={noop} onLearn={noop} />);
    click(".permission-chip");
    const rows = [...host.querySelectorAll('.permission-menu [role="menuitemradio"]')];
    expect(rows.map((entry) => entry.firstElementChild!.getAttribute("class"))).toEqual(["icon-svg icon-hand", "icon-svg icon-alert", "icon-svg icon-eye"]);
    expect(rows.map((entry) => entry.querySelector(".picker-check") !== null)).toEqual([true, false, false]);
  });

  it("shows the permission in use by its icon and asks in one header row with Learn more (tracker #961)", () => {
    const row = (id: string) => ({ id, label: id, detail: "What it does.", disabled: false, reason: null });
    const learned: string[] = [];
    show(<PermissionPicker choices={[row(":workspace"), row(":read-only")]} value=":read-only" onChange={noop} onLearn={() => learned.push("asked")} />);
    expect(host.querySelector(".permission-chip")!.firstElementChild!.matches(".icon-eye")).toBe(true);
    click(".permission-chip");
    const head = host.querySelector(".permission-menu")!.firstElementChild!;
    expect([...head.children].map((child) => child.textContent)).toEqual(["What may the agent do?", "Learn more"]);
    click(".permission-head .link-button");
    expect(learned).toEqual(["asked"]);
    expect(host.querySelector(".permission-menu")).toBeNull();
  });

  it("lists the efforts as rows with one tick (tracker #961)", () => {
    show(<ModelPicker models={[model]} model="m" effort="high" recentModels={[]} picker="open" setPicker={noop} onPick={noop} />);
    const rows = [...host.querySelectorAll(".model-menu > button")].slice(1);
    expect(rows.map((entry) => entry.getAttribute("role"))).toEqual(["menuitemradio", "menuitemradio", "menuitemradio"]);
    expect(rows.map((entry) => entry.querySelector(".picker-check") !== null)).toEqual([false, false, true]);
  });

  it("gives the two modes an icon each (tracker #961)", () => {
    show(<ModeSwitch view="work" onPick={noop} keys={{ ask: "1", work: "2" }} />);
    click(".mode-button");
    const modes = [...host.querySelectorAll('.menu > [role="menuitemradio"]')];
    expect(modes.map((entry) => entry.firstElementChild!.getAttribute("class"))).toEqual(["icon-svg icon-messageSquare", "icon-svg icon-squarePen"]);
    expect(modes.map((entry) => entry.querySelector(".check .icon-check") !== null)).toEqual([false, true]);
  });

  it("says in the middle of an empty review what it is and where else to look, and nothing after a failed read (tracker #961)", async () => {
    vi.spyOn(bridge.git, "available").mockReturnValue(true);
    vi.spyOn(bridge.git, "missing").mockResolvedValue(null);
    vi.spyOn(bridge.git, "repos").mockResolvedValue(["/w"]);
    vi.spyOn(bridge.git, "status").mockResolvedValue({ branch: "main", head: null, upstream: null, ahead: 0, behind: 0, files: [], root: "/w" });
    const read = vi.spyOn(bridge.git, "diff").mockResolvedValue({ diff: "", against: null } as Awaited<ReturnType<typeof bridge.git.diff>>);
    const settle = () => act(async () => { await new Promise((done) => setTimeout(done, 0)); });
    show(<ReviewPane cwd="/w" threadId={null} turnDiff={null} airgapOn={false} layout="unified" setLayout={noop} editor={null} setEditor={noop} refreshKey={0} onComments={noop} onRevertTurn={null}
      generateMessage={async () => ""} forcePushDefault={false} notice={noop} onOpenFile={null} />);
    await settle();
    const empty = host.querySelector(".review-files > .review-empty")!;
    expect(empty.querySelector(".review-empty-icon .icon-fileDiff")).not.toBeNull();
    expect(empty.querySelector("h3")!.textContent).toBe("Nothing to review");
    expect([...empty.querySelectorAll("button")].map((button) => button.textContent)).toEqual(["Read again", "Show the branch", "Show the last turn"]);
    const before = read.mock.calls.length;
    click(".review-empty-actions button");
    await settle();
    expect(read.mock.calls.length).toBeGreaterThan(before);
    click(".review-empty-actions button:last-child");
    expect(host.querySelector(".review-empty p")!.textContent).toBe("The last turn changed no files.");
    expect([...host.querySelectorAll(".review-empty button")].map((button) => button.textContent)).toEqual(["Show the branch"]);
    read.mockRejectedValue(new Error("the repository is locked"));
    click(".review-empty button");
    await settle();
    expect(host.querySelector(".notice")!.textContent).toBe("the repository is locked");
    expect(host.querySelector(".review-empty")).toBeNull();
    vi.restoreAllMocks();
  });

  it("does not call a folder outside git unchanged (tracker #961)", async () => {
    vi.spyOn(bridge.git, "available").mockReturnValue(true);
    vi.spyOn(bridge.git, "missing").mockResolvedValue(null);
    vi.spyOn(bridge.git, "repos").mockResolvedValue([]);
    show(<ReviewPane cwd="/w" threadId={null} turnDiff={null} airgapOn={false} layout="unified" setLayout={noop} editor={null} setEditor={noop} refreshKey={0} onComments={noop} onRevertTurn={null}
      generateMessage={async () => ""} forcePushDefault={false} notice={noop} onOpenFile={null} />);
    await act(async () => { await new Promise((done) => setTimeout(done, 0)); });
    expect(host.querySelector(".review-empty p")!.textContent).toBe("There is no repository here to compare.");
    expect([...host.querySelectorAll(".review-empty button")].map((button) => button.textContent)).toEqual(["Show the last turn"]);
    vi.restoreAllMocks();
  });

  it("draws the project search as a plain field with a glass (tracker #961)", () => {
    show(<StartRow mode="local" onMode={noop} nodes={[]} onNode={noop} onLocation={noop} projects={[]} project={null} folder="/w" onChoose={noop} onNewProject={noop} onAddFolder={noop} />);
    click(".project-chip");
    const field = host.querySelector(".project-menu .menu-search")!;
    expect([...field.children].map((child) => child.matches(".icon-search") || child.getAttribute("role"))).toEqual([true, "searchbox"]);
  });

  it("gives the place menu icons and a tick on the current place", () => {
    show(<StartRow mode="worktree" onMode={noop} nodes={[{ name: "attic", choice: "a" }]} onNode={noop} onLocation={noop} projects={[]} project={null} folder="/w" onChoose={noop} onNewProject={noop} onAddFolder={noop} />);
    click(".location-chip");
    const rows = [...host.querySelectorAll(".location-menu > button")];
    expect(rows.map((row) => row.textContent)).toEqual(["Local", "Worktree", "Node: attic"]);
    expect(rows.every((row) => row.firstElementChild!.matches(".icon-svg"))).toBe(true);
    expect(rows.map((row) => row.querySelector(".picker-check") !== null)).toEqual([false, true, false]);
  });
});

describe("the account menu's head", () => {
  const menu = (name: string, line: string | null) => (
    <AvatarMenu initial="A" name={name} line={line} settingsKey="" shortcutsKey="" onSettings={noop} onShortcuts={noop} onWhatsNew={noop} onGuide={noop} onLogOut={null} label="Account" />
  );
  it("shows the avatar, the name and a quieter second line only when there is one", () => {
    show(menu("ann", "Signed in as ann (admin)"));
    click(".avatar-button");
    const head = host.querySelector(".account-head")!;
    expect([...head.children].map((child) => child.textContent)).toEqual(["A", "ann", "Signed in as ann (admin)"]);
    show(menu("Not signed in", null));
    expect(host.querySelector(".account-head .account-detail")).toBeNull();
    expect(host.querySelector(".account-name")!.textContent).toBe("Not signed in");
  });
});
