// The page side of the Ask Ragon reference stays in step with the pages (spec §18.2, §18.3).
// `npx vitest run src/admin/ask -u` rewrites pages.generated.json after a page gains or loses a control; then run
// `.venv/bin/python scripts/gen_admin_ask_reference.py` to rejoin ragon-rs/web/admin-reference.json.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import reference from "../../../../../ragon-rs/web/admin-reference.json";
import { AdminPage } from "../AdminShell";
import { areas, type Area } from "../english";
import { catalogueForms, presentedActions, registeredCatalogueActions } from "../production";
import { mockPrimary, previewActions, type Session } from "../transport";
import { mounted, mountedSources, sources, unregisteredControls } from "./mountedSources";
import { CATALOGUE_FORM_AREAS, classify, CUSTOM_FORMS, literalAnchors, pageRegistrations } from "./registrations";

const registrations = pageRegistrations(mountedSources(), [...presentedActions(), ...registeredCatalogueActions(), ...previewActions()]);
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
  // The read-only field shows a one-time value for a hand copy after the clipboard refused it.
  ["../ActionForm.tsx", "aria-label={en.manualCopyLabel(label)}"],
  // The first-run wizard is the shell's overlay, not a page of the fleet: nothing navigates into it.
  ["../pages/first-run/FirstRunWizard.tsx", 'name="first-run-role"'],
  // The idle lock's unlock password is a proof field, like the confirmation's.
  ["../AdminShell.tsx", 'data-admin-control="idle-unlock-password"'],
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

  it("registers every catalogue card of the models area and keeps unregistered catalogue areas out", () => {
    expect(CATALOGUE_FORM_AREAS.has("models")).toBe(true);
    const allCards = catalogueForms();
    expect(allCards.length).toBeGreaterThan(50);
    for (const area of CATALOGUE_FORM_AREAS) {
      const cards = allCards.filter(action => action.area === area);
      expect(cards.length, area).toBeGreaterThan(0);
      for (const card of cards) {
        expect(registered.has(`${area}/${card.id}`), `${area}/${card.id}`).toBe(true);
        for (const field of Object.keys(card.inputs)) {
          expect(registered.has(`${area}/${card.id}.${field}`), `${area}/${card.id}.${field}`).toBe(true);
        }
      }
      const base = mockPrimary();
      const transport = { ...base, catalogue: (node: string) => [...base.catalogue(node), ...cards] };
      const html = render(h(AdminPage, { area, node: transport.nodes[0], session: admin, transport, openJob: () => {} }));
      const anchored = Array.from(html.matchAll(/<[a-z]+\b([^>]*data-ask-id="[^"]*"[^>]*)>/g), ([, attrs]) => ({
        id: /data-ask-id="([^"]*)"/.exec(attrs)![1],
        page: /data-ask-page="([^"]*)"/.exec(attrs)?.[1],
      }));
      expect(anchored.length, area).toBeGreaterThan(0);
      for (const item of anchored) {
        expect(item.page, item.id).toBe(area);
        expect(registered.has(`${item.page}/${item.id}`), `${item.page}/${item.id}`).toBe(true);
      }
    }
    for (const card of allCards.filter(action => !CATALOGUE_FORM_AREAS.has(action.area))) {
      expect(registered.has(`${card.area}/${card.id}`), `${card.area}/${card.id}`).toBe(false);
      for (const field of Object.keys(card.inputs)) {
        expect(registered.has(`${card.area}/${card.id}.${field}`), `${card.area}/${card.id}.${field}`).toBe(false);
      }
    }
    expect(pageRegistrations(mountedSources(), [...presentedActions(), ...allCards, ...previewActions()])).toEqual(registrations);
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
