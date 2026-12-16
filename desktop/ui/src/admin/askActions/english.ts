// The Ask Ragon box's confirmation strings (ADMIN_UI §18.2), English source. The translation table takes
// these keys over with the rest of Admin's text.
export const askActionsText = {
  title: (action: string) => `Asked through the box: ${action}`,
  onPrimary: (node: string) => `On the primary, ${node}.`,
  onNode: (node: string) => `On ${node}.`,
  typeObject: (phrase: string) => `Type ${phrase} to confirm.`,
  typeNode: (phrase: string) => `Type the node name ${phrase} to confirm.`,
  pageOnly: (label: string) => `${label} (entered here only, never in the box)`,
  cancelled: "Cancelled. Nothing changed.",
  undoWords: (action: string) => `Undo: ${action}`,
};
