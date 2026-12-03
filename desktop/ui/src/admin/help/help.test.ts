import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { areas } from "../english";
import { mockPrimary } from "../transport";
import { AskRagon, Help } from "./Help";
import { askPrompt, docsLink, hasHelp, requiredKeys } from "./helpText";

const transport = mockPrimary();
const actions = transport.nodes.flatMap(node => transport.catalogue(node.id));

describe("T39 help and Ask Ragon", () => {
  it("gives every action and every field a help key", () => {
    expect(actions.length).toBeGreaterThan(0);
    for (const action of actions) for (const key of requiredKeys(action)) expect(hasHelp(key), key).toBe(true);
  });

  it("renders the help with a relative docs link", () => {
    for (const action of actions) {
      const html = render(h(Help, { action }));
      expect(html).toContain("admin-help");
      expect(html).toContain(docsLink(action.area, action.id));
      expect(docsLink(action.area, action.id)).not.toMatch(/^[a-z]+:|\/\//);
      expect(Object.keys(areas)).toContain(action.area);
    }
  });

  it("passes only the page's context to Ask, no value and no credential", () => {
    const action = actions.find(entry => entry.id === "node.user.reset")!;
    const prompt = askPrompt({ area: "Accounts", node: "Primary", action });
    expect(prompt).toContain("Accounts");
    expect(prompt).toContain("Primary");
    expect(prompt).toContain(action.id);
    expect(prompt).not.toMatch(/token|password|secret|Bearer|\/api\/admin/i);
    const open = vi.fn();
    const button = AskRagon({ context: { area: "Accounts", node: "Primary", action }, open });
    button.props.onClick();
    expect(open).toHaveBeenCalledExactlyOnceWith(prompt);
    expect(render(h(AskRagon, { context: { area: "Accounts", node: "Primary" }, open }))).toContain("Ask Ragon");
  });
});
