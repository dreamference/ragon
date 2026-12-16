export const hostText = {
  title: "Host health and diagnostics",
  checksHeading: "Health checks",
  problemsHeading: "Problems to fix",
  checkNode: "Check this node",
  checking: "Checking host health…",
  fixAll: "Fix automated checks",
  fixButton: "Fix",
  showManualFix: "Show manual step",
  stateOk: "OK",
  stateWarn: "Warning",
  stateFail: "Needs attention",
  passedChecks: (count: number) => `Passed checks (${count})`,
  allChecksOk: (node: string) => `Every health check passed on ${node}.`,
  attentionCount: (count: number, node: string) => `${count} check(s) need attention on ${node}.`,
  setupEffect: (node: string) =>
    `Apply automated host-safety fixes through the verified root helper on ${node}.`,
  rootHelperHeading: "Root helper",
  rootHelperReady: "Installed and verified",
  rootHelperMissing: "Not active on this node",
  rootHelperVerbs: "Allowed verbs",
  rootHelperNone: "None",
  showInstallCommand: "Show install command",
  showRemoveCommand: "Show remove command",
  manualHeading: "Manual terminal step",
  bundleHeading: "Support bundle",
  bundleHint:
    "Packs scrubbed diagnostic logs, host checks, and versions for this node into one file saved on your machine only.",
  makeBundle: "Make a support bundle",
  bundleEffect: (node: string) =>
    `Collect scrubbed logs and versions on ${node} for download to your machine.`,
  bundleRunning: (jobId: string) => `Support bundle job ${jobId} is running…`,
  bundleReady: (fileName: string) => `Support bundle ready: ${fileName}`,
  downloadBundle: "Download support bundle",
  bundleSaved: (fileName: string) => `Saved ${fileName} to this machine.`,
  bundleFailed: "Support bundle could not be prepared or downloaded.",
  openJobs: "Open Jobs page",
  unavailable: "Host diagnostics are unavailable on this node.",
} as const;

export const hostActionHelp: Record<string, string> = {
  "host.check":
    "Runs every host safety, container, sandbox, and LAN reliability check without changing the node.",
  "host.setup":
    "Applies automated host-safety fixes on the selected node through its verified root helper.",
  "host.root-helper.status":
    "Shows whether the node's root helper is installed, safe, and runnable without a password.",
  "host.root-helper.install":
    "Shows the manual terminal command that installs the pinned root helper and sudoers drop-in.",
  "host.root-helper.remove":
    "Shows the manual terminal command that removes the node's sudoers drop-in and root helper.",
  "diag.bundle":
    "Collects versions, host checks, and bounded diagnostic logs with secrets removed for download only.",
};

export const hostFieldHelp: Record<string, string> = {
  "diag.bundle.node": "The target node whose scrubbed diagnostic bundle is collected.",
};
