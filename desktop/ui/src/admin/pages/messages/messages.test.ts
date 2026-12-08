import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { MessagesPage } from "./MessagesPage";
import { parseMessageLog } from "./messagesSource";

const record = { time: 1_765_000_000, direction: "in" as const, chat: "kakao:abc", sender: "abc", text: "hello" };

describe("KW-6 message log page", () => {
  it("reads a good answer and refuses any other shape", () => {
    expect(parseMessageLog({ enabled: true, messages: [record], truncated: false })?.messages).toHaveLength(1);
    expect(parseMessageLog(null)).toBeUndefined();
    expect(parseMessageLog({ enabled: true })).toBeUndefined();
    expect(parseMessageLog({ enabled: true, messages: [{ ...record, direction: "sideways" }] })).toBeUndefined();
    expect(parseMessageLog({ enabled: true, messages: [{ ...record, time: "now" }] })).toBeUndefined();
    expect(parseMessageLog({ error: "Not found." })).toBeUndefined();
  });

  it("shows a stranger's text as text, never as markup", () => {
    const log = { enabled: true, truncated: false, messages: [{ ...record, text: "<img src=x onerror=alert(1)>" }] };
    const html = render(h(MessagesPage, { load: async () => ({}), initial: log }));
    expect(html).not.toContain("<img");
    expect(html).toContain("&lt;img");
    expect(html).toContain("last 30 days");
  });

  it("says when the log is off or empty, and shows the retention", () => {
    expect(render(h(MessagesPage, { load: async () => ({}), initial: { enabled: false, messages: [], truncated: false } }))).toContain("not on");
    expect(render(h(MessagesPage, { load: async () => ({}), initial: { enabled: true, messages: [], truncated: false } }))).toContain("No messages in the last 30 days.");
  });
});
