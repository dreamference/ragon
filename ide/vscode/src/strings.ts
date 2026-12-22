/** Every user-facing string of the extension, in one module. */

export const STRINGS = {
  panelTitle: "Ragon",
  viewContainerTitle: "Ragon",
  openInTabTitle: "Ragon: Open in editor tab",
  tabTitle: "Ragon",
  nativeDiffAll: "Open all available diffs",
  nativeDiffProposed: "Proposed change",
  nativeDiffCompleted: "Completed change",
  nativeDiffUnavailable: "No native diff is available. The changes card can still show the patch text.",
  nativeUndoUnavailable: "There is no completed turn available to undo.",
  nativeUndoTurn: (id: string) => `Undo changes from turn ${id}?`,
  nativeUndoDetail: "Undo edits open files with Auto Save off. Review the changes in the editor before saving.",
  nativeUndoConfirm: "Undo changes",
  nativeUndoFailed: "The editor could not complete the undo. Review the affected files before retrying.",
  nativeUndoSkipped: (files: string[]) => `Skipped files that changed or could not be safely restored: ${files.join(", ")}`,
  emptyBundle: "Ragon is loading.",
  notInstalled: "Ragon is not installed on this machine",
  installCommandPosix: "bash install.sh",
  installCommandWindows: "powershell -ExecutionPolicy Bypass -File .\\install.ps1",
  executableMustBeAbsolute: "ragon.executable must be an absolute path (~ is not expanded)",
  executableNotRunnable: "ragon.executable is not an executable file",
} as const;
