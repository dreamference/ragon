// PluginsTab: the rendered states (loading, empty, offered, installed, focused) and the helpers it renders with.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import { PluginsTab } from "./PluginsTab";
import { installedPlugins, pluginEnabledEdit, pluginMatches, searchMarketplaces } from "./plugins";
import type { RpcClient } from "./rpc";
import type { PluginMarketplaceEntry } from "./protocol/v2/PluginMarketplaceEntry";
import type { PluginSummary } from "./protocol/v2/PluginSummary";

type Props = Parameters<typeof PluginsTab>[0];

function plugin(name: string, extra: Partial<PluginSummary> = {}): PluginSummary {
  return {
    id: `${name}@market`, remotePluginId: null, version: null, localVersion: null, name, shareContext: null,
    source: { type: "local", path: "/plugins/sample" } as PluginSummary["source"], installed: false, installedAt: null, enabled: false,
    installPolicy: "AVAILABLE", installPolicySource: null, mustShowInstallationInterstitial: null, authPolicy: "ON_INSTALL",
    availability: "AVAILABLE", disabledReason: null, eligiblePlanTypes: null, interface: null, keywords: [], ...extra,
  };
}

function market(name: string, plugins: PluginSummary[], path: string | null = "/markets/one"): PluginMarketplaceEntry {
  return { name, path: path as PluginMarketplaceEntry["path"], interface: null, plugins };
}

function render(marketplaces: PluginMarketplaceEntry[] | null, extra: Partial<Props> = {}): string {
  const props: Props = {
    client: { request: vi.fn() } as unknown as RpcClient,
    marketplaces,
    act: vi.fn(async () => true),
    writeConfig: vi.fn(async () => undefined),
    notice: vi.fn(),
    ...extra,
  };
  return renderToStaticMarkup(createElement(PluginsTab, props));
}

describe("PluginsTab rendering", () => {
  it("shows a placeholder while the marketplaces load", () => {
    const html = render(null);
    expect(html).toContain("…");
    expect(html).not.toContain("Installed plugins");
  });

  it("says so when no marketplace offers a plugin", () => {
    expect(render([market("alpha", [])])).toContain("No marketplace offers a plugin here.");
    expect(render([])).toContain("No marketplace offers a plugin here.");
  });

  it("offers an uninstalled plugin with an Install button and the Add form", () => {
    const html = render([market("alpha", [plugin("widget", { version: "1.2.0" })])]);
    expect(html).toContain("Remove the marketplace alpha");
    expect(html).toContain('aria-label="Install widget"');
    expect(html).toContain("Not installed");
    expect(html).toContain("1.2.0");
    expect(html).toContain("Marketplace source");
    expect(html).not.toContain("Installed plugins");
  });

  it("disables Install for a marketplace without a local path", () => {
    const html = render([market("remote", [plugin("widget")], null)]);
    expect(html).toMatch(/aria-label="Install widget" disabled=""/);
    expect(html).toContain("Only marketplaces on this machine install here");
  });

  it("lists an installed plugin once, with its toggle and a Remove button", () => {
    const on = plugin("gadget", { installed: true, enabled: true });
    const html = render([market("alpha", [on]), market("beta", [on])]);
    expect(html).toContain("Installed plugins");
    expect(html.match(/aria-label="Turn off gadget"/g)).toHaveLength(1);
    expect(html.match(/aria-label="Remove gadget"/g)).toHaveLength(2);
    expect(html).toContain("On · alpha");
  });

  it("labels a disabled installed plugin and offers Turn on", () => {
    const html = render([market("alpha", [plugin("gadget", { installed: true })])]);
    expect(html).toContain('aria-label="Turn on gadget"');
    expect(html).toContain("Installed, off");
  });

  it("prefers the short description and marks the focused plugin", () => {
    const described = plugin("widget", { interface: { shortDescription: "Does things\nignored line" } as PluginSummary["interface"] });
    const html = render([market("alpha", [described])], { focusPlugin: described.id });
    expect(html).toContain("Does things");
    expect(html).not.toContain("ignored line");
    expect(html).toContain('aria-current="true"');
    expect(html).toContain("focused");
  });
});

describe("plugin helpers", () => {
  const markets = [market("alpha", [plugin("widget", { keywords: ["Tools"] }), plugin("gadget", { installed: true })])];

  it("matches every search word against name, id and keywords", () => {
    expect(pluginMatches(markets[0].plugins[0], "widget tools")).toBe(true);
    expect(pluginMatches(markets[0].plugins[0], "widget missing")).toBe(false);
    expect(pluginMatches(markets[0].plugins[0], "  ")).toBe(true);
  });

  it("keeps only the markets with a match and the installed plugins", () => {
    expect(searchMarketplaces(markets, "gadget")[0].plugins.map((p) => p.name)).toEqual(["gadget"]);
    expect(searchMarketplaces(markets, "nothing")).toEqual([]);
    expect(installedPlugins(markets).map((entry) => entry.plugin.name)).toEqual(["gadget"]);
  });

  it("writes the enabled flag under plugins.<id>", () => {
    const edit = pluginEnabledEdit("gadget@market", false).edits[0];
    expect(edit.keyPath).toBe("plugins");
    expect(edit.value).toEqual({ "gadget@market": { enabled: false } });
  });
});
