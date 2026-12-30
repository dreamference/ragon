// @vitest-environment happy-dom
import { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { Placement, PlacementBody } from "./Placement";
import { mockPlacement, type PlacementView } from "./placementFlow";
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
const boxes = (html: string) => [...html.matchAll(/<input[^>]*>/g)].map(m => m[0]);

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
    expect(boxes(render(id => id === "node.drain")).every(b => b.includes("disabled"))).toBe(true);
    expect(boxes(render(id => id === "placement.set")).some(b => b.includes("disabled"))).toBe(false);
  });
});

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

describe("PlacementBody set-aside notice", () => {
  it("shows the sentence only when the primary set old rules aside", () => {
    const told = renderToStaticMarkup(<PlacementBody view={{ ...view, setAside: true }} toggleAccepts={() => {}} toggleDrain={() => {}} />);
    expect(told).toContain(`<p role="status">${t["admin.placement.setAside"]}</p>`);
    expect(render()).not.toContain(t["admin.placement.setAside"]);
  });
});

// Expected failure for bug #6093: cancellation currently triggers the save-error path.
it.fails("cancels a drain without saving, reloading or showing an error", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  const transport = mockPlacement(view);
  const confirm = vi.fn(async () => false);
  try {
    await act(async () => root.render(<Placement transport={transport} confirm={confirm} openJob={() => {}} />));
    const drain = host.querySelector<HTMLButtonElement>('[data-admin-control="placement.drain"]')!;
    await act(async () => drain.click());

    expect(confirm).toHaveBeenCalledOnce();
    expect.soft(transport.calls).toEqual(["placement.show {}"]);
    expect.soft(host.querySelector('[role="alert"]')).toBeNull();
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
