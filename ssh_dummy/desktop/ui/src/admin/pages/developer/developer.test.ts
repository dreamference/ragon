import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminLayout, AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";
import { mockPrimary, type Session } from "../../transport";
import {
  allowsDeveloperAction,
  developerActions,
  parseInstancesInput,
  parseSourceCapability,
  validateDeveloperInputs,
} from "./developer";
import { DeveloperPage, DeveloperSettings, RunOutcome } from "./DeveloperPage";
import { vi } from "vitest";

const admin: Session = {
  reachable: true,
  accounts: true,
  local: false,
  signedIn: true,
  user: "ana",
  role: "admin",
  apiKey: false,
};
const noop = () => {};

describe("A55 Developer area, Settings switch, and source-capability gate", () => {
  it("parses source capability fail-closed and scopes codex vs desktop actions", () => {
    expect(parseSourceCapability(null)).toBeNull();
    expect(parseSourceCapability({})).toBeNull();
    expect(parseSourceCapability({ hasSource: true, sources: "spoofed" })).toBeNull();
    expect(parseSourceCapability({ sources: { codex: true, desktop: "bad" } })).toBeNull();

    const codexOnly = parseSourceCapability({ hasSource: false, sources: { codex: true, desktop: false } });
    expect(codexOnly).toEqual({ hasSource: true, codex: true, desktop: false });
    expect(allowsDeveloperAction("codex.build", codexOnly)).toBe(true);
    expect(allowsDeveloperAction("audit.egress", codexOnly)).toBe(true);
    expect(allowsDeveloperAction("swe-bench.run", codexOnly)).toBe(true);
    expect(allowsDeveloperAction("desktop.build", codexOnly)).toBe(false);

    const desktopOnly = parseSourceCapability({ sources: { codex: false, desktop: true } });
    expect(allowsDeveloperAction("desktop.build", desktopOnly)).toBe(true);
    expect(allowsDeveloperAction("codex.build", desktopOnly)).toBe(false);
    expect(allowsDeveloperAction("swe-bench.status", null)).toBe(false);
  });

  it("keeps the Developer area off by default and hides Settings switch, nav, and actions without source or when unknown", () => {
    const withSource = mockPrimary();
    const defaultShell = render(h(AdminLayout, { session: admin, modes: null, transport: withSource, phone: false }));
    expect(defaultShell).not.toContain(">Developer</a>");

    const enabledShell = render(
      h(AdminLayout, { session: admin, modes: null, transport: withSource, phone: false, initialDeveloper: true }),
    );
    expect(enabledShell).toContain(">Developer</a>");

    const sourceless = mockPrimary({
      developer: { primary: { hasSource: false }, member: { hasSource: null } },
    });
    for (const target of ["primary", "member"]) {
      const shell = render(
        h(AdminLayout, {
          session: admin,
          modes: null,
          transport: sourceless,
          phone: false,
          initialNode: target,
          initialDeveloper: true,
          initialArea: "developer",
        }),
      );
      expect(shell).not.toContain(">Developer</a>");
      expect(shell).toContain("Fleet overview");

      const settingsHtml = render(
        h(AdminPage, {
          area: "settings",
          node: sourceless.nodes.find(item => item.id === target)!,
          session: admin,
          transport: sourceless,
          openJob: noop,
          developerEnabled: true,
        }),
      );
      expect(settingsHtml).not.toContain("Enable Developer area");
      expect(settingsHtml).toContain("Area unavailable");

      const devHtml = render(
        h(AdminPage, {
          area: "developer",
          node: sourceless.nodes.find(item => item.id === target)!,
          session: admin,
          transport: sourceless,
          openJob: noop,
          developerEnabled: true,
        }),
      );
      expect(devHtml).toContain("Area unavailable");
      expect(sourceless.catalogue(target).filter(action => action.area === "developer")).toEqual([]);
    }
  });

  it("renders Settings switch and Developer sections on source-capable installs and enforces backend refusals", async () => {
    const transport = mockPrimary({
      developer: { member: { hasSource: false } },
    });
    const settingsOff = render(
      h(DeveloperSettings, { node: transport.nodes[0], enabled: false, onChange: noop }),
    );
    expect(settingsOff).toContain("Enable Developer area");
    expect(settingsOff).toContain("Developer area is off.");
    expect(settingsOff).not.toContain("checked=\"\"");

    const devPage = render(
      h(DeveloperPage, { node: transport.nodes[0], session: admin, transport, openJob: noop, openArea: noop }),
    );
    // The sections sit one level below the page heading.
    expect([...devPage.matchAll(/<h3([^>]*)>/g)].every(match => match[1] === ' aria-level="2"')).toBe(true);
    expect(devPage).toContain("Egress audit");
    expect(devPage).toContain("Builds from source");
    expect(devPage).toContain("Codex tests");
    expect(devPage).toContain("SWE-bench");
    expect(devPage).toContain("Open Jobs page");
    for (const action of developerActions) {
      expect(devPage).toContain(action.label);
    }

    await expect(transport.run({ node: "member", action: "codex.build", inputs: {} })).rejects.toThrow();
    const jobReply = await transport.run({ node: "primary", action: "audit.egress", inputs: { surface: "web" } });
    expect("job" in jobReply && typeof jobReply.job === "string").toBe(true);
    expect(transport.jobs("primary")).toHaveLength(1);
  });

  it("validates SWE-bench oneOf/atMostOne rules and gates production catalogue per node after dashboard.summary", async () => {
    expect(parseInstancesInput("astropy__astropy-12907, django__django-11099")).toEqual({
      items: ["astropy__astropy-12907", "django__django-11099"],
    });
    expect("error" in parseInstancesInput("not-an-instance")).toBe(true);
    expect(validateDeveloperInputs("swe-bench.pin-images", { new: false })).toBeTruthy();
    expect(validateDeveloperInputs("swe-bench.pin-images", { accept: ["img1"], new: true })).toBeTruthy();
    expect(validateDeveloperInputs("swe-bench.pin-images", { new: true })).toBeNull();
    expect(validateDeveloperInputs("swe-bench.run", { instances: ["a__b-1"], subset: "slice.txt" })).toBeTruthy();

    const PRIMARY = "11111111-1111-4111-8111-111111111111";
    const MEMBER = "22222222-2222-4222-8222-222222222222";
    const prod = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return {
          status: 200,
          body: {
            primary: PRIMARY,
            nodes: [
              { id: PRIMARY, name: "Primary", state: "online" },
              { id: MEMBER, name: "Member", state: "online" },
            ],
          },
        };
      }
      if (message.type === "admin/catalogue") {
        return {
          status: 200,
          body: {
            actions: {
              "dashboard.summary": { risk: "read" },
              "audit.egress": { risk: "read", long: true },
              "codex.build": { risk: "change", long: true },
              "desktop.build": { risk: "change", long: true },
              "codex.test": { risk: "change", long: true },
              "swe-bench.status": { risk: "read" },
            },
          },
        };
      }
      if (message.type === "admin/run" && message.action === "dashboard.summary") {
        const sources = message.node === PRIMARY
          ? { codex: true, desktop: false }
          : { codex: false, desktop: false };
        return {
          status: 200,
          body: {
            ok: true,
            risk: "read",
            result: { ok: true, fields: { nodeId: message.node, hasSource: sources.codex, sources } },
          },
        };
      }
      if (message.type === "admin/run" && message.node === MEMBER) {
        return { status: 403, body: { ok: false, refused: "no_source", error: "No source" } };
      }
      throw new Error(`unexpected ${JSON.stringify(message)}`);
    }, true);

    // Unknown before probing -> hidden on both nodes.
    expect(prod.sourceCapability!(PRIMARY)).toBeNull();
    expect(prod.catalogue(PRIMARY).filter(item => item.area === "developer")).toEqual([]);

    expect(await prod.probeSourceCapability!(PRIMARY)).toEqual({
      hasSource: true,
      codex: true,
      desktop: false,
    });
    expect(prod.catalogue(PRIMARY).filter(item => item.area === "developer").map(item => item.id)).toEqual([
      "audit.egress",
      "codex.build",
      "codex.test",
      "swe-bench.status",
    ]);

    expect(await prod.probeSourceCapability!(MEMBER)).toEqual({
      hasSource: false,
      codex: false,
      desktop: false,
    });
    expect(prod.catalogue(MEMBER).filter(item => item.area === "developer")).toEqual([]);
    await expect(prod.run({ node: MEMBER, action: "codex.build", inputs: {} })).rejects.toThrow();
  });
});

describe("F21 Developer tool families", () => {
  it("folds each tool family under its heading with a short explanation, and SWE-bench steps one by one", () => {
    const transport = mockPrimary();
    const html = render(h(DeveloperPage, { node: transport.nodes[0], session: admin, transport, openJob: noop, openArea: noop }));
    for (const [title, note] of [
      ["Egress audit", "Checks that a surface sends nothing off the node"],
      ["Builds from source", "Rebuilds the agent or the desktop app"],
      ["Codex tests", "Runs the patched agent&#x27;s own test suite"],
      ["SWE-bench", "Sets up, runs and scores the SWE-bench benchmark"],
    ]) {
      expect(html).toContain(`<details class="admin-developer-group" aria-label="${title}"><summary><h3 aria-level="2">${title}</h3></summary><p class="admin-help">${note}`);
    }
    expect(html).not.toContain("<details open");
    expect(html).toMatch(/<details class="admin-action" aria-label="[^"]+"><summary><h4 aria-level="3">/);
  });

  it("offers View job after a run that started a job", () => {
    const openJob = vi.fn();
    expect(render(h(RunOutcome, { summary: "Build queued.", job: "job-7", openJob }))).toContain("Build queued. <button type=\"button\" data-admin-control=\"developer-view-job\">View job</button>");
    expect(render(h(RunOutcome, { summary: "Refused.", openJob }))).not.toContain("View job");
    const element = RunOutcome({ summary: "Build queued.", job: "job-7", openJob })!;
    const fragment = (element.props.children as { props: { children: unknown[] } }[])[1];
    const button = fragment.props.children[1] as { props: { onClick(): void } };
    button.props.onClick();
    expect(openJob).toHaveBeenCalledExactlyOnceWith("job-7");
  });

  it("announces a failed check as an alert and shows no job", () => {
    const html = render(h(RunOutcome, { summary: "Check the marked fields.", openJob: vi.fn(), alert: true }));
    expect(html).toBe('<p role="alert">Check the marked fields.</p>');
  });
});
