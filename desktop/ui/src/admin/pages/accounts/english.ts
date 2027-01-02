// English source for the Accounts page (A32 + A53-Accounts + F12 + F14); ready for the translation table.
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
  noneValue: "None",
  noGroupCell: "—",

  rolesExplanation:
    "Permitted roles: user (uses Ask and Work within fleet or group limits; no Admin access) and admin (full fleet administration). Groups set limits and node placement, never permissions.",

  usersHeading: "People",
  noUsers: "No user accounts yet.",
  noMatchingUsers: "No people match the current filter.",
  peopleToolbar: "People table controls",
  filterPeople: "Filter people",
  filterPeoplePlaceholder: "Name, role or group",
  filterRole: "Role",
  allRoles: "All roles",
  filterGroup: "Group",
  allGroups: "All groups",
  clearFilters: "Clear filters",
  showingPeople: (start: number, end: number, matching: number, total: number) =>
    matching === 0
      ? msg("0 of {total, plural, one {# person} other {# people}}", { total })
      : start === 1 && end === matching
        ? msg("Showing {matching} of {total, plural, one {# person} other {# people}}", { matching, total })
        : msg("Showing {start}–{end} of {matching} people", { start, end, matching }),

  colName: "Name",
  colRole: "Role",
  colGroup: "Group",
  colLastUse: "Last use",
  colActions: "Actions",
  colInvite: "Invite",
  colExpires: "Expires",
  colMembers: "Members",
  colLimits: "Limits",

  viewPersonDetails: "Details",
  hidePersonDetails: "Hide details",
  personDetailsAria: (name: string) => msg("Details for {name}", { name }),
  personDetailHeading: (name: string) => msg("Account details: {name}", { name }),
  closePersonDetails: "Close details",
  effectiveLimitsLabel: "Effective limits",
  effectiveLimitsValue: (sessions: string, tokens: string) =>
    msg("{sessions} sessions · {tokens} tokens / UTC day", { sessions, tokens }),
  boundChatsLabel: "Bound chats",
  roleSectionHeading: "Role and access",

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
  detail: (name: string) => msg("Details of {name}", { name }),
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
  lockedFor: (minutes: number) => msg("Locked for about {minutes} more minute(s).", { minutes }),
  keyInventory: "Keys",
  bindingInventory: "Bindings",
  none: "None",
  unlock: "Unlock account",
  unlockEffect: (name: string, node: string) =>
    msg("Clear the sign-in lock of {name} on {node}'s primary accounts store.", { name, node }),
  deleteUser: "Delete user",
  deleteEffect: (name: string, node: string) =>
    msg("Disable {name} on {node}'s primary accounts store, revoke keys and devices at once, and keep data 30 days.", { name, node }),

  inviteHeading: "Invite person",
  inviteRole: "Invite role",
  inviteExpires: "Invite expiry",
  inviteGroup: "Invite group (optional)",
  inviteNoGroup: "No group",
  inviteNote: "Invite note (optional)",
  createInvite: "Create invite",
  inviteEffect: (role: string, node: string) =>
    msg("Create a single-use {role} invite on {node}'s primary accounts store.", { role, node }),
  openInvites: "Invitations",
  noInvites: "No open invites.",
  revokeInvite: "Revoke invite",
  revokeInviteAria: (id: string) => msg("Revoke invite {id}", { id }),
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
  groupsNote:
    "Simple named groups set shared limits, node placement and usage totals; groups never grant permissions or group admin rights.",
  noGroups: "No groups yet.",
  noMembers: "No members",
  groupLimitsSummary: (sessions: string, tokens: string) =>
    msg("{sessions} sessions · {tokens} tokens / day", { sessions, tokens }),
  groupName: "Group name",
  groupMembers: "Group members",
  accountId: "Account ID",
  memberIds: "Account IDs of the members",
  setAsideHeading: "Settings without an owner",
  setAsideNote:
    "An older release kept these by name only, so they count for nobody now. Give them to the account if it belongs to the same person.",
  setAsideNobody: "No account has this name now.",
  setAsideGive: (name: string) => msg("Give to {name}", { name }),
  setAsideDrop: (name: string) => msg("Drop the settings of {name}", { name }),
  setAsideGiveEffect: (name: string, node: string) =>
    msg("{name} gets the group and limits that the older release kept under this name on {node}.", { name, node }),
  setAsideDropEffect: (name: string, node: string) =>
    msg("The group and limits that the older release kept under the name {name} on {node} are deleted.", { name, node }),
  groupExpectedMembers: "Previously read group members",
  groupSessions: "Group max sessions (optional)",
  groupTokens: "Group max tokens per day (optional)",
  saveGroup: "Save group",
  removeGroup: "Remove group",
  removeGroupAria: (group: string) => msg("Remove group {group}", { group }),
  groupSetEffect: (group: string, node: string) =>
    msg("Save group {group} on {node}'s primary accounts store.", { group, node }),
  groupClearsMembers: "Removes every member from the group.",
  groupClearsSessions: "Clears the group's session limit.",
  groupClearsTokens: "Clears the group's daily token limit.",
  groupRemoveEffect: (group: string, node: string) =>
    msg("Remove group {group} on {node}'s primary accounts store. Members fall back to the fleet default.", { group, node }),

  stopHeading: "Devices and sessions",
  noDevicesOrSessions: "No signed-in devices or active sessions.",
  devicesSummary: (devices: string) => msg("Signed-in devices: {devices}", { devices }),
  sessionsSummary: (count: number) => msg("{count, plural, one {# active session} other {# active sessions}}", { count }),
  sessionOptionLabel: (device: string, client: string, id: string) => msg("{device} ({client} #{id})", { device, client, id }),
  stopAccount: "Session account",
  stopKind: "Stop target kind",
  stopDevice: "Device",
  stopSession: "Session",
  stopTarget: "Target device or session",
  stopButton: "Sign out or stop",
  stopTargetEffect: (kind: string, name: string, node: string) => kind === "session"
    ? msg("Stop the selected session of {name} on {node}'s primary accounts store and notify the user.", { name, node })
    : msg("Stop the selected device of {name} on {node}'s primary accounts store and notify the user.", { name, node }),

  keysHeading: "API keys",
  keysNote: "Regular API keys for this person by name and last use. Key values are never shown.",
  noKeys: "No live regular API keys.",
  keysUnavailable: "The primary API key store is unavailable.",
  revokeKey: "Revoke key",
  revokeKeyAria: (keyName: string, username: string) => msg("Revoke key {keyName} ({username})", { keyName, username }),
  revokeKeyEffect: (keyName: string, username: string, node: string) =>
    msg("Revoke API key {keyName} of {username} on {node}'s primary accounts store and notify the user.", { keyName, username, node }),

  removedHeading: "Removed accounts (30-day keep)",
  noRemoved: "No removed accounts in the 30-day keep.",
  keptUntil: (when: string) => msg("Kept until {when}", { when }),
  restoreUser: "Restore account",
  restoreNamed: (name: string) => msg("Restore account {name}", { name }),
  restoreEffect: (name: string, node: string) =>
    msg("Restore {name} on {node}'s primary accounts store.", { name, node }),
  purgeUser: "Delete permanently",
  purgeHeading: "Delete permanently",
  purgeNote: "A removed account is deleted on its kept-until date. Deleting it now cannot be undone and the account can no longer be restored.",
  purgeNamed: (name: string) => msg("Delete {name} permanently", { name }),
  purgeEffect: (name: string, node: string) =>
    msg("Permanently delete {name} and their kept data now on {node}'s primary accounts store.", { name, node }),
  purgeDeadline: (name: string, when: string) => msg("Without this, {name} can be restored until {when}.", { name, when }),
  purgeLoss: "Lost for good: the account and the data kept for it, including its saved chat bindings and usage history. Its keys and sign-ins were already revoked when it was removed; restoring does not bring them back either.",
  deleteNamed: (name: string) => msg("Delete user {name}", { name }),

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
  refreshFailed: "The change succeeded, but refreshing the accounts list failed.",
  // The same English as the Keys page's labels, so they share its translated rows.
  expiresLabel: "expires",
  lastUseLabel: "last use",
  labelValue: (label: string, value: string) => msg("{label} {value}", { label, value }),
});
