// English source for the Messages page (the 30-day log of the logged messengers).
export const messagesText = {
  title: "Messages",
  note: "Messages that went through KakaoTalk or WeChat in the last 30 days, kept on this primary and shown to admins only. Older ones are removed.",
  none: "No messages in the last 30 days.",
  off: "The message log is not on: nothing has been kept.",
  more: "Only the newest messages are shown.",
  failed: "The messages could not be read.",
  columns: { when: "When", direction: "Direction", chat: "Chat", sender: "From", text: "Message" },
  directions: { in: "In", out: "Out" },
  count: (n: number) => `${n} message${n === 1 ? "" : "s"}`,
} as const;
