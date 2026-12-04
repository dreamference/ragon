// English source for the shared shell until the translation table lands.
export const areas = {
  dashboard: "Dashboard", jobs: "Jobs", server: "Server", models: "Models", nodes: "Nodes",
  accounts: "Accounts", remote: "Remote access", messengers: "Messengers", updates: "Updates",
  host: "Host", night: "Night Shift", forge: "Forge", monitor: "Monitor", services: "Services",
  adapters: "Adapters", mail: "Mail and index", storage: "Storage", backups: "Backups",
  settings: "Settings", audit: "Audit",
};
export type Area = keyof typeof areas;
export const en = {
  ask: "Ask", work: "Work", admin: "Admin", views: "View", menu: "Areas", node: "Target node",
  primary: "Primary", member: "Member", online: "Online", offline: "Offline", unknown: "Unknown",
  preview: "Preview with sample nodes. Actions only change sample data.",
  unavailable: "This node offers no actions in this area.", away: "This node is offline.",
  page: (area: string, node: string) => `${area} on ${node}`,
  command: "Show command", cancel: "Cancel", close: "Close", copy: "Copy", copied: "Copied",
  once: "Shown once", onceHint: "Copy this value before closing.", password: "Enter a sample password",
  nameCheck: (node: string) => `Type ${node} to confirm.`,
  disconnect: (node: string) => `Your connection to ${node} will drop. The page reconnects when it is back.`,
  failed: "The action could not be completed.", noJobs: "No jobs for this node.", job: "Job details",
  running: "Running", cancelled: "Cancelled", stopJob: "Cancel job", started: "Job started.",
  stop: "Stop server", reset: "Send reset link", summary: "Node summary",
  port: "Server port", name: "Account", choose: "Choose a value", sampleAccount: "sample-account",
  stopEffect: (node: string, port?: number) =>
    `Stop the model server${port ? ` on port ${port}` : ""} on ${node}. Running sessions will end.`,
  resetEffect: (name: string, node: string) => `Send a reset link for ${name} on ${node} and sign this account out on every device.`,
  resetSent: (channel: string) => `Reset link sent to ${channel}. It is never shown here.`,
  invite: "Invite person", role: "Role", inviteEffect: (role: string, node: string) => `Create a one-time invite with role ${role} on ${node}.`,
  inviteLink: "Invite link", sampleInvite: "sample-invite-value", stepNeeded: "This action needs your password again.",
  jobLog: "Stopping the sample server.", channel: "Chat", sampleChannel: "sample-chat",
  uploadLimit: (bytes: number) => `Choose a file of at most ${bytes} bytes.`,
  tagSet: "Add tag", tagRemove: "Remove tag", fleetRun: "Run on fleet",
  cleanStorage: "Clean storage", backupNow: "Back up now", updateRun: "Update node",
  tag: "Tag", targetNode: "Node", cleanKind: "Clean-up kind", fleetAction: "Fleet action",
  tagSetEffect: (tag: string, target: string) => `Add tag ${tag} to ${target}.`,
  tagRemoveEffect: (tag: string, target: string) => `Remove tag ${tag} from ${target}.`,
  fleetRunEffect: (action: string, scope: string) =>
    `Run ${action} across ${scope} as one job with one line per node.`,
  cleanEffect: (kind: string, node: string) => `Clean ${kind} on ${node}. User data is untouched.`,
  backupEffect: (node: string) => `Start an encrypted backup on ${node}.`,
  updateEffect: (node: string) => `Update Ragon on ${node}.`,
};
