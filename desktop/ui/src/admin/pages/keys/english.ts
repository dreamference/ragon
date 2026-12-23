import { localized, msg } from "../../../i18n";

export const keysText = localized({
  certsHeading: (node: string) => msg("TLS certificates · {node}", { node }),
  certsIntro:
    "Configured TLS trust anchors and listener certificates for the selected node. Private key material is never read or transmitted.",
  boundNodeUuid: (uuid: string) => msg("Verified node UUID: {uuid}", { uuid }),
  certsLoading: "Loading certificate and API key inventory…",
  certsEmpty: "No TLS certificates are configured on this node.",
  certsUnavailableMismatch:
    "Certificate inventory unavailable: the reported node UUID did not match the selected node.",
  certsUnavailableIdentity:
    "Certificate inventory unavailable: this node has no verified node UUID.",
  certsUnavailableDisconnected:
    "Certificate inventory unavailable: the selected node could not be reached.",
  certsUnavailableGeneric: "Certificate inventory is unavailable for this node.",

  expiryBannerExpired: (count: number) =>
    msg("{count} certificate(s) on this node have expired. Connections that verify certificate validity will fail.", { count }),
  expiryBannerSoon: (count: number) =>
    msg("{count} certificate(s) on this node expire within 30 days.", { count }),
  expiredBadge: "Expired",
  expiringSoonBadge: "Expiring soon",
  validBadge: "Valid",
  expiredAlert: (utc: string) => msg("Expired on {utc} — clients checking expiry will reject this certificate.", { utc }),
  expiringSoonAlert: (utc: string) => msg("Expires soon ({utc}) — within the 30-day renewal window.", { utc }),

  stateAvailable: "Available",
  stateNotConfigured: "Not configured",
  stateUnavailable: "Unavailable",

  lifecycleNote:
    "Certificate renewal and revocation are unavailable pending authoritative provider enforcement.",
  renewButton: "Renew certificate",
  revokeCertButton: "Revoke certificate",

  leafFingerprintLabel: "SHA-256",
  issuerFingerprintLabel: "Issuer SHA-256",
  expiresLabel: "Expires (UTC)",
  evidenceLabel: "Source",
  webListenerActive: "Active Web HTTPS listener",

  services: {
    model_gate_ca: "Node CA (Web & Model Gate)",
    model_gate: "Node TLS listener (Web & Model Gate)",
    overlay_ca: "Remote overlay CA",
    remote_control_plane: "Remote control plane",
    remote_relay: "Remote relay",
  },
  evidence: {
    local_trust_anchor: "Local trust anchor",
    configured_listener_file: "Configured listener file",
    locally_issued: "Locally issued",
    last_verified_push: "Last verified relay push",
  },
  reasons: {
    node_identity_unavailable: "Node UUID is missing or unreadable.",
    remote_access_not_configured: "Remote access is not configured on this node.",
    remote_settings_unavailable: "Remote access settings could not be verified.",
    remote_node_binding_unverified: "Remote access record does not match this node UUID.",
    control_plane_not_configured: "Control plane is not configured (box-only setup).",
    certificate_unverified: "Certificate material is missing or could not be verified.",
    certificate_name_unverified: "Certificate DNS names do not match this node.",
    public_certificate_binding_unverified: "Public certificate chain does not match the recorded copy.",
  },

  keysHeading: (primary: string) => primary === "Primary" ? msg("API keys · Primary") : msg("API keys · Primary ({primary})", { primary }),
  keysPrimaryNote: (primary: string) =>
    msg("API keys live in the authoritative primary accounts store ({primary}) and apply across the fleet. Raw key values are never stored or shown here.", { primary }),
  accountsOffNote: "User accounts are switched off on this node.",
  regularKeysSubheading: "User API keys (all accounts)",
  regularKeysUnavailable: "The primary API key store is unavailable.",
  noRegularKeys: "No user API keys exist across any account.",
  adminKeysSubheading: "Admin API keys",
  adminKeysUnavailable: "Admin API key rules require a signed-in admin session.",
  noAdminKeys: "No scoped Admin API keys are active.",

  statusActive: "Active",
  statusRevoked: "Revoked",
  statusExpired: "Expired",
  statusRevokedAt: (when: string) => msg("Revoked · {when}", { when }),
  statusActiveExpires: (when: string) => msg("Active · expires {when}", { when }),
  statusExpiredAt: (when: string) => msg("Expired · {when}", { when }),
  createdLabel: "created",
  createdDetail: (when: string) => msg("Created {when}", { when }),
  lastUseLabel: "last use",
  expiresKeyLabel: "expires",
  revokedAtLabel: "revoked",
  neverUsed: "Never",

  keysToolbar: "API key controls",
  filterKeys: "Filter API keys",
  filterKeysPlaceholder: "Name, owner or scope",
  filterScope: "Scope",
  allScopes: "All scopes",
  scopeUserApi: "User API",
  scopeAdminApi: "Admin API",
  scopeAdminActions: (actions: string) => msg("Admin API ({actions})", { actions }),
  filterStatus: "Status",
  allStatuses: "All statuses",
  clearFilters: "Clear filters",
  noMatchingKeys: "No API keys match the current filter.",
  showingKeys: (start: number, end: number, matching: number, total: number) =>
    matching === 0
      ? msg("0 of {total} API keys", { total })
      : start === 1 && end === matching
        ? msg("Showing {matching} of {total, plural, one {# API key} other {# API keys}}", { matching, total })
        : msg("Showing {start}–{end} of {matching} API keys", { start, end, matching }),

  colName: "Name",
  colOwner: "Owner",
  colScope: "Scope",
  colLastUse: "Last use",
  colUsage: "Use, last 30 days",
  usageByDay: "Use by day (UTC)",
  usage: (requests: string, input: string, output: string) =>
    msg("requests {requests} · input tokens {input} · output tokens {output}", { requests, input, output }),
  colExpiryStatus: "Expiry / status",
  colActions: "Actions",
  rowMenuLabel: "Actions",
  rowMenuAria: (name: string, owner: string) => msg("Actions for {name} ({owner})", { name, owner }),
  noRowActions: "No actions available",

  revokeRegularButton: "Revoke key",
  revokeRegularAria: (name: string, username: string) => msg("Revoke API key {name} ({username})", { name, username }),
  revokeRegularEffect: (name: string, username: string, primary: string) =>
    msg("Revoke API key {name} of {username} on {primary}. Calls using this key stop immediately and {username} receives a notice.", { name, username, primary }),

  revokeAdminButton: "Revoke admin key",
  revokeAdminAria: (name: string, username: string) => msg("Revoke admin key {name} ({username})", { name, username }),
  revokeAdminEffect: (name: string, node: string) =>
    msg("Revoke scoped Admin API key {name} on {node}. Automated Admin calls using it stop immediately.", { name, node }),
  adminKeyRevokedSummary: (name: string) => msg("Admin API key {name} revoked.", { name }),

  certListLabel: "List certificates and API keys",
  adminKeyListLabel: "List admin API keys",
  adminKeyRevokeLabel: "Revoke admin API key",
  adminKeyField: "Admin key name",
  mintLabel: "Create Admin API key",
  mintScope: "Scope",
  mintActions: "Allowed actions",
  mintExpiry: "Expires after",
  mintExpiryHint: "Enter a duration such as 12h or 7d, up to 90d.",
  mintInvalid: "Enter a valid key name and expiry and choose at least one allowed action.",
  mintEffect: (name: string, node: string) => msg("Create Admin API key {name} on {node}.", { name, node }),
  mintCreated: "Admin API key created.",
  labelColon: (label: string, value: string) => msg("{label}: {value}", { label, value }),
  labelValue: (label: string, value: string) => msg("{label} {value}", { label, value }),
  labelParen: (label: string, detail: string) => msg("{label} ({detail})", { label, detail }),
  deviceField: "Device",
  sessionField: "Session",
  stopRegularKeyLabel: "Stop account credential",
  failed: "The action could not be completed.",

  // T39 help texts (never include forbidden credential markers).
  certListHelp:
    "Reads verified TLS certificate metadata for the selected node and all-users API key metadata from the primary without reading private keys or exposing key values.",
  certRenewHelp:
    "Renews a selected certificate once authoritative provider renewal enforcement is enabled.",
  certRevokeHelp:
    "Revokes a selected certificate once authoritative relying-service revocation enforcement is enabled.",
  certFieldHelp: "The certificate entry selected from the fleet certificate inventory.",
  adminKeyListHelp:
    "Lists active scoped Admin API key names, allowed actions, expiry and last use for the signed-in admin.",
  adminKeyRevokeHelp:
    "Revokes one scoped Admin API key of the signed-in admin so it can no longer call Admin actions.",
  adminKeyFieldHelp: "The name of the scoped Admin API key to revoke.",
  mintHelp: "Creates a scoped Admin API key for the signed-in admin. The key value is shown only once.",
  mintNameHelp: "A name that identifies the new key in the key list.",
  mintScopeHelp: "The highest level of access the key can have. It limits which actions you can allow.",
  mintActionsHelp: "The key can run only the actions selected here.",
  mintExpiresHelp: "How long the key stays valid. After that it stops working.",
  userStopHelp:
    "Stops one signed-in device, active session or user API key on the primary accounts store and leaves a notice for the account.",
  userStopNameHelp: "The user account whose device, session or API key will be stopped.",
  userStopDeviceHelp: "The signed-in device name to sign out across sessions.",
  userStopKeyHelp: "The opaque account API key reference to revoke on the primary store.",
  userStopSessionHelp: "The active session identifier to terminate.",
});
