// Skills and tools › Plugins (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md §2.11; DESKTOP §16 B34):
// marketplaces added (`marketplace/add`) and removed (`marketplace/remove`, after a confirmation), a
// search over their plugins, the Installed row with each plugin turned off or on
// (`plugins.<id>.enabled`) or removed (`plugin/uninstall`), and Install showing what `plugin/read`
// says of the plugin first: only the details' Install sends `plugin/install`, which the app's policy
// still refuses at airgapped on (AIRGAPPED §14.12).

import { useEffect, useRef, useState } from "react";

import { Icon } from "./icons";

import { badgeLetter, oneLine } from "./skillcards";
import { installedPlugins, pluginEnabledEdit, pluginFacts, pluginMatches, searchMarketplaces, type PluginFacts } from "./plugins";
import type { RpcClient } from "./rpc";
import type { ConfigBatchWriteParams } from "./protocol/v2/ConfigBatchWriteParams";
import type { PluginMarketplaceEntry } from "./protocol/v2/PluginMarketplaceEntry";
import type { PluginReadResponse } from "./protocol/v2/PluginReadResponse";

type PluginChange = "plugin/install" | "plugin/uninstall" | "marketplace/add" | "marketplace/remove";

export function PluginsTab(props: {
  client: RpcClient;
  marketplaces: PluginMarketplaceEntry[] | null;
  focusPlugin?: string | null;
  /** The words of the page header's search. */
  search?: string;
  /** Whether Add a marketplace, in the page header's Add menu, opened the form. */
  adding?: boolean;
  onCloseAdd?: () => void;
  act: (method: PluginChange, params: Record<string, unknown>) => Promise<boolean>;
  writeConfig: (params: ConfigBatchWriteParams) => Promise<void>;
  notice: (error: unknown) => void;
}) {
  const { act, marketplaces } = props;
  const [source, setSource] = useState("");
  const search = props.search ?? "";
  const sourceInput = useRef<HTMLInputElement>(null);
  useEffect(() => { if (props.adding) sourceInput.current?.focus(); }, [props.adding]);
  /** The plugin whose details are shown, with what installing it takes. */
  const [details, setDetails] = useState<{ facts: PluginFacts; marketplacePath: string; pluginName: string } | null>(null);

  const showDetails = async (marketplacePath: string, pluginName: string) => {
    try {
      const answer = (await props.client.request("plugin/read", { marketplacePath, pluginName })) as PluginReadResponse;
      setDetails({ facts: pluginFacts(answer.plugin), marketplacePath, pluginName });
    } catch (error) {
      props.notice(error);
    }
  };
  const install = async () => {
    if (details && (await act("plugin/install", { marketplacePath: details.marketplacePath, pluginName: details.pluginName }))) setDetails(null);
  };
  const removeMarketplace = (name: string) => {
    if (window.confirm(`Remove the marketplace ${name}? Its plugins are no longer offered here.`)) void act("marketplace/remove", { marketplaceName: name });
  };

  const installed = installedPlugins(marketplaces ?? []).filter(({ plugin }) => pluginMatches(plugin, search));
  const offered = marketplaces ? searchMarketplaces(marketplaces, search) : null;
  const facts = details?.facts;

  return (
    <>
      <section className="plugin-add" aria-label="Add a marketplace" hidden={!props.adding}>
        <p className="dialog-note">Plugins from marketplaces in git repositories and folders on this machine. A plugin's MCP servers and hooks run as you, outside the sandbox: add only what you trust. The vendor's own catalogue is closed in Ragon, and while airgapped is on, plugins are off and nothing is installed.</p>
        <form className="plugin-market-add" onSubmit={(event) => { event.preventDefault(); const chosen = source.trim(); if (chosen) void act("marketplace/add", { source: chosen }).then((added) => { if (added) { setSource(""); props.onCloseAdd?.(); } }); }}>
          <input ref={sourceInput} aria-label="Marketplace source" placeholder="owner/repo, a git URL or a folder" value={source} onChange={(event) => setSource(event.target.value)} />
          <button type="submit" disabled={!source.trim()}>Add marketplace</button>
          <button type="button" onClick={() => props.onCloseAdd?.()}>Cancel</button>
        </form>
      </section>
      {facts ? (
        <section className="plugin-detail-card" aria-label="Plugin details">
          <h3>{facts.title}</h3>
          {facts.description ? <p>{facts.description}</p> : null}
          {([["Skills", facts.skills], ["MCP servers", facts.mcpServers], ["Hooks", facts.hooks], ["Apps", facts.apps]] as const).map(([label, lines]) => (
            <div key={label} className="plugin-detail-section"><strong>{label}:</strong> {lines.length ? lines.join(", ") : "none"}</div>
          ))}
          <p className="planned-note">Its MCP servers and hooks run as you, outside the sandbox.</p>
          <div className="buttons">
            <button className="primary" onClick={() => void install()}>Install</button>
            <button onClick={() => setDetails(null)}>Cancel</button>
          </div>
        </section>
      ) : null}
      {installed.length ? (
        <section className="plugin-market" aria-label="Installed plugins">
          <h3>Installed</h3>
          <div className="card-grid">
            {installed.map(({ plugin, market }) => (
              <div key={plugin.id} className="card plugin-card">
                <span className="card-badge" aria-hidden="true">{badgeLetter(plugin.name)}</span>
                <span className="card-title">{plugin.name}{plugin.version ? <span className="planned-note"> {plugin.version}</span> : null}</span>
                <span className="card-text">{plugin.interface?.shortDescription ? oneLine(plugin.interface.shortDescription) : `${plugin.enabled ? "On" : "Off"} · ${market}`}</span>
                <span className="card-action">
                  <button className="card-button" aria-label={`${plugin.enabled ? "Turn off" : "Turn on"} ${plugin.name}`} onClick={() => void props.writeConfig(pluginEnabledEdit(plugin.id, !plugin.enabled))}>{plugin.enabled ? "Turn off" : "Turn on"}</button>
                </span>
              </div>
            ))}
          </div>
        </section>
      ) : null}
      {offered === null ? <p className="empty small">…</p> : (marketplaces ?? []).every((market) => market.plugins.length === 0) ? <p className="empty small">No marketplace offers a plugin here.</p> : offered.length === 0 ? <p className="empty small">No plugin matches the search.</p> : offered.map((market) => (
        <details key={market.name} className="plugin-market card-section" open>
          <summary><h3>{market.name}</h3><Icon name="chevronRight" size={16} /></summary>
          <button className="link-button plugin-market-remove" aria-label={`Remove the marketplace ${market.name}`} onClick={() => removeMarketplace(market.name)}>Remove marketplace</button>
          <div className="card-grid">
            {market.plugins.map((plugin) => (
              <div key={plugin.id} className={`card plugin-card${props.focusPlugin === plugin.id ? " focused" : ""}`} aria-current={props.focusPlugin === plugin.id ? "true" : undefined}
                ref={props.focusPlugin === plugin.id ? (row) => row?.scrollIntoView({ block: "center" }) : undefined}>
                <span className="card-badge" aria-hidden="true">{badgeLetter(plugin.name)}</span>
                <span className="card-title">{plugin.name}{plugin.version ? <span className="planned-note"> {plugin.version}</span> : null}</span>
                <span className="card-text">{plugin.interface?.shortDescription ? oneLine(plugin.interface.shortDescription) : plugin.installed ? (plugin.enabled ? "Installed" : "Installed, off") : "Not installed"}</span>
                <span className="card-action">
                  {plugin.installed
                    ? <button className="card-button" aria-label={`Remove ${plugin.name}`} onClick={() => void act("plugin/uninstall", { pluginId: plugin.id })}>Remove</button>
                    : <button className="card-button icon-only" aria-label={`Install ${plugin.name}`} disabled={!market.path} title={market.path ? "" : "Only marketplaces on this machine install here"} onClick={() => market.path && void showDetails(market.path, plugin.name)}><Icon name="plus" size={16} /></button>}
                </span>
              </div>
            ))}
          </div>
        </details>
      ))}
    </>
  );
}
