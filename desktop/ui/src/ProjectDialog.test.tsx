// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ProjectDialog } from "./ProjectDialog";
import type { Project } from "./protocol/v2/Project";
import type { RpcClient } from "./rpc";

const bridgeMock = vi.hoisted(() => ({ desktop: false }));
vi.mock("./bridge", () => ({
  chooseFolder: vi.fn(),
  knowledge: { available: () => bridgeMock.desktop, list: vi.fn(async () => []), add: vi.fn(), remove: vi.fn() },
}));
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type DialogProps = Parameters<typeof ProjectDialog>[0];
const SAMPLE: Project = {
  id: "p1", name: "Alpha", roots: [{ path: "/work/alpha" }, { path: "/work/beta" }],
  metadata: { "ragon.instructions": "Be brief" }, position: 0, createdAt: 1, updatedAt: 2, recencyAt: null,
};
let host: HTMLDivElement;
let root: Root;
let request: ReturnType<typeof vi.fn>;
beforeEach(() => {
  vi.clearAllMocks();
  bridgeMock.desktop = false;
  request = vi.fn(async () => ({ project: SAMPLE }));
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});
function renderDialog(overrides: Partial<DialogProps> = {}): DialogProps {
  const props: DialogProps = {
    client: { request } as unknown as RpcClient, project: null, folder: null,
    onSaved: vi.fn(), onClose: vi.fn(), notice: vi.fn(), ...overrides,
  };
  act(() => root.render(<ProjectDialog {...props} />));
  return props;
}
function button(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === label);
  if (!found) throw new Error(`no button ${label}`);
  return found;
}
function field(label: string): HTMLInputElement | HTMLTextAreaElement {
  const found = host.querySelector<HTMLInputElement | HTMLTextAreaElement>(`[aria-label="${label}"]`);
  if (!found) throw new Error(`no field ${label}`);
  return found;
}
function type(label: string, value: string): void {
  const el = field(label);
  const proto = el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")?.set?.call(el, value);
    el.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
describe("ProjectDialog", () => {
  it("renders an empty new project", () => {
    renderDialog();
    expect(host.querySelector("h2")?.textContent).toBe("New project");
    expect(host.textContent).toContain("No folders.");
    expect(host.textContent).toContain("Knowledge files are added in the desktop app.");
    expect(button("Create project")).toBeTruthy();
  });

  it("prefills an edited project with primary marker", () => {
    renderDialog({ project: SAMPLE });
    expect(host.querySelector("h2")?.textContent).toBe("Edit project");
    expect(field("Project name").value).toBe("Alpha");
    expect(field("Project instructions").value).toBe("Be brief");
    expect(host.querySelectorAll(".project-folders li")).toHaveLength(2);
    expect(host.querySelector(".planned-note")?.textContent).toContain("primary");
  });

  it("names a new project from its first folder and lists files on desktop", async () => {
    bridgeMock.desktop = true;
    renderDialog({ folder: "/work/gamma" });
    expect(field("Project name").value).toBe("gamma");
    expect(host.textContent).toContain("Save the project first");
  });

  it("makes a folder primary and removes one", () => {
    renderDialog({ project: SAMPLE });
    act(() => button("Make primary").click());
    expect(host.querySelector(".project-folders code")?.textContent).toBe("/work/beta");
    act(() => (host.querySelector('[aria-label="Remove /work/beta"]') as HTMLButtonElement).click());
    expect(host.querySelectorAll(".project-folders li")).toHaveLength(1);
  });

  it("refuses a blank name through notice", async () => {
    const props = renderDialog();
    await act(async () => button("Create project").click());
    expect(props.notice).toHaveBeenCalledWith("Give the project a name.");
    expect(request).not.toHaveBeenCalled();
  });

  it("creates a project including a typed folder", async () => {
    const props = renderDialog();
    type("Project name", " Delta ");
    type("Folder to add", "/work/delta");
    await act(async () => button("Create project").click());
    const [method, params] = request.mock.calls[0] as [string, { name: string; roots: { path: string }[] }];
    expect(method).toBe("project/create");
    expect(params.name).toBe("Delta");
    expect(params.roots).toEqual([{ path: "/work/delta" }]);
    expect(props.onSaved).toHaveBeenCalledWith(SAMPLE);
  });

  it("updates an existing project and reports failures", async () => {
    request.mockRejectedValueOnce(new Error("boom"));
    const props = renderDialog({ project: SAMPLE });
    await act(async () => button("Save").click());
    expect(request.mock.calls[0]?.[0]).toBe("project/update");
    expect(props.notice).toHaveBeenCalledWith(expect.any(Error));
    expect(props.onSaved).not.toHaveBeenCalled();
  });

  it("closes from Cancel and Close", () => {
    const props = renderDialog();
    act(() => button("Cancel").click());
    act(() => (host.querySelector('[aria-label="Close"]') as HTMLButtonElement).click());
    expect(props.onClose).toHaveBeenCalledTimes(2);
  });});
