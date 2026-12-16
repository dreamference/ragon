// The page side of the Ask Ragon reference stays in step with the pages (spec §18.2, §18.3).
// `npx vitest run src/admin/ask -u` rewrites pages.generated.json after a page gains or loses a control; then run
// `.venv/bin/python scripts/gen_admin_ask_reference.py` to rejoin ragon-rs/web/admin-reference.json.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import reference from "../../../../../ragon-rs/web/admin-reference.json";
import { AdminPage } from "../AdminShell";
import { areas, type Area } from "../english";
import { presentedActions } from "../production";
import { mockPrimary, previewActions, type Session } from "../transport";
import { classify, literalAnchors, pageRegistrations } from "./registrations";

const sources = import.meta.glob(["../**/*.ts", "../**/*.tsx", "!../**/*.test.ts", "!../**/*.test.tsx"],
  { query: "?raw", import: "default", eager: true }) as Record<string, string>;

const registrations = pageRegistrations(sources, [...presentedActions(), ...previewActions()]);
const registered = new Set(registrations.map(item => `${item.page}/${item.id}`));
const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

/**
 * The shell's own controls, never a destination: the node picker (a destination selects its node itself) and the
 * confirmation's proof field (step-up and typed confirmation are the page's trusted controls, spec §18.2).
 */
const SHELL_CONTROLS: [string, string][] = [
  ["../AdminShell.tsx", "value={node.id}"],
  ["../ActionForm.tsx", "value={proof}"],
];

/** The Admin modules the shell mounts: AdminShell.tsx and every module it imports, transitively. */
function mounted(): string[] {
  const seen = new Set<string>();
  const walk = (path: string) => {
    if (seen.has(path) || !(path in sources)) return;
    seen.add(path);
    const folder = path.slice(0, path.lastIndexOf("/"));
    for (const [, spec] of sources[path].matchAll(/from "(\.{1,2}\/[^"]+)"/g)) {
      const parts = `${folder}/${spec}`.split("/");
      const resolved: string[] = [];
      for (const part of parts) {
        if (part === ".." && resolved.length && resolved[resolved.length - 1] !== "..") resolved.pop();
        else if (part === "..") resolved.push(part);
        else if (part !== ".") resolved.push(part);
      }
      const base = resolved.join("/");
      for (const candidate of [base, `${base}.ts`, `${base}.tsx`, `${base}/index.ts`]) walk(candidate);
    }
  };
  walk("../AdminShell.tsx");
  return Array.from(seen).sort();
}

describe("the Ask reference's page side", () => {
  it("is the committed pages.generated.json", async () => {
    await expect(`${JSON.stringify(registrations, null, 2)}\n`).toMatchFileSnapshot("./pages.generated.json");
  });

  it("is joined unchanged into ragon-rs/web/admin-reference.json", () => {
    const joined = (reference as unknown as { controls: { page: string; id: string }[] }).controls.map(item => `${item.page}/${item.id}`);
    expect(joined.sort()).toEqual(Array.from(registered).sort());
  });

  it("anchors every form control of every mounted page", () => {
    const files = mounted().filter(path => path.endsWith(".tsx"));
    expect(files).toContain("../pages/accounts/AccountsPage.tsx");
    const missing: string[] = [];
    for (const path of files) {
      for (const match of sources[path].matchAll(/<(input|select|textarea)\b([^>]*?)(\/?>)/gs)) {
        const tag = match[2];
        const exempt = SHELL_CONTROLS.some(([file, text]) => path === file && tag.includes(text));
        if (!exempt && !/askAnchor\(|\{\.\.\.anchor\}|data-ask-part=/.test(tag)) {
          const line = sources[path].slice(0, match.index).split("\n").length;
          missing.push(`${path}:${line} <${match[1]}>`);
        }
      }
    }
    expect(missing, "register each control with askAnchor(page, id), or data-ask-part for a piece of one").toEqual([]);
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
    for (const item of seen) expect(registered.has(item), item).toBe(true);
  });

  it("classifies actions, inputs, facts and page controls", () => {
    expect(classify("node.user.invite")).toEqual({ kind: "action", action: "node.user.invite" });
    expect(classify("node.user.invite.expires")).toEqual({ kind: "field", action: "node.user.invite", field: "expires" });
    expect(classify("fact.forge.role")).toEqual({ kind: "fact" });
    expect(classify("accounts.stop-kind")).toEqual({ kind: "control" });
    expect(classify("node.user.invite.password")).toEqual({ kind: "control" });
  });

  it("refuses an unknown page and a control both per node and page-wide", () => {
    expect(() => literalAnchors('askAnchor("nowhere", "x")')).toThrow(/unknown page/);
    expect(() => pageRegistrations({ a: 'askAnchor("forge", "fact.forge.role")', b: 'askAnchor("forge", "fact.forge.role", id)' }, []))
      .toThrow(/both per node and page-wide/);
  });
});
