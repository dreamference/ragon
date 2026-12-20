import { localized, msg } from "../../../i18n";

export const hostText = localized({
  title: "Host health and diagnostics",
  checksHeading: "Health checks",
  problemsHeading: "Problems to fix",
  checkNode: "Check this node",
  checking: "Checking host health…",
  fixAll: "Fix automated checks",
  fixButton: "Fix",
  showManualFix: "Show manual step",
  columnCheck: "Check",
  columnStatus: "Status",
  columnDetails: "Details",
  columnAction: "Action",
  fixLabel: (action: string, title: string) => msg("{action} {title}", { action, title }),
  stateOk: "OK",
  stateWarn: "Warning",
  stateFail: "Needs attention",
  passedChecks: (count: number) => msg("Passed checks ({count})", { count }),
  allChecksOk: (node: string) => msg("Every health check passed on {node}.", { node }),
  attentionCount: (count: number, node: string) => msg("{count} check(s) need attention on {node}.", { count, node }),
  setupEffect: (node: string) =>
    msg("Apply automated host-safety fixes through the verified root helper on {node}.", { node }),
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
    msg("Collect scrubbed logs and versions on {node} for download to your machine.", { node }),
  bundleRunning: (jobId: string) => msg("Support bundle job {jobId} is running…", { jobId }),
  bundleReady: (fileName: string) => msg("Support bundle ready: {fileName}", { fileName }),
  downloadBundle: "Download support bundle",
  bundleSaved: (fileName: string) => msg("Saved {fileName} to this machine.", { fileName }),
  bundleFailed: "Support bundle could not be prepared or downloaded.",
  openJobs: "Open Jobs page",
  unavailable: "Host diagnostics are unavailable on this node.",
});

export const hostActionHelp: Record<string, string> = localized({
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
});

export const hostFieldHelp: Record<string, string> = localized({
  "diag.bundle.node": "The target node whose scrubbed diagnostic bundle is collected.",
});
