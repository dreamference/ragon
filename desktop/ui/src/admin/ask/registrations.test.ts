// The page side of the Ask Ragon reference stays in step with the pages (spec §18.2, §18.3).
// `npx vitest run src/admin/ask -u` rewrites pages.generated.json after a page gains or loses a control; then run
// `.venv/bin/python scripts/gen_admin_ask_reference.py` to rejoin ragon-rs/web/admin-reference.json.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import reference from "../../../../../ragon-rs/web/admin-reference.json";
import { AdminPage } from "../AdminShell";
import { areas, type Area } from "../english";
import { askCatalogueForms, presentedActions } from "../production";
import { mockPrimary, previewActions, type AdminTransport, type Session } from "../transport";
import { mounted, mountedSources, sources, unregisteredControls } from "./mountedSources";
import { classify, CUSTOM_FORMS, literalAnchors, pageRegistrations } from "./registrations";

import { resolveProposal, resolveTarget } from "./resolve";

const switches = vi.hoisted(() => ({ models: undefined as boolean | undefined }));
vi.mock("../askSwitch", async original => {
  const built = await original<typeof import("../askSwitch")>();
  return {
    ...built,
    get ASK_MODELS_CATALOGUE_IN_APP() { return switches.models ?? built.ASK_MODELS_CATALOGUE_IN_APP; },
  };
});
afterEach(() => { switches.models = undefined; });

const registrations = pageRegistrations(mountedSources(), [...presentedActions(), ...askCatalogueForms(), ...previewActions()]);
const registered = new Set(registrations.map(item => `${item.page}/${item.id}`));
const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

/**
 * The shell's own controls, never a destination: the node picker (a destination selects its node itself) and the
 * confirmation's proof field (step-up and typed confirmation are the page's trusted controls, spec §18.2).
 */
const SHELL_CONTROLS: [string, string][] = [
  ["../AdminShell.tsx", "value={node.id}"],
  ["../ActionForm.tsx", "value={proof}"],
  ["../ActionForm.tsx", "type={accounts ? \"password\" : \"text\"}"], // the proof field, uncontrolled so a password never reaches markup
  ["../ActionForm.tsx", "value={typed}"],
  ["../ActionForm.tsx", "value={name}"], // the typed node name of a protection switched off (owner Q76b)
  // The read-only field shows a one-time value for a hand copy after the clipboard refused it.
  ["../ActionForm.tsx", "aria-label={en.manualCopyLabel(label)}"],
  // The first-run wizard is the shell's overlay, not a page of the fleet: nothing navigates into it.
  ["../pages/first-run/FirstRunWizard.tsx", 'name="first-run-role"'],
  // The idle lock's unlock password is a proof field, like the confirmation's.
  ["../AdminShell.tsx", 'data-admin-control="idle-unlock-password"'],
  // Admin's own sign-in: it stands in the place of the pages, before the Ask box is there.
  ["../AdminShell.tsx", 'data-admin-control="admin-password"'],
  ["../pages/nodes/move/MovePage.tsx", 'name="password"'],
  // The menu's area filter and the command palette find pages; neither is a control of a page.
  ["../AdminShell.tsx", 'data-admin-control="areas-filter"'],
  ["../palette/Palette.tsx", 'data-admin-control="palette-query"'],
  // Settings › Language is this device's display choice, not a node setting: not an Ask destination.
  ["../LanguageSettings.tsx", "value={choice}"],
];

describe("the Ask reference's page side", () => {
  it("is the committed pages.generated.json", async () => {
    await expect(`${JSON.stringify(registrations, null, 2)}\n`).toMatchFileSnapshot("./pages.generated.json");
  });

  it("is joined unchanged into ragon-rs/web/admin-reference.json", () => {
    const joined = (reference as unknown as { controls: { page: string; id: string }[] }).controls.map(item => `${item.page}/${item.id}`);
    expect(joined.sort()).toEqual(Array.from(registered).sort());
  });

  it("registers the Nodes area's remove dialog, so the box can propose removing a node (RQ-44.1, spec §18.3)", () => {
    for (const id of ["nodes/node.remove", "nodes/node.remove.name", "nodes/node.remove.wipe"]) expect(registered).toContain(id);
    const remove = (reference as unknown as { actions: { id: string; proposable: boolean; scope: string }[] }).actions.find(item => item.id === "node.remove");
    expect(remove).toMatchObject({ proposable: true, scope: "primary" });
  });

  it.each([false, true])("registers and resolves Models catalogue cards with the switch set to %s", enabled => {
    switches.models = true;
    const modelForms = askCatalogueForms().filter(action => action.area === "models");
    const expected = [
      "clear.model-cache", "clear.tensorize-cache", "diffusion-model.set", "diffusion-model.set.name",
      "main-model.inspect", "main-model.inspect.deep", "main-model.set", "main-model.set.modelName",
      "model.download", "model.download.all", "model.download.model", "model.download.tensorize", "model.list",
    ];
    // The main model picker is a destination either way; the switch covers the other Models cards.
    const offered = enabled ? expected : ["main-model.set", "main-model.set.modelName"];
    switches.models = enabled;
    const actionIds = askCatalogueForms();
    const controls = pageRegistrations({}, actionIds).filter(item => item.page === "models").map(item => item.id);
    expect(controls.sort()).toEqual(offered);
    expect(actionIds.filter(item => item.area !== "models").map(item => item.id)).toEqual(["node.remove"]);

    const preview = mockPrimary();
    const [node] = preview.nodes;
    const absent = { ...node, id: "other-node" };
    const transport: AdminTransport = {
      ...preview, nodes: [node, absent], catalogue: id => id === node.id ? modelForms : [],
      picks: () => ["sample-model"],
    };
    const html = render(h(AdminPage, { area: "models", node, session: admin, transport, openJob: () => {} }));
    const ids = [...html.matchAll(/data-ask-id="([^"]+)" data-ask-page="models"/g)].map(([, id]) => id);
    expect(ids.sort()).toEqual(offered);
    expect(html).toContain('data-admin-control="main-model.set"');

    const field = { area: "models" as const, control: "main-model.set.modelName" };
    const stale = () => "Stale reference label";
    expect(resolveTarget(transport, field, node, stale)?.control).toBe(field.control);
    expect(resolveTarget(transport, { ...field, node: absent.id }, node, stale)).toBeNull();
    expect(resolveProposal(transport, { action: "main-model.set", node: node.id, inputs: { modelName: "sample-model" } }).ok)
      .toBe(true);
  });

  it("registers the Models area's main model form, so the box can point at its model picker (spec §18.3 row 33)", () => {
    for (const id of ["models/main-model.set", "models/main-model.set.modelName"]) expect(registered).toContain(id);
    const set = (reference as unknown as { actions: { id: string; proposable: boolean; pages: string[] }[] }).actions.find(item => item.id === "main-model.set");
    expect(set).toMatchObject({ proposable: false, pages: ["models"] });
  });

  it("renders the main model form's picker anchor on the Models area of a node that offers it (spec §18.3 row 33)", () => {
    const base = mockPrimary();
    const form = askCatalogueForms().find(action => action.id === "main-model.set")!;
    const transport = Object.assign(Object.create(base), {
      catalogue: (node: string) => [...base.catalogue(node).filter(action => action.id !== form.id), form],
      picks: () => [],
    }) as typeof base;
    const html = render(h(AdminPage, { area: "models", node: transport.nodes[0], session: admin, transport, openJob: () => {} }));
    const anchors = Array.from(html.matchAll(/<[a-z]+\b([^>]*data-ask-id="([^"]*)"[^>]*)>/g),
      ([, attributes, id]) => `${/data-ask-page="([^"]*)"/.exec(attributes)?.[1]}/${id}`);
    expect(anchors).toContain("models/main-model.set.modelName");
  });

  it("anchors every form control of every mounted page", () => {
    expect(mounted()).toContain("../pages/accounts/AccountsPage.tsx");
    expect(unregisteredControls(mountedSources(), SHELL_CONTROLS), "register each control with askAnchor(page, id), or data-ask-part for a piece of one")
      .toEqual([]);
  });

  it("leaves the Ask box and the shell's confirmation out of the page scan, and still finds a bare page control", () => {
    // Once the shell mounts the Ask box (rel11/ask-ui-panel), its own question box and search, and the typed
    // phrase of the confirmation, are not page controls: they are no destination.
    const files = {
      "../ask/AskBox.tsx": `<textarea value={draft} onChange={edit} />`,
      "../ask/ReferenceSearch.tsx": `<input type="search" value={query} />`,
      "../ActionForm.tsx": `<input value={typed} onChange={type} /><input value={proof} />`,
      "../pages/x/XPage.tsx": `<input {...askAnchor("x", "x.name")} /><input value={bare} />`,
    };
    expect(unregisteredControls(files, SHELL_CONTROLS)).toEqual(["../pages/x/XPage.tsx:1 <input>"]);
  });

  it("names a registered control in every data-ask-part", () => {
    const parts = Object.values(sources).flatMap(source => Array.from(source.matchAll(/data-ask-part="([^"]+)"/g), match => match[1]));
    expect(parts.length).toBeGreaterThan(0);
    for (const part of parts) expect(registrations.some(item => item.id === part), part).toBe(true);
  });

  it("keeps computed ids to the two renderers of presented actions", () => {
    const computed = Object.entries(sources)
      .filter(([path, source]) => !path.startsWith("./") && !path.includes("/ask/") && /askAnchor\(\s*(?!"[a-zA-Z]+",\s*"[^"`$]+")/.test(source))
      .map(([path]) => path).sort();
    expect(computed).toEqual(["../ActionForm.tsx", "../pages/developer/DeveloperPage.tsx"]);
  });

  it("renders only registered anchors on every page of the preview fleet", () => {
    const transport = mockPrimary();
    const seen = new Set<string>();
    for (const node of transport.nodes) {
      for (const area of Object.keys(areas) as Area[]) {
        const html = render(h(AdminPage, { area, node, session: admin, transport, openJob: () => {}, developerEnabled: true }));
        for (const [, attributes] of html.matchAll(/<[a-z]+\b([^>]*data-ask-id="[^"]*"[^>]*)>/g)) {
          const id = /data-ask-id="([^"]*)"/.exec(attributes)![1];
          const page = /data-ask-page="([^"]*)"/.exec(attributes)?.[1];
          expect(page, id).toBe(area);
          seen.add(`${page}/${id}`);
        }
      }
    }
    expect(seen.size).toBeGreaterThan(10);
    // The preview has no account list, so its Accounts page is the plain forms; the page every node with a list
    // shows picks the person from its table and has no name input to register.
    seen.delete("accounts/node.user.reset.name");
    for (const item of seen) expect(registered.has(item), item).toBe(true);
  });

  it("classifies actions, inputs, facts and page controls", () => {
    expect(classify("node.user.invite")).toEqual({ kind: "action", action: "node.user.invite" });
    expect(classify("node.user.invite.expires")).toEqual({ kind: "field", action: "node.user.invite", field: "expires" });
    expect(classify("fact.forge.role")).toEqual({ kind: "fact" });
    expect(classify("accounts.stop-kind")).toEqual({ kind: "control" });
    expect(classify("node.user.invite.password")).toEqual({ kind: "control" });
  });

  it("registers a row's control per row, and per node when the row call names one", () => {
    expect(literalAnchors('askRow("accounts", "node.user.purge", entry.selector)')).toEqual([
      { page: "accounts", id: "node.user.purge", kind: "action", action: "node.user.purge", perNode: false, perRow: true },
    ]);
    expect(literalAnchors('askRow("dashboard", "fleet.tag.remove", tag, card.id)')[0]).toMatchObject({ perNode: true, perRow: true });
    expect(() => pageRegistrations({ a: 'askRow("accounts", "node.user.purge", x)', b: 'askAnchor("accounts", "node.user.purge")' }, []))
      .toThrow(/both per row and once/);
  });

  it("registers computed form anchors only where a form presents the action", () => {
    const keys = registrations.filter(item => item.page === "keys").map(item => item.id);
    expect(keys).toContain("admin.key.revoke");
    expect(keys).not.toContain("admin.key.revoke.key");
    expect(registrations.some(item => item.page === "server" && item.id === "server.start")).toBe(true);
    expect(registrations.some(item => item.page === "sidecars" && item.id === "airgap.set.level")).toBe(false);
    for (const [page, ids] of Object.entries(CUSTOM_FORMS)) {
      const pageSource = Object.entries(sources).filter(([path]) => path.startsWith(`../pages/${page}/`)).map(([, text]) => text).join("\n");
      for (const id of ids!) expect(pageSource, `${page} shows ${id} as a form`).toContain(`"${id}"`);
    }
  });

  it("anchors the dashboard's one-click fix of every problem kind that has one", () => {
    const fixes = Array.from(sources["../pages/dashboard/dashboardModel.ts"].matchAll(/actionId: "([^"]+)"/g), match => match[1]);
    expect(fixes.length).toBeGreaterThanOrEqual(4);
    for (const id of fixes) expect(registered.has(`dashboard/${id}`), id).toBe(true);
  });

  it("refuses an unknown page and a control both per node and page-wide", () => {
    expect(() => literalAnchors('askAnchor("nowhere", "x")')).toThrow(/unknown page/);
    expect(() => pageRegistrations({ a: 'askAnchor("forge", "fact.forge.role")', b: 'askAnchor("forge", "fact.forge.role", id)' }, []))
      .toThrow(/both per node and page-wide/);
  });
});
