import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminPage } from "../../AdminShell";
import { mockPrimary } from "../../transport";
import { LabsPage, LabsView, labsSaving, labsSettled } from "./LabsPage";
import { mockLabs, parseSwitches, transportLabs } from "./labsSource";

const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-admin", role: "admin", apiKey: false } as const;

describe("T15 labs cases", () => {
  it("lists every switch off by default with its effect and rollback", async () => {
    const switches = await mockLabs().list();
    expect(switches.length).toBeGreaterThan(0);
    expect(switches.every(item => !item.on && item.effect && item.rollback)).toBe(true);
    expect(switches.map(item => item.name)).toContain("diffusion_sidecar");
    const html = render(h(LabsPage, { source: mockLabs(), initial: switches }));
    expect(html).toContain("How to go back");
    expect(html).toContain("What it does");
    expect(html).not.toContain("checked");
  });

  it("persists changes through the transport on the selected node", async () => {
    const transport = mockPrimary();
    const source = transportLabs(transport, transport.primary);
    const member = transportLabs(transport, transport.nodes[1].id);
    expect(await source.set("diffusion_sidecar", true)).toBe("On");
    expect((await source.list()).find(item => item.name === "diffusion_sidecar")?.on).toBe(true);
    expect((await member.list()).every(item => !item.on)).toBe(true);
    await member.set("diffusion_sidecar", true);
    expect(await source.set("diffusion_sidecar", false)).toBe("Off");
    expect((await source.list()).every(item => !item.on)).toBe(true);
    expect((await member.list()).find(item => item.name === "diffusion_sidecar")?.on).toBe(true);
  });

  it("rejects a non-boolean change without altering the switch", async () => {
    const transport = mockPrimary();
    const node = transport.primary;
    const source = transportLabs(transport, node);
    await source.set("diffusion_sidecar", true);
    await expect(transport.run({
      node, action: "labs.set", inputs: { switch: "diffusion_sidecar", on: "false" },
    })).rejects.toThrow();
    expect((await source.list()).find(item => item.name === "diffusion_sidecar")?.on).toBe(true);
  });

  it("refuses a malformed answer", () => {
    expect(() => parseSwitches({ switches: [{ name: "x" }] })).toThrow();
    expect(() => parseSwitches(null)).toThrow();
  });

  it("mounts in the labs area of the shell", () => {
    const transport = mockPrimary();
    const node = transport.nodes[0];
    const html = render(h(AdminPage, { area: "labs", node, session, transport, openJob: () => {} }));
    expect(html).toContain("<h1>Labs on Primary</h1>");
  });

  it("F22b: shows Saving… on the changed row at once and announces the result there", async () => {
    const switches = [...await mockLabs().list(), { name: "other", on: false, effect: "e", rollback: "r" }];
    const saving = labsSaving({}, "diffusion_sidecar", true);
    const pending = render(h(LabsView, { switches, rows: saving, toggle: () => {} }));
    const row = (html: string, name: string) => html.split(`data-labs-row="${name}"`)[1].split("data-labs-row=")[0];
    expect(row(pending, "diffusion_sidecar")).toContain("Saving…");
    expect(row(pending, "diffusion_sidecar")).toContain('checked=""');
    expect(row(pending, "diffusion_sidecar")).toContain('disabled=""');
    expect(row(pending, "diffusion_sidecar")).toContain("aria-busy=\"true\"");
    expect(row(pending, "other")).not.toContain("disabled");
    expect(row(pending, "other")).not.toContain("Saving…");

    const saved = labsSettled(switches, saving, "diffusion_sidecar", true, { summary: "On" });
    expect(saved.switches.find(item => item.name === "diffusion_sidecar")?.on).toBe(true);
    const done = render(h(LabsView, { ...saved, toggle: () => {} }));
    expect(row(done, "diffusion_sidecar")).toContain('role="status" data-labs-phase="saved">Saved: On.</p>');

    const failed = labsSettled(switches, saving, "diffusion_sidecar", true, { failed: true });
    expect(failed.switches.find(item => item.name === "diffusion_sidecar")?.on).toBe(false);
    const refused = render(h(LabsView, { ...failed, toggle: () => {} }));
    expect(row(refused, "diffusion_sidecar")).toContain('role="alert" data-labs-phase="failed">Not saved: the switch is still Off.</p>');
    expect(row(refused, "diffusion_sidecar")).not.toContain("checked");
  });

  it("F22b: the page wires each switch to its own row state, not one page-wide lock", () => {
    const html = render(h(LabsPage, { source: mockLabs(), initial: [{ name: "diffusion_sidecar", on: false, effect: "e", rollback: "r" }] }));
    expect(html).toContain('data-labs-row="diffusion_sidecar"');
    expect(html).toContain('data-admin-control="labs-switch-diffusion_sidecar"');
  });

  it("F22b review: a greyed, refused or ok:false answer is a failure on the row, never Saved", async () => {
    const node = "primary";
    for (const answer of [{ summary: "Not on this platform.", greyed: true as const }, { ok: false, refused: "x", summary: "no" }, { ok: false, summary: "no" }]) {
      const transport = { ...mockPrimary(), fetchPicks: undefined, run: async () => answer };
      await expect(transportLabs(transport, node).set("diffusion_sidecar", true)).rejects.toThrow();
    }
  });

  it("F22b review: two rows settling in the same turn keep each other's result", () => {
    const switches = [{ name: "a", on: false, effect: "e", rollback: "r" }, { name: "b", on: false, effect: "e", rollback: "r" }];
    let rows = labsSaving(labsSaving({}, "a", true), "b", true);
    let state = switches;
    // The page applies each settlement as a functional update on the latest state.
    for (const name of ["a", "b"]) {
      state = labsSettled(state, {}, name, true, { summary: "On" }).switches;
      rows = labsSettled([switches.find(item => item.name === name)!], rows, name, true, { summary: "On" }).rows;
    }
    expect(state.map(item => item.on)).toEqual([true, true]);
    expect(Object.values(rows).map(row => row.phase)).toEqual(["saved", "saved"]);
  });
});
