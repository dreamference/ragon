// Unit tests for the SideChat pane: rendered states, the recap note's words, and the composer's affordances.
import { describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { SideChat, type SideChatProps } from "./SideChat";
import type { SideMessage } from "./sidechatstate";

const base: SideChatProps = {
  title: "Main thread",
  recapped: 0,
  messages: [],
  running: false,
  keepDisabled: false,
  onSend: vi.fn(),
  onKeep: vi.fn(),
  onClose: vi.fn(),
};

function render(props: SideChatProps): string {
  return renderToStaticMarkup(createElement(SideChat, props));
}

describe("SideChat", () => {
  it("shows the header, the no-recap note, and an empty, disabled composer", () => {
    const html = render(base);
    expect(html).toContain('aside class="side-chat" aria-label="Side chat"');
    expect(html).toContain("<strong>Side chat</strong>");
    expect(html).toContain('class="side-chat-of" title="Main thread">Main thread</span>');
    expect(html).toContain("Not saved: closing it deletes it.");
    expect(html).toContain("there is no recap to carry.");
    expect(html).not.toContain("side-chat-message");
    expect(html).toContain('aria-label="Side chat message"');
    expect(html).toContain('placeholder="Ask beside the chat…"');
    expect(html).toContain('aria-label="Send to the side chat" disabled');
    expect(html).toContain('title="Copy this side chat into a saved chat">Keep as a chat</button>');
    expect(html).toContain('aria-label="Close the side chat" title="Close: the side chat is deleted"');
  });

  it("pluralizes the recap note, renders user and agent messages, and shows the working line", () => {
    const messages: SideMessage[] = [
      { id: "m1", role: "user", text: "a question" },
      { id: "m2", role: "agent", text: "# A heading" },
    ];
    const html = render({ ...base, title: "Other thread", recapped: 3, messages, running: true, keepDisabled: true });
    expect(html).toContain('class="side-chat-of" title="Other thread">Other thread</span>');
    expect(html).toContain("Your first message carries this chat&#x27;s recap, its 3 latest messages.");
    expect(html).toContain('class="side-chat-message user">a question</div>');
    expect(html).toContain('class="side-chat-message agent markdown">');
    expect(html).toContain(">A heading</h1>");
    expect(html).toContain('class="side-chat-message agent working" role="status">Working…</div>');
    expect(html).toContain('class="link-button" disabled');
  });

  it("keeps the singular recap note for one message", () => {
    const messages: SideMessage[] = [{ id: "m1", role: "user", text: "one word" }];
    expect(render({ ...base, recapped: 1, messages })).toContain("its 1 latest message.");
  });
});
