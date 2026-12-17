import { localized, msg } from "../../../../i18n";
/** Every user-facing string of the move-primary wizard (RQ-45.1, RQ-45.2, spec 4.6). English source; keys ready for the translation table. */
export const moveText = localized({
  title: "Move the primary",
  intro: (primary: string) => msg("{primary} is the primary. Choose the node that takes its place.", { primary }),
  choose: "New primary",
  offline: (node: string) => msg("{node} is offline. Every node must be online before the move.", { node }),
  none: "There is no other node to move the primary to.",
  next: "Next",
  back: "Back",
  start: "Move the primary",
  confirmTitle: (from: string, to: string) => msg("Move the primary from {from} to {to}?", { from, to }),
  moves: (to: string) => msg("The accounts, the keys, the phone bridges and Admin mode move to {to}.", { to }),
  follows: (to: string) => msg("Every other node then follows {to}, and its root helper trusts {to}'s ticket key.", { to }),
  stays: (from: string) => msg("{from} stays in the group as a secondary.", { from }),
  rollback: "If any step fails, every change is rolled back and nothing moves.",
  cuts: (from: string, to: string) =>
    msg("Your connection to {from} will drop. The page reconnects when it is back, or open Admin mode on {to}.", { from, to }),
  localConfirm: (primary: string) => msg("Type {primary} to confirm the move.", { primary }),
  stepUp: "Type your password again to move the primary.",
  running: (to: string) => msg("Moving the primary to {to}…", { to }),
  steps: {
    check: "Every node answers and follows this primary",
    snapshot: "Each node keeps a copy to roll back to",
    accounts: "Accounts",
    bridges: "Phone bridges",
    role: "The new primary takes the role",
    members: "The other nodes follow it",
    "old-primary": "The old primary becomes a secondary",
    "ticket-key": "Root helpers trust the new ticket key",
    verify: "Every secondary follows",
    seal: "The new primary stops taking the old one's orders",
  } as Record<string, string>,
  moved: (to: string) => msg("{to} is the primary now. Open Admin mode on {to} to continue.", { to }),
  rolledBack: (from: string) => msg("The move failed and was rolled back. {from} is still the primary.", { from }),
  notRolledBack: "The move failed and some nodes could not be set back. Run these at each node:",
  unsealed: (to: string) =>
    msg("{to} is the primary now and every node follows it, but {to} did not confirm its last step. Nothing was rolled back. Run this on {to}:", { to }),
  lost: (from: string, to: string) =>
    msg("{from} has not answered for five minutes; the move was still running when it last answered. Open Admin mode on {to} to see how it ended, or on {from} if it is still the primary.", { from, to }),
  jobEnded: (state: string) => msg("The move's job ended ({state}) without an answer.", { state }),
  failed: "The primary did not accept the request.",
  copy: "Copy",
} as const);
