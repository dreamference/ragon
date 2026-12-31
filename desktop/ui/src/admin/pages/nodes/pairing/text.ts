import { localized, msg } from "../../../../i18n";
/** Every user-facing string of the node pairing queue. */
export const pairingText = localized({
  title: "Node pairing requests",
  check: "Check that the code matches the one on the secondary before approving.",
  none: "No pending requests.",
  full: "The queue is full, so at least one node was turned away. It can ask again after a request is approved or expires.",
  approve: "Approve",
  approveNode: (node: string) => msg("Approve {node}", { node }),
  refresh: "Refresh requests",
  approved: (receipt: string) => msg("Node approved. Audit receipt {receipt}.", { receipt }),
  stale: "This request expired or was already approved.",
  denied: "Your admin session could not approve this request.",
  unread: "The pairing requests could not be read. Refresh requests to try again.",
  failed: "The pairing request could not be updated. Refresh requests to check its status.",
});
