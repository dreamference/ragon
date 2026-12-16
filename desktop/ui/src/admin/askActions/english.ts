// The Ask Ragon box's confirmation strings (ADMIN_UI §18.2), English source. The translation table takes
// these keys over with the rest of Admin's text.
export const askActionsText = {
  title: (action: string) => `Asked through the box: ${action}`,
  onPrimary: (node: string) => `On the primary, ${node}.`,
  onNode: (node: string) => `On ${node}.`,
  onFleet: (count: number, members: string) => `Across the fleet (${count} ${count === 1 ? "node" : "nodes"}): ${members}.`,
  typeObject: (phrase: string) => `Type ${phrase} to confirm.`,
  typeNode: (phrase: string) => `Type the node name ${phrase} to confirm.`,
  pageOnly: (label: string) => `${label} (entered here only, never in the box)`,
  cancelled: "Cancelled. Nothing changed.",
  cancelling: "Waiting for the node to confirm cancellation…",
  cannotCancelRunning: "Submission is in progress and cannot be dismissed until the node answers.",
  alreadyCompleted: (action: string) => `${action} already completed on the node and was not cancelled.`,
  reconciledJob: (action: string, job: string) => `${action} already started on the node (job ${job}) and was not cancelled.`,
  reviewExpired: "That review is no longer active on the node. Nothing ran.",
  outcomeUnconfirmed: "Could not confirm whether the action already ran. Check Jobs or Audit before dismissing.",
  undoWords: (action: string) => `Undo: ${action}`,
};
