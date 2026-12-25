// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AddMenu, PermissionPicker } from "./ComposerView";
import { loadAdminLocale } from "./i18n";
import { DesktopLanguage } from "./i18n/desktop";
import { FirstSteps } from "./SidebarParts";
import { permissionChoices } from "./store";
import { NewTabMenu } from "./TabArea";
import { StartRow, locationLabel, locationRows, matchProjects, projectChipName, withOlderTasks, type StartProject } from "./StartRow";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); });

const alpha: StartProject = { id: "p1", name: "Alpha Project", hasFolder: true };
const beta: StartProject = { id: "p2", name: "Beta", hasFolder: false };

type Props = Parameters<typeof StartRow>[0];
function props(over: Partial<Props> = {}): Props {
  return {
    mode: "local", onMode: vi.fn(), nodes: [], onNode: vi.fn(), onLocation: vi.fn(), projects: [alpha, beta], project: null, folder: "",
    onChoose: vi.fn(), onNewProject: vi.fn(), onAddFolder: vi.fn(), ...over,
  };
}
function render(p: Props): void { act(() => root.render(<StartRow {...p} />)); }
function click(el: Element | null): void { act(() => { (el as HTMLElement).click(); }); }
function item(label: string): HTMLElement {
  const found = Array.from(host.querySelectorAll("button")).find((b) => b.textContent?.includes(label));
  if (!found) throw new Error(`no button ${label}`);
  return found;
}

describe("helpers", () => {
  it("matchProjects filters case-insensitively and keeps all on empty query", () => {
    expect(matchProjects([alpha, beta], " ALPHA ")).toEqual([alpha]);
    expect(matchProjects([alpha, beta], "  ")).toEqual([alpha, beta]);
  });
  it("projectChipName prefers project, then the folder's last part", () => {
    expect(projectChipName(alpha, "/x/y")).toBe("Alpha Project");
    expect(projectChipName(null, "/x/work/")).toBe("work");
    expect(projectChipName(null, "C:\\a\\b")).toBe("b");
    expect(projectChipName(null, "")).toBe("Choose project");
  });
  it("locationRows lists Local, Worktree only with git, cloud environments when provided, then nodes", () => {
    const nodes = [{ name: "Box", choice: "box-1" }];
    expect(locationRows({ worktree: true, nodes }).map((r) => r.id)).toEqual(["local", "worktree", "node:box-1"]);
    expect(locationRows({ worktree: false, nodes: [] }).map((r) => r.label)).toEqual(["Local"]);
    expect(
      locationRows({
        worktree: true,
        nodes,
        cloudEnvironments: [{ id: "env_1", label: "Spark Cloud" }],
      }).map((r) => r.label),
    ).toEqual(["Local", "Worktree", "Cloud: Spark Cloud", "Node: Box"]);
    expect(locationLabel("worktree")).toBe("Worktree");
    expect(locationLabel("local")).toBe("Local");
    expect(locationLabel("cloud", { id: "env_1", label: "Spark Cloud" })).toBe("Cloud: Spark Cloud");
  });
});

describe("withOlderTasks", () => {
  const row = (id: string) => ({ id, title: id, environmentLabel: "", status: "completed" as const });
  const ids = (list: { tasks: { id: string }[] }) => list.tasks.map((task) => task.id);
  it("adds the next page once, and shows a task that moved between pages once", () => {
    const first = { tasks: [row("c"), row("b")], cursor: "2" };
    const second = { tasks: [row("b"), row("a")], cursor: null };
    const both = withOlderTasks(first, "2", second);
    expect([ids(both), both.cursor]).toEqual([["c", "b", "a"], null]);
    expect(withOlderTasks(both, "2", second)).toBe(both);
    expect(withOlderTasks({ tasks: [], cursor: null }, "2", second)).toEqual({ tasks: [], cursor: null });
  });
});

describe("StartRow", () => {
  it("offers cloud environments only when provided and selects the chosen environment", () => {
    const onCloudEnvironment = vi.fn();
    const env = { id: "env_spark", label: "Spark Cloud" };
    render(props({ cloudEnvironments: [env], onCloudEnvironment }));
    click(host.querySelector(".location-chip"));
    click(item("Cloud: Spark Cloud"));
    expect(onCloudEnvironment).toHaveBeenCalledWith(env);

    render(props({ mode: "cloud", cloudEnvironment: env, cloudEnvironments: [env], needsFiles: true }));
    expect(host.querySelector(".location-chip")?.textContent).toContain("Cloud: Spark Cloud");
    expect(host.querySelector("[role=status]")).toBeNull();
  });
  it("says in the location menu why there is no cloud environment", () => {
    render(props({ cloudError: "Cloud is not available: Not signed in. Sign in to your Ragon node first." }));
    expect(host.textContent).not.toContain("Cloud is not available");
    click(host.querySelector(".location-chip"));
    const menu = host.querySelector(".location-menu");
    expect(menu?.querySelector("[role=status]")?.textContent).toBe("Cloud is not available: Not signed in. Sign in to your Ragon node first.");
    expect(menu?.querySelectorAll("[role=menuitemradio]").length).toBe(2);
    render(props({ cloudError: null }));
    expect(host.querySelector(".location-menu [role=status]")).toBeNull();
  });
  it("lists earlier cloud tasks and opens the chosen one", () => {
    const onCloudTask = vi.fn();
    const task = { id: "task_1", title: "Fix the retry", environmentLabel: "Spark Cloud", status: "completed" as const };
    render(props({ cloudTasks: [task], onCloudTask }));
    click(host.querySelector(".location-chip"));
    expect(item("Fix the retry").textContent).toContain("Spark Cloud · Completed");
    click(item("Fix the retry"));
    expect(onCloudTask).toHaveBeenCalledWith(task);
    expect(host.querySelector(".location-menu")).toBeNull();
    render(props({ cloudTasks: [] }));
    click(host.querySelector(".location-chip"));
    expect(host.querySelector(".location-menu")?.textContent).not.toContain("Cloud tasks");
  });
  it("asks for older cloud tasks in the open menu, only while there are some", () => {
    const onMoreCloudTasks = vi.fn();
    const task = { id: "task_1", title: "Fix the retry", environmentLabel: "Spark Cloud", status: "completed" as const };
    render(props({ cloudTasks: [task], onMoreCloudTasks }));
    click(host.querySelector(".location-chip"));
    click(item("Show older cloud tasks"));
    expect(onMoreCloudTasks).toHaveBeenCalledTimes(1);
    expect(host.querySelector(".location-menu")).not.toBeNull();
    render(props({ cloudTasks: [task], onMoreCloudTasks: null }));
    expect(host.querySelector(".location-menu")?.textContent).not.toContain("Show older cloud tasks");
  });
  it("shows chip names and the menus are closed at first", () => {
    render(props());
    expect(host.querySelector(".project-chip")?.textContent).toContain("Choose project");
    expect(host.querySelector(".location-chip")?.textContent).toContain("Local");
    expect(host.querySelector("[role=menu]")).toBeNull();
  });
  it("chooses a project, filters, and reports the empty states", () => {
    const p = props();
    render(p);
    click(host.querySelector(".project-chip"));
    expect(host.querySelectorAll("[role=menuitemradio]").length).toBe(2);
    click(item("Beta"));
    expect(p.onChoose).toHaveBeenCalledWith("p2");
    expect(host.querySelector("[role=menu]")).toBeNull();
    render(props({ projects: [] }));
    click(host.querySelector(".project-chip"));
    expect(host.textContent).toContain("No projects found");
  });
  it("offers New task in a folder only when given, and calls New project", () => {
    const onNewTaskInFolder = vi.fn();
    const p = props({ onNewTaskInFolder });
    render(p);
    click(host.querySelector(".project-chip"));
    click(item("New task in a folder"));
    expect(onNewTaskInFolder).toHaveBeenCalled();
    click(host.querySelector(".project-chip"));
    click(item("New project"));
    expect(p.onNewProject).toHaveBeenCalled();
  });
  it("location menu picks a mode or a node", () => {
    const p = props({ nodes: [{ name: "Box", choice: "box-1" }] });
    render(p);
    click(host.querySelector(".location-chip"));
    click(item("Worktree"));
    expect(p.onMode).toHaveBeenCalledWith("worktree");
    click(host.querySelector(".location-chip"));
    click(item("Node: Box"));
    expect(p.onNode).toHaveBeenCalledWith("box-1");
  });
  it("asks for the nodes when the location menu opens, not before or on closing", () => {
    const p = props();
    render(p);
    expect(p.onLocation).not.toHaveBeenCalled();
    click(host.querySelector(".location-chip"));
    click(host.querySelector(".location-chip"));
    expect(p.onLocation).toHaveBeenCalledTimes(1);
  });
  it("hides Worktree when mode is null", () => {
    render(props({ mode: null }));
    click(host.querySelector(".location-chip"));
    expect(host.textContent).not.toContain("Worktree");
  });
  it("asks for a folder only when files are needed and none is set", () => {
    const p = props({ needsFiles: true });
    render(p);
    expect(host.querySelector("[role=status]")).not.toBeNull();
    click(item("Add folder"));
    expect(p.onAddFolder).toHaveBeenCalled();
    render(props({ needsFiles: true, project: alpha }));
    expect(host.querySelector("[role=status]")).toBeNull();
    render(props({ needsFiles: false }));
    expect(host.querySelector("[role=status]")).toBeNull();
  });
});

describe("the start screen in the chosen language", () => {
  const every = () => [...host.querySelectorAll("*")].flatMap((node) =>
    [node.getAttribute("aria-label"), node.getAttribute("title"), node.getAttribute("placeholder"), ...[...node.childNodes].filter((child) => child.nodeType === 3).map((child) => child.textContent)])
    .filter((text): text is string => Boolean(text?.trim()));
  const parts = (locale: "pt" | null) => act(() => root.render(
    <DesktopLanguage.Provider value={locale}>
      <StartRow {...props({ projects: [], needsFiles: true, onNewTaskInFolder: vi.fn() })} />
      <PermissionPicker choices={permissionChoices([], false, true)} value=":workspace" onChange={vi.fn()} onLearn={vi.fn()} />
      <AddMenu onAttach={vi.fn()} onWorkInProject={vi.fn()} incognito={{ on: true, toggle: vi.fn() }} plan={true} onTogglePlan={vi.fn()} plugins={[]} />
      <NewTabMenu terminal={null} preview={vi.fn()} />
      <FirstSteps onClose={vi.fn()} steps={[{ id: "ask", label: "", done: true, run: vi.fn() }, { id: "work", label: "", done: false, run: vi.fn() }]} />
    </DesktopLanguage.Provider>));

  it("leaves no English in the project, location, permission and add menus or in First steps", async () => {
    await loadAdminLocale("pt");
    parts(null);
    for (const chip of [".project-chip", ".permission-chip", ".add-button"]) click(host.querySelector(chip));
    const english = new Set(every());
    click(host.querySelector(".location-chip"));
    every().forEach((text) => english.add(text));
    for (const text of ["Choose project", "Search projects", "Work in", "Local", "Change permissions: Ask for approval", "Plan mode", " (on)", "First steps", "1 of 2", "New tab"]) expect(english).toContain(text);

    parts("pt");
    const portuguese = every();
    click(host.querySelector(".project-chip"));
    portuguese.push(...every());
    expect(english).toContain("Worktree");
    expect(portuguese.filter((text) => english.has(text))).toEqual([]);
    for (const text of ["Escolher projeto", "Pesquisar projetos", "Trabalhar em", "Este computador", "Árvore de trabalho", "Alterar permissões: Pedir aprovação", "Modo de plano", "Primeiros passos", "1 de 2", "Nova aba"]) expect(portuguese).toContain(text);
  });
});
