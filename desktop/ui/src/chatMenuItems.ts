// The chat header's "…" menu (spec DREAMFERENCE_APP_UI_MATCH R23): Codex's entries first, in its
// order, each with its key; ours (what Codex has no counterpart for) after a separator. Pure: the
// page passes what the open chat allows and what each entry does.

export interface ChatMenuEntry {
  /** Stable name, used by tests and as the React key. */
  id: string;
  label: string;
  /** The action whose key is shown at the right (keymap.json). */
  action?: string;
  run?: (trigger?: HTMLButtonElement | null) => void;
  /** A submenu. */
  children?: ChatMenuEntry[];
  danger?: boolean;
  /** Draw a separator before this entry. */
  separator?: boolean;
}

export interface ChatMenuContext {
  pinned: boolean;
  /** Where this chat runs, to copy; null when it has none. */
  cwd: string | null;
  /** The app can open a chat in a window of its own. */
  canPopOut: boolean;
  /** Ask chats can continue in a project. */
  canContinue: boolean;
  sections: { id: string; name: string }[];
  inSection: boolean;
  /** Projects this chat could move to, and whether it is in one now. */
  projects: { id: string; name: string }[];
  inProject: boolean;
  on: {
    rename(): void;
    pin(): void;
    sideChat(): void;
    fork(): void;
    schedule(): void;
    copyLink(): void;
    copyFolder(): void;
    copyId(): void;
    openWindow(): void;
    archive(): void;
    markUnread(): void;
    recap(): void;
    export(trigger?: HTMLButtonElement | null): void;
    continueInProject(): void;
    toSection(id: string | "new" | null): void;
    toProject(id: string | null): void;
    remove(): void;
  };
}

/** The menu's entries, Codex's eight first. */
export function chatMenuEntries(ctx: ChatMenuContext): ChatMenuEntry[] {
  const on = ctx.on;
  const entries: ChatMenuEntry[] = [
    { id: "rename", label: "Rename", action: "renameChat", run: on.rename },
    { id: "pin", label: ctx.pinned ? "Unpin" : "Pin", action: "pinChat", run: on.pin },
    { id: "side-chat", label: "New side chat", action: "sideChat", run: on.sideChat },
    { id: "fork", label: "Fork", children: [{ id: "fork-copy", label: "Into a copy of this chat", run: on.fork }] },
    { id: "schedule", label: "Add scheduled task…", run: on.schedule },
    {
      id: "copy", label: "Copy",
      children: [
        { id: "copy-link", label: "Copy link", run: on.copyLink },
        ...(ctx.cwd ? [{ id: "copy-folder", label: "Copy working directory", run: on.copyFolder }] : []),
        { id: "copy-id", label: "Copy chat ID", run: on.copyId },
      ],
    },
    ...(ctx.canPopOut ? [{ id: "new-window", label: "Open in new window", run: on.openWindow }] : []),
    { id: "archive", label: "Archive", action: "archiveChat", run: on.archive },
    { id: "mark-unread", label: "Mark unread", run: on.markUnread, separator: true },
    { id: "recap", label: "Recap in a saved copy", run: on.recap },
    { id: "export", label: "Export…", run: on.export },
  ];
  if (ctx.canContinue) entries.push({ id: "continue", label: "Continue in a project…", run: on.continueInProject });
  if (ctx.sections.length || !ctx.canContinue) {
    entries.push({
      id: "section", label: "Move to a section",
      children: [
        ...ctx.sections.map((section) => ({ id: `section-${section.id}`, label: section.name, run: () => on.toSection(section.id) })),
        { id: "section-new", label: "A new section…", run: () => on.toSection("new") },
        ...(ctx.inSection ? [{ id: "section-none", label: "Out of its section", run: () => on.toSection(null) }] : []),
      ],
    });
  }
  if (ctx.projects.length || ctx.inProject) {
    entries.push({
      id: "project", label: "Move to a project",
      children: [
        ...ctx.projects.map((project) => ({ id: `project-${project.id}`, label: project.name, run: () => on.toProject(project.id) })),
        ...(ctx.inProject ? [{ id: "project-none", label: "Out of its project", run: () => on.toProject(null) }] : []),
      ],
    });
  }
  entries.push({ id: "delete", label: "Delete for good…", run: on.remove, danger: true });
  return entries;
}
