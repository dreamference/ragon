import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { mockPrimary } from "../transport";
import type { Action } from "../transport";
import { AskRagon, Help } from "./Help";
import { askPrompt, docsLink, type AskContext } from "./helpText";

const transport = mockPrimary();
const actions = transport.nodes.flatMap(node => transport.catalogue(node.id));
const status = actions.find(action => action.id === "status")!;
/** An action with no help text anywhere: `area` kept as `Action["area"]` so the literal does not widen to string. */
const unknown: Pick<Action, "id" | "area"> = { id: "nobody.knows", area: "dashboard" };

describe("Help", () => {
  it("renders the action's explanation with a docs link to docsLink(area, id)", () => {
    const html = render(h(Help, { action: status }));
    expect(html).toContain('class="admin-help"');
    expect(html).toContain(docsLink(status.area, status.id));
  });

  it("renders the field's help text when `field` is given", () => {
    const stop = actions.find(action => action.id === "server.stop")!;
    const html = render(h(Help, { action: stop, field: "port" }));
    expect(html).toContain('class="admin-help"');
    expect(html).toContain(docsLink(stop.area, stop.id));
  });

  it("renders nothing for an action with no help text", () => {
    expect(render(h(Help, { action: unknown }))).toBe("");
  });

  it("renders nothing for a field with no help text", () => {
    expect(render(h(Help, { action: unknown, field: "what" }))).toBe("");
  });
});

describe("AskRagon", () => {
  it("opens Ask with askPrompt(context) on click", () => {
    const context: AskContext = { area: "dashboard", node: "Primary", action: status };
    const open = vi.fn();
    const button = AskRagon({ context, open });
    button.props.onClick();
    expect(open).toHaveBeenCalledExactlyOnceWith(askPrompt(context));
  });
});
