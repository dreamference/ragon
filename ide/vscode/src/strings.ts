/** Every user-facing string of the extension, in one module. */

export const STRINGS = {
  panelTitle: "Ragon",
  viewContainerTitle: "Ragon",
  openInTabTitle: "Ragon: Open in editor tab",
  tabTitle: "Ragon",
  containerNoRagon: "Ragon is not installed in this container. Install it here with the command below, then reload the window.",
  copyInstallCommand: "Copy install command",
  emptyBundle: "Ragon is loading.",
  notInstalled: "Ragon is not installed on this machine",
  installCommandPosix: "bash install.sh",
  installCommandWindows: "powershell -ExecutionPolicy Bypass -File .\\install.ps1",
  executableMustBeAbsolute: "ragon.executable must be an absolute path (~ is not expanded)",
  executableNotRunnable: "ragon.executable is not an executable file",
} as const;
