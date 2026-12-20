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
const render = (offered?: (id: string) => boolean) =>
  renderToStaticMarkup(<PlacementBody view={view} offered={offered} toggleAccepts={() => {}} toggleDrain={() => {}} />);
const buttons = (html: string) => [...html.matchAll(/<button[^>]*>/g)].map(m => m[0]);

describe("PlacementBody offered actions", () => {
  it("shows no notice and enables every control when offered is not given", () => {
    const html = render();
    expect(html).not.toContain(t["admin.placement.drainUnavailable"]);
    expect(html).not.toMatch(/disabled/);
  });
  it("shows the drain-unavailable notice only when neither drain nor undrain is offered", () => {
    expect(render(id => id === "placement.set")).toContain(t["admin.placement.drainUnavailable"]);
    expect(render(id => id === "node.drain")).not.toContain(t["admin.placement.drainUnavailable"]);
    expect(render(id => id === "node.undrain")).not.toContain(t["admin.placement.drainUnavailable"]);
  });
  it("disables each drain button by the action it would run", () => {
    const [alpha, beta] = buttons(render(id => id === "node.drain"));
    expect(alpha).not.toContain("disabled");
    expect(beta).toContain("disabled");
    const [alpha2, beta2] = buttons(render(id => id === "node.undrain"));
    expect(alpha2).toContain("disabled");
    expect(beta2).not.toContain("disabled");
  });
  it("disables the accepts checkboxes when placement.set is not offered", () => {
    const boxes = (html: string) => [...html.matchAll(/<input[^>]*>/g)].map(m => m[0]);
    expect(boxes(render(id => id === "node.drain")).every(b => b.includes("disabled"))).toBe(true);
    expect(boxes(render(id => id === "placement.set")).some(b => b.includes("disabled"))).toBe(false);
  });
});
