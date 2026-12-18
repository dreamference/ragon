import { describe, expect, it } from "vitest";
import { mounted, mountedSources, sources, unregisteredControls } from "./mountedSources";

function withSyntheticSources<T>(replacement: Readonly<Record<string, string>>, run: () => T): T {
  const snapshot: Record<string, string> = { ...sources };
  for (const key of Object.keys(sources)) delete sources[key];
  Object.assign(sources, replacement);
  try {
    return run();
  } finally {
    for (const key of Object.keys(sources)) delete sources[key];
    Object.assign(sources, snapshot);
  }
}

describe("mountedSources", () => {
  it("loads raw Admin source modules and excludes test files", () => {
    const paths = Object.keys(sources);
    expect(paths.length).toBeGreaterThan(0);
    expect(sources["../AdminShell.tsx"]).toContain("AdminShell");
    for (const [path, content] of Object.entries(sources)) {
      expect(path.startsWith("../") || path.startsWith("./")).toBe(true);
      expect(/\.(ts|tsx)$/.test(path)).toBe(true);
      expect(/\.test\.(ts|tsx)$/.test(path)).toBe(false);
      expect(typeof content).toBe("string");
    }
  });

  it("returns sorted unique reachable paths and matching source map for the live shell", () => {
    const list = mounted();
    expect(list).toContain("../AdminShell.tsx");
    expect(list).toEqual([...new Set(list)].sort());
    const subset = mountedSources();
    expect(Object.keys(subset).sort()).toEqual(list);
    for (const path of list) {
      expect(subset[path]).toBe(sources[path]);
    }
  });

  it("resolves relative imports across extensions, barrels, parent paths, and cycles while omitting orphans", () => {
    const graph: Record<string, string> = {
      "../AdminShell.tsx": [
        'import React from "react";',
        'import { Panel } from "./pages/Panel";',
        'import { exact } from "./exact.ts";',
        'import { barrel } from "./widgets";',
        'import { missing } from "./absent";',
      ].join("\n"),
      "../exact.ts": "export const exact = 1;",
      "../widgets/index.ts": 'import { Panel } from "../pages/Panel";\nexport const barrel = Panel;',
      "../pages/Panel.tsx": [
        'import { helper } from "../shared/helper";',
        'import { outer } from "../../common/outer";',
        "export const Panel = () => null;",
      ].join("\n"),
      "../shared/helper.ts": 'import { barrel } from "../widgets";\nexport const helper = barrel;',
      "../../common/outer.ts": "export const outer = true;",
      "../orphan/DetachedPage.tsx": "export const DetachedPage = () => null;",
    };

    withSyntheticSources(graph, () => {
      const expected = [
        "../../common/outer.ts",
        "../AdminShell.tsx",
        "../exact.ts",
        "../pages/Panel.tsx",
        "../shared/helper.ts",
        "../widgets/index.ts",
      ];
      expect(mounted()).toEqual(expected);
      expect(Object.keys(mountedSources()).sort()).toEqual(expected);
      expect(mountedSources()["../orphan/DetachedPage.tsx"]).toBeUndefined();
    });
  });

  it("returns empty collections when AdminShell.tsx is absent", () => {
    withSyntheticSources({ "../pages/IsolatedView.tsx": "export const IsolatedView = () => null;" }, () => {
      expect(mounted()).toEqual([]);
      expect(mountedSources()).toEqual({});
    });
  });

  it("reports unanchored form controls with 1-based line numbers and respects anchors, non-page paths, and exemptions", () => {
    const files: Record<string, string> = {
      "../AdminShell.tsx": [
        "export const AdminShell = () => (",
        "  <div>",
        '    <input aria-label="Shell filter" />',
        '    <select className="shell-mode"><option>One</option></select>',
        "  </div>",
        ");",
      ].join("\n"),
      "../pages/SamplePage.tsx": [
        "export const SamplePage = () => (",
        "  <section>",
        '    <input {...askAnchor("sample", "query")} />',
        "    <select {...anchor}><option>Alpha</option></select>",
        '    <textarea data-ask-part="notes" />',
        "    <inputGroup />",
        '    <input type="text" />',
        "    <select",
        '      aria-label="Shell filter"',
        "    />",
        "    <textarea rows={2}></textarea>",
        "  </section>",
        ");",
      ].join("\n"),
      "../pages/helper.ts": 'export const rawMarkup = "<input type=\\"text\\" />";',
      "../ask/AskWidget.tsx": 'export const AskWidget = () => <input type="search" />;',
    };
    const exempt: readonly (readonly [string, string])[] = [
      ["../AdminShell.tsx", 'aria-label="Shell filter"'],
    ];

    expect(unregisteredControls(files, exempt)).toEqual([
      "../AdminShell.tsx:4 <select>",
      "../pages/SamplePage.tsx:7 <input>",
      "../pages/SamplePage.tsx:8 <select>",
      "../pages/SamplePage.tsx:11 <textarea>",
    ]);
    expect(unregisteredControls({}, [])).toEqual([]);
  });
});
