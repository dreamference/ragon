/** Every user-facing string of the extension, in one module. */

export type UndoSkipInput = string | { readonly path: string; readonly reason?: string };

type UndoSkipCategory = "modified" | "dirty" | "symlink" | "refused" | "ambiguous";

function classifyUndoSkip(reason: string | undefined): UndoSkipCategory {
  if (!reason) return "modified";
  if (reason === "file has unsaved editor edits") return "dirty";
  if (reason.includes("symbolic link")) return "symlink";
  if (reason === "path is outside the workspace" || reason === "path targets .git internals") {
    return "refused";
  }
  if (reason.includes("ambiguous")) return "ambiguous";
  return "modified";
}

function describeUndoSkipReason(reason: string | undefined): string {
  switch (classifyUndoSkip(reason)) {
    case "dirty":
      return "has unsaved editor edits";
    case "symlink":
      return "symbolic link refused";
    case "refused":
      return reason ?? "refused path";
    case "ambiguous":
      return "ambiguous context hunk";
    case "modified":
      return "modified since this turn";
  }
}

export const STRINGS = {
  panelTitle: "Ragon",
  viewContainerTitle: "Ragon",
  openInTabTitle: "Ragon: Open in editor tab",
  tabTitle: "Ragon",
  emptyBundle: "Ragon is loading.",
  notInstalled: "Ragon is not installed on this machine",
  installCommandPosix: "bash install.sh",
  installCommandWindows: "powershell -ExecutionPolicy Bypass -File .\\install.ps1",
  executableMustBeAbsolute: "ragon.executable must be an absolute path (~ is not expanded)",
  executableNotRunnable: "ragon.executable is not an executable file",
  acceptDiffTitle: "Ragon: Accept changes",
  acceptDiffShortTitle: "Accept",
  declineDiffTitle: "Ragon: Decline changes",
  declineDiffShortTitle: "Decline",
  reviewChangesTitle: "Ragon: Review changes",
  undoTurnChangesTitle: "Ragon: Undo turn's changes",
  compareAction: "Compare",
  noActiveThread: "Open a Ragon thread first.",
  noTurnToUndo: "No completed turn changes to undo.",
  saveOrRevertFirst: (file: string): string => `Save or revert ${file} first`,
  dirtyBufferChangedOnDisk: (files: readonly string[]): string =>
    files.length === 1
      ? `Ragon updated ${files[0]} on disk while the editor has unsaved edits. Your unsaved buffer was kept.`
      : `Ragon updated ${files.join(", ")} on disk while the editor has unsaved edits. Your unsaved buffers were kept.`,
  compareDirtyTitle: (file: string): string => `${file} (Unsaved Buffer ↔ Disk)`,
  proposedDiffTitle: (file: string): string => `${file} (Proposed by Ragon)`,
  completedDiffTitle: (file: string): string => `${file} (Before ↔ After)`,
  turnDiffTitle: (count: number): string =>
    count === 1 ? "Ragon: Turn changes (1 file)" : `Ragon: Turn changes (${count} files)`,
  undoSkippedNote: (skipped: readonly UndoSkipInput[]): string => {
    const items = skipped.map((entry) =>
      typeof entry === "string" ? { path: entry, reason: undefined } : entry,
    );
    const categories = new Set(items.map((item) => classifyUndoSkip(item.reason)));
    const names = items.map((item) => item.path);
    if (categories.size === 1) {
      const only = [...categories][0];
      if (only === "modified") {
        return names.length === 1
          ? `Skipped ${names[0]} because it was modified since this turn.`
          : `Skipped ${names.join(", ")} because they were modified since this turn.`;
      }
      if (only === "dirty") {
        return names.length === 1
          ? `Skipped ${names[0]} because it has unsaved editor edits.`
          : `Skipped ${names.join(", ")} because they have unsaved editor edits.`;
      }
      if (only === "symlink") {
        return names.length === 1
          ? `Skipped ${names[0]} because it is a symbolic link.`
          : `Skipped ${names.join(", ")} because they are symbolic links.`;
      }
      if (only === "refused") {
        return names.length === 1
          ? `Skipped ${names[0]} because its path was refused (${items[0].reason ?? "outside workspace"}).`
          : `Skipped ${items.map((item) => `${item.path} (${item.reason ?? "outside workspace"})`).join(", ")} because their paths were refused.`;
      }
      if (only === "ambiguous") {
        return names.length === 1
          ? `Skipped ${names[0]} because its reverse context hunk matched multiple locations.`
          : `Skipped ${names.join(", ")} because their reverse context hunks matched multiple locations.`;
      }
    }
    return `Skipped ${items.map((item) => `${item.path} (${describeUndoSkipReason(item.reason)})`).join(", ")}.`;
  },
} as const;
