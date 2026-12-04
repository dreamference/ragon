// The row above a new chat's composer (APP_UI_MATCH R2, R3): the project chip with its popover
// (search, the projects, New project) and the location chip. A project with no folder says so here,
// with a button that opens Edit project. Names follow the Codex app; the words around them are ours.

import { useState } from "react";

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
export function projectChipName(project: StartProject | null, folder: string): string {
  if (project) return project.name;
  const last = folder.split(/[\\/]/).filter(Boolean).pop();
  return last ?? "Choose project";
}

/** The rows of the location menu (rule 25): Local, Worktree (only where git is there), then one row per other node. Never "Cloud". */
export function locationRows(opts: { worktree: boolean; nodes: StartNode[] }): { id: string; label: string }[] {
  return [
    { id: "local", label: "Local" },
    ...(opts.worktree ? [{ id: "worktree", label: "Worktree" }] : []),
    ...opts.nodes.map((node) => ({ id: `node:${node.choice}`, label: `Node: ${node.name}` })),
  ];
}

/** The chip's word for the chosen place. */
export function locationLabel(mode: "local" | "worktree"): string {
  return mode === "worktree" ? "Worktree" : "Local";
}

/** The three ideas shown under the empty composer on Home; picking one writes it into the box. */
export const HOME_SUGGESTIONS: { label: string; prompt: string }[] = [
  { label: "Explain this codebase", prompt: "Explain how this codebase is organised and where to start reading." },
  { label: "Find and fix a bug", prompt: "Look for a likely bug in the code I am working on and fix it." },
  { label: "Write tests", prompt: "Write tests for the code that has none, and run them." },
];

export interface StartNode {
  name: string;
  choice: string;
}

export function HomeSuggestions(props: { onPick: (prompt: string) => void }) {
  return (
    <div className="home-suggestions" role="group" aria-label="Suggestions">
      {HOME_SUGGESTIONS.map((item) => <button key={item.label} className="suggestion" onClick={() => props.onPick(item.prompt)}>{item.label}</button>)}
    </div>
  );
}

export function StartRow(props: {
  /** The new chat's place: null hides the Local / Worktree rows (no git here). */
  mode: "local" | "worktree" | null;
  onMode: (mode: "local" | "worktree") => void;
  /** The other nodes this client could use; picking one switches the app to it. */
  nodes: StartNode[];
  onNode: (choice: string) => void;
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
  const shown = matchProjects(props.projects, query);
  const close = () => { setMenu(null); setQuery(""); };
  return (
    <div className="start-row">
      <span className="picker-anchor">
        <button className="chip project-chip" aria-haspopup="menu" aria-expanded={menu === "project"} aria-label={projectChipName(props.project, props.folder)}
          onClick={() => (menu === "project" ? close() : setMenu("project"))}>
          <Icon name="folderTree" size={12} /><span className="chip-label">{projectChipName(props.project, props.folder)}</span><Icon name="chevronDown" size={12} />
        </button>
        {menu === "project" ? (
          <div className="picker project-menu" role="menu" aria-label="Projects" onKeyDown={(event) => event.key === "Escape" && close()}>
            <input type="search" role="searchbox" autoFocus aria-label="Search projects" placeholder="Search projects" value={query} onChange={(event) => setQuery(event.target.value)} />
            {shown.length === 0 ? <p className="empty small">{props.projects.length === 0 ? "No projects yet." : "Nothing matches."}</p> : null}
            {shown.map((project) => (
              <button key={project.id} role="menuitemradio" aria-checked={project.id === props.project?.id} onClick={() => { close(); props.onChoose(project.id); }}>
                <span className="picker-name">{project.name}</span>
              </button>
            ))}
            {props.onNewTaskInFolder ? (
              <button role="menuitem" onClick={() => { close(); props.onNewTaskInFolder?.(); }}><Icon name="folder" size={12} /> New task in a folder…</button>
            ) : null}
            <button role="menuitem" onClick={() => { close(); props.onNewProject(); }}><Icon name="plus" size={12} /> New project</button>
          </div>
        ) : null}
      </span>
      <span className="picker-anchor">
        <button className="chip location-chip" aria-haspopup="menu" aria-expanded={menu === "location"} onClick={() => (menu === "location" ? close() : setMenu("location"))}>
          <Icon name={props.mode === "worktree" ? "gitFork" : "monitor"} size={12} /><span className="chip-label">{locationLabel(props.mode ?? "local")}</span><Icon name="chevronDown" size={12} />
        </button>
        {menu === "location" ? (
          <div className="picker location-menu" role="menu" aria-label="Work in" onKeyDown={(event) => event.key === "Escape" && close()}>
            <h3>Work in</h3>
            {locationRows({ worktree: props.mode !== null, nodes: props.nodes }).map((row) => (
              <button key={row.id} role="menuitemradio" aria-checked={row.id === (props.mode ?? "local")}
                onClick={() => { close(); if (row.id.startsWith("node:")) props.onNode(row.id.slice(5)); else props.onMode(row.id as "local" | "worktree"); }}>{row.label}</button>
            ))}
          </div>
        ) : null}
      </span>
      {(props.project ? !props.project.hasFolder : !props.folder) && props.needsFiles ? (
        <span className="start-note" role="status">
          This needs files: choose a folder to work in.
          <button className="link-button" onClick={props.onAddFolder}>Add folder</button>
        </span>
      ) : null}
    </div>
  );
}
