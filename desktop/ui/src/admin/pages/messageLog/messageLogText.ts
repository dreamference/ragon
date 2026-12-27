// English source for the message log under the fleet audit log.
import { localized } from "../../../i18n";
export const messageLogText = localized({
  title: "Message log",
  scope: "Private messages of the KakaoTalk, WeChat and WeCom bridges on the primary, kept for 30 days.",
  columns: { when: "When", direction: "Direction", chat: "Chat", sender: "Sender", text: "Message" },
  directions: { in: "Received", out: "Sent" },
  none: "No messages on this page.",
  older: "Older messages", newer: "Newer messages",
  loading: "Reading the message log…", failed: "The message log could not be read.", retry: "Try again",
} as const);
