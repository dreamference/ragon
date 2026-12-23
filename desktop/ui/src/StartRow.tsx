// The row above a new chat's composer (APP_UI_MATCH R2, R3): the project chip with its popover
// (search, the projects, New project) and the location chip. A project with no folder says so here,
// with a button that opens Edit project. Names follow the Codex app; the words around them are ours.

import { useState } from "react";

import type { CloudTaskRow, CloudTasksAnswer } from "./bridge";
import { cloudStatusLabel } from "./CloudTaskView";
import { PickerCheck } from "./ComposerView";
import { useDesktopText } from "./i18n/desktop";
import { Icon } from "./icons";

export interface StartProject {
  id: string;
  name: string;
  hasFolder: boolean;
}

/** Projects whose name contains the query, case-insensitively; an empty query keeps all. */
export function matchProjects<T extends { name: string }>(projects: T[], query: string): T[] {
  const needle = query.trim().toLowerCase();
  return needle ? projects.filter((project) => project.name.toLowerCase().includes(needle)) : projects;
}

/** What the project chip reads: the project's name, else the folder's last part, else "Choose project". */
export function projectChipName(project: StartProject | null, folder: string, choose = "Choose project"): string {
  if (project) return project.name;
  const last = folder.split(/[\\/]/).filter(Boolean).pop();
  return last ?? choose;
}

export interface StartCloudEnvironment {
  id: string;
  label: string;
}

/**
 * The rows of the location menu: Local, Worktree (only where git is there), cloud execution
 * environments (only when `[features] remote_sessions` is on), then one row per other node.
 */
export function locationRows(opts: {
  worktree: boolean;
  nodes: StartNode[];
  cloudEnvironments?: StartCloudEnvironment[];
}): { id: string; label: string }[] {
  return [
    { id: "local", label: "Local" },
    ...(opts.worktree ? [{ id: "worktree", label: "Worktree" }] : []),
    ...(opts.cloudEnvironments ?? []).map((env) => ({ id: `cloud:${env.id}`, label: `Cloud: ${env.label}` })),
    ...opts.nodes.map((node) => ({ id: `node:${node.choice}`, label: `Node: ${node.name}` })),
  ];
}

/** The chip's word for the chosen place. */
export function locationLabel(
  mode: "local" | "worktree" | "cloud",
  cloudEnvironment?: StartCloudEnvironment | null,
): string {
  if (mode === "worktree") return "Worktree";
  if (mode === "cloud") return cloudEnvironment ? `Cloud: ${cloudEnvironment.label}` : "Cloud";
  return "Local";
}

/** The cloud tasks the location menu shows, and where the primary's older ones start. */
export type CloudTaskList = Pick<CloudTasksAnswer, "tasks" | "cursor">;
export const NO_CLOUD_TASKS: CloudTaskList = { tasks: [], cursor: null };

/**
 * `list` with the page `more` that was asked for at `asked`. A page for another place is dropped (asked
 * for twice, or the list was read anew); a task that moved to this page, because newer ones came, is shown once.
 */
export function withOlderTasks(list: CloudTaskList, asked: string | null, more: CloudTaskList): CloudTaskList {
  if (list.cursor !== asked) return list;
  const shown = new Set(list.tasks.map((task) => task.id));
  return { tasks: [...list.tasks, ...more.tasks.filter((task) => !shown.has(task.id))], cursor: more.cursor };
}

export interface StartNode {
  name: string;
  choice: string;
}

export function StartRow(props: {
  /** The new chat's place: null hides the Local / Worktree rows unless `worktree` or cloud options say otherwise. */
  mode: "local" | "worktree" | "cloud" | null;
  /** Whether a git repository is open for a local worktree; defaults to `mode !== null`. */
  worktree?: boolean;
  onMode: (mode: "local" | "worktree") => void;
  /** Cloud execution environments offered by the primary node when `[features] remote_sessions` is on. */
  cloudEnvironments?: StartCloudEnvironment[];
  cloudEnvironment?: StartCloudEnvironment | null;
  onCloudEnvironment?: (environment: StartCloudEnvironment) => void;
  /** The user's earlier cloud tasks, newest first; picking one opens it again. */
  cloudTasks?: CloudTaskRow[];
  onCloudTask?: (task: CloudTaskRow) => void;
  /** Asks for the next, older cloud tasks; null when `cloudTasks` holds them all. */
  onMoreCloudTasks?: (() => void) | null;
  /** Why the cloud environments or tasks are missing; null when the primary answered. */
  cloudError?: string | null;
  /** The other nodes this client could use; picking one switches the app to it. */
  nodes: StartNode[];
  onNode: (choice: string) => void;
  /** The location menu is opening: the time to look for `nodes` and cloud environments. */
  onLocation: () => void;
  projects: StartProject[];
  project: StartProject | null;
  folder: string;
  onChoose: (id: string) => void;
  onNewProject: () => void;
  onNewTaskInFolder?: () => void;
  onAddFolder: () => void;
  /** The draft reads as a task that needs files (projects.ts looksLikeFilesTask): only then is a folder asked for. */
  needsFiles?: boolean;
}) {
  const [menu, setMenu] = useState<"project" | "location" | null>(null);
  const [query, setQuery] = useState("");
  const { text, shared } = useDesktopText();
  const chipName = projectChipName(props.project, props.folder, text("chooseProject"));
  const shown = matchProjects(props.projects, query);
  const close = () => { setMenu(null); setQuery(""); };
  const activeMode = props.mode ?? "local";
  const canWorktree = props.worktree ?? props.mode !== null;
  const activeRowId = activeMode === "cloud" && props.cloudEnvironment ? `cloud:${props.cloudEnvironment.id}` : activeMode;
  return (
    <div className="start-row">
      <span className="picker-anchor">
        <button className="chip project-chip" aria-haspopup="menu" aria-expanded={menu === "project"} aria-label={chipName}
          onClick={() => (menu === "project" ? close() : setMenu("project"))}>
          <Icon name="folderTree" size={16} /><span className="chip-label">{chipName}</span><Icon name="chevronDown" size={12} />
        </button>
        {menu === "project" ? (
          <div className="picker project-menu" role="menu" aria-label={text("projects")} onKeyDown={(event) => event.key === "Escape" && close()}>
            <label className="menu-search"><Icon name="search" size={16} /><input type="search" role="searchbox" autoFocus aria-label={text("searchProjects")} placeholder={text("searchProjects")} value={query} onChange={(event) => setQuery(event.target.value)} /></label>
            {shown.length === 0 ? <p className="empty none-found">{text(props.projects.length === 0 ? "noProjectsFound" : "noMatches")}</p> : null}
            {shown.map((project) => (
              <button key={project.id} role="menuitemradio" aria-checked={project.id === props.project?.id} onClick={() => { close(); props.onChoose(project.id); }}>
                <Icon name="folderTree" /><span className="picker-name">{project.name}</span><PickerCheck on={project.id === props.project?.id} />
              </button>
            ))}
            {props.onNewTaskInFolder ? (
              <button role="menuitem" onClick={() => { close(); props.onNewTaskInFolder?.(); }}><Icon name="folder" />{text("newTaskInFolder")}</button>
            ) : null}
            <button role="menuitem" onClick={() => { close(); props.onNewProject(); }}><Icon name="plus" />{shared("app.projectText.newTitle")}</button>
          </div>
        ) : null}
      </span>
      <span className="picker-anchor">
        <button className="chip location-chip" aria-haspopup="menu" aria-expanded={menu === "location"} onClick={() => { if (menu === "location") close(); else { setMenu("location"); props.onLocation(); } }}>
          <Icon name={activeMode === "worktree" ? "gitFork" : activeMode === "cloud" ? "globe" : "monitor"} size={16} /><span className="chip-label">{activeMode === "local" ? text("local") : activeMode === "worktree" ? text("worktree") : locationLabel(activeMode, props.cloudEnvironment)}</span><Icon name="chevronDown" size={12} />
        </button>
        {menu === "location" ? (
          <div className="picker location-menu" role="menu" aria-label={text("workIn")} onKeyDown={(event) => event.key === "Escape" && close()}>
            <h3>{text("workIn")}</h3>
            {locationRows({ worktree: canWorktree, nodes: props.nodes, cloudEnvironments: props.cloudEnvironments }).map((row) => (
              <button key={row.id} role="menuitemradio" aria-checked={row.id === activeRowId}
                onClick={() => {
                  close();
                  if (row.id.startsWith("node:")) {
                    props.onNode(row.id.slice(5));
                  } else if (row.id.startsWith("cloud:")) {
                    const id = row.id.slice(6);
                    const env = (props.cloudEnvironments ?? []).find((entry) => entry.id === id);
                    if (env) props.onCloudEnvironment?.(env);
                  } else {
                    props.onMode(row.id as "local" | "worktree");
                  }
                }}>
                <Icon name={row.id === "worktree" ? "gitFork" : row.id === "local" ? "monitor" : "globe"} />{row.id === "local" ? text("local") : row.id === "worktree" ? text("worktree") : row.label}<PickerCheck on={row.id === activeRowId} /></button>
            ))}
            {props.cloudTasks?.length || props.onMoreCloudTasks ? (
              <>
                <h3>Cloud tasks</h3>
                {(props.cloudTasks ?? []).map((task) => (
                  <button key={task.id} role="menuitem" title={task.title} onClick={() => { close(); props.onCloudTask?.(task); }}>
                    <Icon name="globe" />
                    <span className="picker-text"><span className="picker-name">{task.title}</span><span className="picker-detail">{[task.environmentLabel, cloudStatusLabel(task.status)].filter(Boolean).join(" · ")}</span></span>
                  </button>
                ))}
                {props.onMoreCloudTasks ? <button role="menuitem" onClick={props.onMoreCloudTasks}><Icon name="chevronDown" />Show older cloud tasks</button> : null}
              </>
            ) : null}
            {props.cloudError ? <p className="empty none-found cloud-error" role="status">{props.cloudError}</p> : null}
          </div>
        ) : null}
      </span>
      {activeMode !== "cloud" && (props.project ? !props.project.hasFolder : !props.folder) && props.needsFiles ? (
        <span className="start-note" role="status">
          {text("needsFiles")}{" "}
          <button className="link-button" onClick={props.onAddFolder}>{text("addFolder")}</button>
        </span>
      ) : null}
    </div>
  );
}
