/** Every user-facing string of the extension, in one module. */

export const STRINGS = {
  panelTitle: "Ragon",
  viewContainerTitle: "Ragon",
  openInTabTitle: "Ragon: Open in editor tab",
  tabTitle: "Ragon",
  emptyBundle: "Ragon is loading.",
  notInstalled: "Ragon is not installed on this machine",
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
  undoSkippedNote: (files: readonly string[]): string =>
    files.length === 1
      ? `Skipped ${files[0]} because it was modified since this turn.`
      : `Skipped ${files.join(", ")} because they were modified since this turn.`,
} as const;
