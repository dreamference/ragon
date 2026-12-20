import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { PlacementBody } from "./Placement";
import type { PlacementView } from "./placementFlow";
import { placementText as t } from "./text";

const view: PlacementView = {
  nodes: [
    { node: "alpha", accepts: true, reservedFor: null, drained: false },
    { node: "beta", accepts: false, reservedFor: null, drained: true },
  ],
  recent: [],
};
const noop = () => undefined;
const render = (offered?: (id: string) => boolean) =>
  renderToStaticMarkup(<PlacementBody view={view} offered={offered} toggleAccepts={noop} toggleDrain={noop} />);
const buttons = (html: string) => html.match(/<button[^>]*>/g) ?? [];
const boxes = (html: string) => html.match(/<input[^>]*>/g) ?? [];

describe("PlacementBody offered gating", () => {
  it("shows no hint and enables every control when offered is absent", () => {
    const html = render();
    expect(html).not.toContain(t["admin.placement.drainUnavailable"]);
    expect([...buttons(html), ...boxes(html)].some(tag => tag.includes("disabled"))).toBe(false);
  });

  it("shows the unavailable hint when neither drain nor undrain is offered", () => {
    const html = render(id => id === "placement.set");
    expect(html).toContain(t["admin.placement.drainUnavailable"]);
    expect(buttons(html).every(tag => tag.includes("disabled"))).toBe(true);
    expect(boxes(html).some(tag => tag.includes("disabled"))).toBe(false);
  });

  it("hides the hint when only undrain is offered and disables per node state", () => {
    const html = render(id => id === "node.undrain");
    expect(html).not.toContain(t["admin.placement.drainUnavailable"]);
    const [alphaBtn, betaBtn] = buttons(html);
    expect(alphaBtn).toContain("disabled");
    expect(betaBtn).not.toContain("disabled");
    expect(boxes(html).every(tag => tag.includes("disabled"))).toBe(true);
  });
});
