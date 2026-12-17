// English source for the Accounts page (A32 + A53-Accounts); ready for the translation table.
export const accountsText = {
  title: "Accounts",
  feedback: "Feedback",
  noFeedback: "No feedback received.",
  newestFeedback: "Newest feedback",
  olderFeedback: "Older feedback",
  loading: "Reading accounts from the primary node.",
  unreadable: "The primary accounts store is unavailable.",
  primaryNote: (primaryName: string) =>
    `Accounts run on the primary node (${primaryName}) whatever node is selected.`,
  fleetDefaults: (sessions: string, tokens: string) =>
    `Fleet default limits: ${sessions} sessions at once · ${tokens} tokens per UTC day.`,
  unlimited: "No limit",
  never: "Never",

  usersHeading: "People and roles",
  noUsers: "No user accounts yet.",
  roleUser: "user",
  roleAdmin: "admin",
  promote: "Promote to admin",
  demote: "Demote to user",
  promoteEffect: (name: string, node: string) =>
    `Make ${name} an administrator on ${node}'s primary accounts store.`,
  demoteEffect: (name: string, node: string, selfDemote: boolean) =>
    selfDemote
      ? `Demote ${name} to user on ${node}'s primary accounts store. You will lose Admin mode now.`
      : `Demote ${name} to user on ${node}'s primary accounts store.`,
  detail: (name: string) => `Details of ${name}`,
  localId: "Local ID",
  methods: "Sign-in methods",
  methodPassword: "password",
  methodNone: "none (no password and no company link)",
  methodCompany: "company sign-in",
  externalIdentity: "External identity (masked)",
  noLink: "Not linked to a company identity.",
  lastRecheck: "Last re-check",
  neverChecked: "never re-checked",
  uncheckedLink: "unchecked",
  suspendedLink: "suspended by the provider",
  notApplicable: "Not applicable",
  roleAndGroup: "Role and group",
  noGroup: "no group",
  lastSignIn: "Last sign-in",
  lockState: "Lock state",
  lockUnknown: "Not reported by this node.",
  notLocked: "Not locked.",
  lockedFor: (minutes: number) => `Locked for about ${minutes} more minute(s).`,
  keyInventory: "Keys",
  bindingInventory: "Bindings",
  none: "None",
  unlock: "Unlock account",
  unlockEffect: (name: string, node: string) =>
    `Clear the sign-in lock of ${name} on ${node}'s primary accounts store.`,
  deleteUser: "Delete user",
  deleteEffect: (name: string, node: string) =>
    `Disable ${name} on ${node}'s primary accounts store, revoke keys and devices at once, and keep data 30 days.`,

  inviteHeading: "Invites",
  inviteRole: "Invite role",
  inviteExpires: "Invite expiry",
  inviteGroup: "Invite group (optional)",
  inviteNoGroup: "No group",
  inviteNote: "Invite note (optional)",
  createInvite: "Create invite",
  inviteEffect: (role: string, node: string) =>
    `Create a single-use ${role} invite on ${node}'s primary accounts store.`,
  openInvites: "Open invites",
  noInvites: "No open invites.",
  revokeInvite: "Revoke invite",
  onceLink: "Invite link",
  onceCode: "Invite code",
  onceQr: "Invite QR code",
  onceResetLink: "Hand-over reset link",

  resetHeading: "Password reset",
  resetAccount: "Reset account",
  resetChannel: "Bound chat",
  resetHandOverLabel: "Issue hand-over link (no bound chat)",
  resetHandOverWarning: (name: string) =>
    `Give this link to ${name} only; using it yourself is recorded`,
  sendReset: "Send reset link",
  issueHandOver: "Issue hand-over link",
  resetEffect: (name: string, node: string) =>
    `Start a password reset for ${name} on ${node}'s primary accounts store and sign out every device.`,

  limitsHeading: "Per-user limits",
  limitsAccount: "Limits account",
  maxSessions: "Max sessions at once (0–64, empty for default)",
  maxTokens: "Max tokens per day (0–100000000, empty for default)",
  saveLimits: "Save user limits",
  limitsEffect: (name: string, node: string) =>
    `Update session and daily token limits for ${name} on ${node}'s primary accounts store.`,

  groupsHeading: "Groups",
  noGroups: "No groups yet.",
  groupName: "Group name",
  groupMembers: "Group members",
  groupSessions: "Group max sessions (optional)",
  groupTokens: "Group max tokens per day (optional)",
  saveGroup: "Save group",
  removeGroup: "Remove group",
  groupSetEffect: (group: string, node: string) =>
    `Save group ${group} on ${node}'s primary accounts store.`,
  groupRemoveEffect: (group: string, node: string) =>
    `Remove group ${group} on ${node}'s primary accounts store. Members fall back to the fleet default.`,

  stopHeading: "Devices and sessions",
  stopAccount: "Session account",
  stopKind: "Stop target kind",
  stopDevice: "Device",
  stopSession: "Session",
  stopTarget: "Target device or session",
  stopButton: "Sign out or stop",
  stopTargetEffect: (kind: string, name: string, node: string) =>
    `Stop the selected ${kind} of ${name} on ${node}'s primary accounts store and notify the user.`,

  keysHeading: "User API keys",
  keysNote: "All users' regular API keys by name and last use. Key values are never shown.",
  noKeys: "No live regular API keys.",
  keysUnavailable: "The primary API key store is unavailable.",
  revokeKey: "Revoke key",
  revokeKeyEffect: (keyName: string, username: string, node: string) =>
    `Revoke API key ${keyName} of ${username} on ${node}'s primary accounts store and notify the user.`,

  removedHeading: "Removed accounts (30-day keep)",
  noRemoved: "No removed accounts in the 30-day keep.",
  keptUntil: (when: string) => `Kept until ${when}`,
  restoreUser: "Restore account",
  restoreNamed: (name: string) => `Restore account ${name}`,
  restoreEffect: (name: string, node: string) =>
    `Restore ${name} on ${node}'s primary accounts store.`,
  purgeUser: "Delete permanently",
  purgeHeading: "Delete permanently",
  purgeNote: "A removed account is deleted on its kept-until date. Deleting it now cannot be undone and the account can no longer be restored.",
  purgeNamed: (name: string) => `Delete ${name} permanently`,
  purgeEffect: (name: string, node: string) =>
    `Permanently delete ${name} and their kept data now on ${node}'s primary accounts store.`,
  purgeDeadline: (name: string, when: string) => `Without this, ${name} can be restored until ${when}.`,
  purgeLoss: "Lost for good: the account and the data kept for it, including its saved chat bindings and usage history. Its keys and sign-ins were already revoked when it was removed; restoring does not bring them back either.",
  deleteNamed: (name: string) => `Delete user ${name}`,

  choose: "Choose a value",
  failed: "The action could not be completed.",
};
