import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminPage } from "../../AdminShell";
import { mockPrimary } from "../../transport";
import { LabsPage } from "./LabsPage";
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

  it("persists a change through labs.set and reads it back through labs.list", async () => {
    const transport = mockPrimary();
    const source = transportLabs(transport, transport.primary);
    await source.set("diffusion_sidecar", true);
    expect((await source.list()).find(item => item.name === "diffusion_sidecar")?.on).toBe(true);
    await source.set("diffusion_sidecar", false);
    expect((await source.list()).every(item => !item.on)).toBe(true);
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
});
