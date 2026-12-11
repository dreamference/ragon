// English source for the Message log page.
export const messageLogText = {
  title: "Message log", keep: (days: number) => `Messages of the last ${days} days. Older ones are removed.`,
  columns: { when: "When", direction: "Direction", chat: "Chat", sender: "Sender", text: "Message" },
  directions: { in: "In", out: "Out" }, none: "No messages in the log.",
  previous: "Older page", next: "Newer page", load: "Show the log", failed: "The message log could not be read.",
  primaryOnly: "The message log is read on the primary node.",
} as const;
