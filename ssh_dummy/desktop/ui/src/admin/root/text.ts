import { localized, msg } from "../../i18n";
/** English source for the root step. Keys are ready to move into i18n/en.json in one step. */
export const rootText = localized({
  "admin.root.title": "Root step",
  "admin.root.probing": "Checking the node's root helper.",
  "admin.root.helper": (step: string) => msg("This step runs as root through the node's root helper: {step}.", { step }),
  "admin.root.run": "Run as root",
  "admin.root.manualIntro": "This node has no usable root helper. Run this command at the node, then check again:",
  "admin.root.installIntro": "To let Admin run root steps, install the helper at the node first:",
  "admin.root.checkAgain": "Check again",
  "admin.root.stillMissing": "The root helper is still not available.",
  "admin.root.approval": "Waiting for approval on your phone.",
  "admin.root.declined": "The approval was declined. Nothing ran.",
  "admin.root.done": "The root step finished.",
  "admin.root.failed": "The root step could not be completed.",
  "admin.root.cancel": "Cancel",
  "admin.root.close": "Close",
} as const);
export type RootKey = keyof typeof rootText;
