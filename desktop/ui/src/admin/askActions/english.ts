// The Ask Ragon box's confirmation strings (ADMIN_UI §18.2), English source. The translation table takes
// these keys over with the rest of Admin's text.
import { localized, msg } from "../../i18n";
export const askActionsText = localized({
  title: (action: string) => msg("Asked through the box: {action}", { action }),
  onPrimary: (node: string) => msg("On the primary, {node}.", { node }),
  onNode: (node: string) => msg("On {node}.", { node }),
  onFleet: (count: number, members: string) => msg("Across the fleet ({count, plural, one {# node} other {# nodes}}): {members}.", { count, members }),
  typeObject: (phrase: string) => msg("Type {phrase} to confirm.", { phrase }),
  typeNode: (phrase: string) => msg("Type the node name {phrase} to confirm.", { phrase }),
  pageOnly: (label: string) => msg("{label} (entered here only, never in the box)", { label }),
  cancelled: "Cancelled. Nothing changed.",
  cancelling: "Waiting for the node to confirm cancellation…",
  cannotCancelRunning: "Submission is in progress and cannot be dismissed until the node answers.",
  alreadyCompleted: (action: string) => msg("{action} already completed on the node and was not cancelled.", { action }),
  reconciledJob: (action: string, job: string) => msg("{action} already started on the node (job {job}) and was not cancelled.", { action, job }),
  reviewExpired: "That review is no longer active on the node. Nothing ran.",
  outcomeUnconfirmed: "Could not confirm whether the action already ran. Check Jobs or Audit before dismissing.",
  undoWords: (action: string) => msg("Undo: {action}", { action }),
});
