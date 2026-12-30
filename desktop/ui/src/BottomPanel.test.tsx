// @vitest-environment happy-dom
// The bottom panel's own controls, worked as a user works them: Stop on a running task and Hide, and the
// environment editor's Remove action, Add an action and Cancel. Each is followed to the call the panel makes
// to the window; the app's wiring of those calls to the server is not covered here.
import { readFileSync } from "node:fs";
import { SettingsForm } from "./admin/pages/settings/SettingsPage";
import { SwitchRow } from "./SettingRow";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { BottomPanel, EnvironmentEditor, type BottomPanelProps, type TaskView } from "./BottomPanel";
import type { EnvironmentAction, LocalEnvironment } from "./bridge";
import type { TerminalHub } from "./terminal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PROJECT = "/srv/ragon-projects/ann/fetcher";
const ACTIONS: EnvironmentAction[] = [
  { sourceIndex: 0, name: "Run", icon: "play", script: "npm start" },
  { sourceIndex: 2, name: "Tests", icon: "test", script: "npm test" },
  { sourceIndex: 3, name: "Deploy", icon: "build", script: "npm run deploy" },
];
const ENVIRONMENT: LocalEnvironment = { file: ".ragon/environments/app.toml", folder: ".ragon", name: "Fetcher", setup: "npm install", actions: ACTIONS };
/** A task as the panel lists it: still running, or ended with code 0. */
const task = (id: string, label: string, running: boolean): TaskView => ({ id, label, cwd: PROJECT, output: `$ ${label}\n`, running, code: running ? null : 0 });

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

/** A button by its text or its accessible name. */
function button(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === label || btn.getAttribute("aria-label") === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
}

/** A field by its accessible name. */
function field<T extends HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(label: string): T {
  const found = host.querySelector<T>(`[aria-label="${label}"]`);
  if (!found) throw new Error(`no field ${label}`);
  return found;
}

/** Types into a text field the way a keyboard does, so React sees the change. */
function type(label: string, value: string): void {
  const el = field<HTMLInputElement | HTMLTextAreaElement>(label);
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

/** What the editor's action rows hold in the field that ends in `part` (`Action 2 name`), row by row. */
function column(part: "name" | "icon" | "script"): string[] {
  return Array.from(host.querySelectorAll<HTMLInputElement | HTMLSelectElement>(`[aria-label^="Action "][aria-label$=" ${part}"]`), (el) => el.value);
}

describe("BottomPanel", () => {
  function renderPanel(tasks: TaskView[]): BottomPanelProps {
    // No terminal is open, so nothing in the panel reaches the hub.
    const props: BottomPanelProps = {
      tasks, terminals: [], hub: {} as unknown as TerminalHub, front: null,
      onNewTerminal: vi.fn(), onCloseTerminal: vi.fn(), onSendToThread: vi.fn(),
      environment: ENVIRONMENT, problems: [], project: PROJECT,
      onRun: vi.fn<(action: EnvironmentAction) => void>(), onStop: vi.fn<(id: string) => void>(),
      onClose: vi.fn<(id: string) => void>(), onEdit: vi.fn(), onHide: vi.fn(),
    };
    act(() => root.render(<BottomPanel {...props} />));
    return props;
  }

  it("bug #5812: settings and terminal controls have accessible names and descriptions", () => {
    renderPanel([task("job-1", "tests", false)]);
    const tablist = host.querySelector('[role="tablist"]')!;
    expect.soft(tablist.getAttribute("aria-label")).toBe("Terminal and task tabs");
    expect.soft(tablist.querySelector('[role="tab"]')?.textContent).toContain("tests");
    expect.soft(tablist.contains(button("New terminal"))).toBe(false);
    expect.soft(tablist.contains(button("Hide the bottom panel"))).toBe(false);

    act(() => root.render(<>
      <SettingsForm section="server" answer={{ fields: [], raw: "mode = true", note: "" }} />
      <SwitchRow title="Use a setting" note="Description of the setting" checked={false} onChange={() => {}} />
    </>));
    act(() => host.querySelector("summary")?.click());
    const rawLabel = host.querySelector("textarea")?.getAttribute("aria-labelledby");
    expect.soft(rawLabel && document.getElementById(rawLabel)?.textContent).toBe("Advanced: the settings file (read-only)");
    const note = host.querySelector("input.switch")?.getAttribute("aria-describedby");
    expect.soft(note && document.getElementById(note)?.textContent).toBe("Description of the setting");

    const phone = new DOMParser().parseFromString(readFileSync("../../ragon-rs/web/static/phone.html", "utf8"), "text/html");
    for (const [id, label] of [["say", "Message"], ["env", "Environment ID"], ["branch", "Branch"], ["prompt", "Prompt"]]) {
      expect.soft(phone.querySelector(`label[for="${id}"]`)?.textContent).toBe(label);
    }
  });

  it("stops the running task whose Stop was pressed: that task's id alone, and its tab stays until the server ends it (#3590)", () => {
    const props = renderPanel([task("job-1", "tests", false), task("job-2", "dev server", true), task("job-3", "lint", true)]);
    // A task that has ended offers Close, never Stop.
    expect(host.querySelector('[aria-label="Stop tests"]')).toBeNull();
    expect(host.querySelector('[aria-label="Close tests"]')).not.toBeNull();
    // The tab in front is the last one, lint; Stop is pressed in the tab of another.
    expect(host.querySelector('[role="tab"][aria-selected="true"]')?.textContent).toContain("lint");
    act(() => button("Stop dev server").click());
    expect(props.onStop).toHaveBeenCalledOnce();
    expect(props.onStop).toHaveBeenCalledWith("job-2");
    expect(props.onClose).not.toHaveBeenCalled();
    // Whether a task has ended is the server's to say: its tab is still there, still running.
    expect(host.querySelector('[aria-label="Stop dev server"]')).not.toBeNull();
    expect(host.querySelector('[aria-label="Close dev server"]')).toBeNull();
  });

  it("hides from its Hide button, which asks the window to hide the panel and does nothing else (#3593)", () => {
    const props = renderPanel([task("job-1", "tests", false), task("job-2", "dev server", true)]);
    act(() => button("Hide the bottom panel").click());
    expect(props.onHide).toHaveBeenCalledOnce();
    expect(props.onClose).not.toHaveBeenCalled();
    expect(props.onStop).not.toHaveBeenCalled();
  });
});

type EditorProps = Parameters<typeof EnvironmentEditor>[0];

describe("EnvironmentEditor", () => {
  function renderEditor(): EditorProps {
    const props: EditorProps = { project: PROJECT, initial: ENVIRONMENT, onSave: vi.fn(), onClose: vi.fn() };
    act(() => root.render(<EnvironmentEditor {...props} />));
    return props;
  }

  it("removes the action whose Remove was pressed, and it alone: the rest keep their order, take its number, and Save leaves it out (#3603)", () => {
    const props = renderEditor();
    act(() => button("Remove action 2").click());
    expect(column("name")).toEqual(["Run", "Deploy"]);
    expect(column("icon")).toEqual(["play", "build"]);
    expect(column("script")).toEqual(["npm start", "npm run deploy"]);
    // The row after it moves up a number.
    expect(field<HTMLInputElement>("Action 2 name").value).toBe("Deploy");
    expect(host.querySelector('[aria-label="Remove action 3"]')).toBeNull();
    act(() => button("Save").click());
    expect(props.onSave).toHaveBeenCalledOnce();
    expect(props.onSave).toHaveBeenCalledWith({ file: ENVIRONMENT.file, name: "Fetcher", setup: "npm install", actions: [ACTIONS[0], ACTIONS[2]] });
  });

  it("adds a blank action with the play icon after the last, and saves what is typed into it (#3600)", () => {
    const props = renderEditor();
    act(() => button("Add an action").click());
    expect(column("name")).toEqual(["Run", "Tests", "Deploy", ""]);
    expect(column("icon")).toEqual(["play", "test", "build", "play"]);
    expect(column("script")).toEqual(["npm start", "npm test", "npm run deploy", ""]);
    type("Action 4 name", "Lint");
    type("Action 4 script", "npm run lint");
    act(() => button("Save").click());
    expect(props.onSave).toHaveBeenCalledOnce();
    expect(props.onSave).toHaveBeenCalledWith({ file: ENVIRONMENT.file, name: "Fetcher", setup: "npm install", actions: [...ACTIONS, { name: "Lint", icon: "play", script: "npm run lint" }] });
  });

  it("closes from Cancel with nothing saved, once: the click does not also reach the backdrop behind the dialog (#3597)", () => {
    const props = renderEditor();
    type("Action 1 script", "npm start --silent");
    expect(column("script")).toEqual(["npm start --silent", "npm test", "npm run deploy"]);
    act(() => button("Cancel").click());
    expect(props.onClose).toHaveBeenCalledOnce();
    expect(props.onSave).not.toHaveBeenCalled();
  });
});
