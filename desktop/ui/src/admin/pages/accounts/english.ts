// English source for the Accounts page (A32 + A53-Accounts); ready for the translation table.
import { localized, msg } from "../../../i18n";
export const accountsText = localized({
  title: "Accounts",
  feedback: "Feedback",
  noFeedback: "No feedback received.",
  newestFeedback: "Newest feedback",
  olderFeedback: "Older feedback",
  loading: "Reading accounts from the primary node.",
  unreadable: "The primary accounts store is unavailable.",
  primaryNote: (primaryName: string) =>
    msg("Accounts run on the primary node ({primaryName}) whatever node is selected.", { primaryName }),
  fleetDefaults: (sessions: string, tokens: string) =>
    msg("Fleet default limits: {sessions} sessions at once · {tokens} tokens per UTC day.", { sessions, tokens }),
  unlimited: "No limit",
  never: "Never",

  usersHeading: "People and roles",
  noUsers: "No user accounts yet.",
  roleUser: "user",
  roleAdmin: "admin",
  promote: "Promote to admin",
  demote: "Demote to user",
  promoteEffect: (name: string, node: string) =>
    msg("Make {name} an administrator on {node}'s primary accounts store.", { name, node }),
  demoteEffect: (name: string, node: string, selfDemote: boolean) =>
    selfDemote
      ? msg("Demote {name} to user on {node}'s primary accounts store. You will lose Admin mode now.", { name, node })
      : msg("Demote {name} to user on {node}'s primary accounts store.", { name, node }),
  deleteUser: "Delete user",
  deleteEffect: (name: string, node: string) =>
    msg("Disable {name} on {node}'s primary accounts store, revoke keys and devices at once, and keep data 30 days.", { name, node }),

  inviteHeading: "Invites",
  inviteRole: "Invite role",
  inviteExpires: "Invite expiry",
  inviteGroup: "Invite group (optional)",
  inviteNoGroup: "No group",
  inviteNote: "Invite note (optional)",
  createInvite: "Create invite",
  inviteEffect: (role: string, node: string) =>
    msg("Create a single-use {role} invite on {node}'s primary accounts store.", { role, node }),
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
    msg("Give this link to {name} only; using it yourself is recorded", { name }),
  sendReset: "Send reset link",
  issueHandOver: "Issue hand-over link",
  resetEffect: (name: string, node: string) =>
    msg("Start a password reset for {name} on {node}'s primary accounts store and sign out every device.", { name, node }),

  limitsHeading: "Per-user limits",
  limitsAccount: "Limits account",
  maxSessions: "Max sessions at once (0–64, empty for default)",
  maxTokens: "Max tokens per day (0–100000000, empty for default)",
  saveLimits: "Save user limits",
  limitsEffect: (name: string, node: string) =>
    msg("Update session and daily token limits for {name} on {node}'s primary accounts store.", { name, node }),

  groupsHeading: "Groups",
  noGroups: "No groups yet.",
  groupName: "Group name",
  groupMembers: "Group members",
  groupSessions: "Group max sessions (optional)",
  groupTokens: "Group max tokens per day (optional)",
  saveGroup: "Save group",
  removeGroup: "Remove group",
  groupSetEffect: (group: string, node: string) =>
    msg("Save group {group} on {node}'s primary accounts store.", { group, node }),
  groupRemoveEffect: (group: string, node: string) =>
    msg("Remove group {group} on {node}'s primary accounts store. Members fall back to the fleet default.", { group, node }),

  stopHeading: "Devices and sessions",
  stopAccount: "Session account",
  stopKind: "Stop target kind",
  stopDevice: "Device",
  stopSession: "Session",
  stopTarget: "Target device or session",
  stopButton: "Sign out or stop",
  stopTargetEffect: (kind: string, name: string, node: string) => kind === "session"
    ? msg("Stop the selected session of {name} on {node}'s primary accounts store and notify the user.", { name, node })
    : msg("Stop the selected device of {name} on {node}'s primary accounts store and notify the user.", { name, node }),

  keysHeading: "User API keys",
  keysNote: "All users' regular API keys by name and last use. Key values are never shown.",
  noKeys: "No live regular API keys.",
  keysUnavailable: "The primary API key store is unavailable.",
  revokeKey: "Revoke key",
  revokeKeyEffect: (keyName: string, username: string, node: string) =>
    msg("Revoke API key {keyName} of {username} on {node}'s primary accounts store and notify the user.", { keyName, username, node }),

  removedHeading: "Removed accounts (30-day keep)",
  noRemoved: "No removed accounts in the 30-day keep.",
  keptUntil: (when: string) => msg("Kept until {when}", { when }),
  restoreUser: "Restore account",
  restoreEffect: (name: string, node: string) =>
    msg("Restore {name} on {node}'s primary accounts store.", { name, node }),
  purgeUser: "Delete now",
  purgeEffect: (name: string, node: string) =>
    msg("Permanently delete {name} and their kept data now on {node}'s primary accounts store.", { name, node }),

  choose: "Choose a value",
  accountGroup: (group: string) => ` · ${msg("group {group}", { group })}`,
  accountUsage: (sessions: string, tokens: string, chats: string, lastUse: string) =>
    ` · ${msg("limits {sessions} / {tokens} · chats {chats} · last use {lastUse}", { sessions, tokens, chats, lastUse })}`,
  noChats: "none",
  utcTime: (when: string) => msg("{when} UTC", { when }),
  feedbackUnavailable: "Feedback is unavailable.",
  feedbackMissing: "Missing feedback page.",
  feedbackTooLarge: "Feedback page is too large.",
  feedbackInvalid: "Invalid feedback page.",
  failed: "The action could not be completed.",
  // The same English as the Keys page's labels, so they share its translated rows.
  expiresLabel: "expires",
  lastUseLabel: "last use",
  labelValue: (label: string, value: string) => msg("{label} {value}", { label, value }),
});
