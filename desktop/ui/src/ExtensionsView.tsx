// Skills, plugins, MCP servers, apps and hooks (specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md
// §2.11): what a thread can use, read from the server (`skills/list`, `plugin/list`,
// `mcpServerStatus/list`, `app/list`, `hooks/list`), changed through the server: a skill turned
// off or on (`skills/config/write`), a marketplace added from git or a folder (`marketplace/add`),
// a plugin installed or removed (`plugin/install`, `plugin/uninstall`; the vendor's catalogue stays
// closed, patch 0015, and at airgapped on the app's policy refuses installs: AIRGAPPED §14.12),
// an MCP server added, turned off or on and the servers read again (`config/value/write`,
// `config/mcpServer/reload`), an app turned off or on, a hook trusted or turned off (`config/batchWrite`
// on `hooks.state`, as the TUI does: Codex skips a hook that is not managed until its definition is
// trusted, and again once it changes; DESKTOP_PARITY §4.5 item 15). The Plugins tab is PluginsTab;
// an MCP server's environment, folder, headers and token variable, Remove and its startup status
// are DESKTOP §16 B34 (mcpservers.ts).

import { useCallback, useEffect, useRef, useState } from "react";

import { AppConnect } from "./AppConnect";
import { Icon } from "./icons";
import type { AdminLocale } from "./i18n";
import { desktopLabel, useDesktopText } from "./i18n/desktop";
import { ImportPanel } from "./ImportPanel";
import { McpBundles } from "./McpBundles";
import { mcpBundles, mcpSignin } from "./bridge";
import { LinkDialog } from "./LinkDialog";
import type { Listen } from "./turns";
import type { RpcClient } from "./rpc";
import type { AppInfo } from "./protocol/v2/AppInfo";
import type { ConfigBatchWriteParams } from "./protocol/v2/ConfigBatchWriteParams";
import type { HookMetadata } from "./protocol/v2/HookMetadata";
import { offeredServers } from "./mcprecommended";
import { RULE_LABELS, ruleEdits, toolRules, type ToolRule } from "./mcptools";
import { bundleRemoval } from "./mcpbundleform";
import { configured, removable, serverEnabled, serverForm, serverValue, signInLabel, startupLabel, type McpServerForm, type Startup } from "./mcpservers";
import { McpServerAdd } from "./McpServerAdd";
import { PageSide, PageSideEntry } from "./PageSide";
import { installedPlugins } from "./plugins";
import { friendlyName, oneLine, splitSkills } from "./skillcards";
import { PluginsTab } from "./PluginsTab";
import { useDismiss } from "./SidebarParts";
import type { HooksListEntry } from "./protocol/v2/HooksListEntry";
import type { PluginMarketplaceEntry } from "./protocol/v2/PluginMarketplaceEntry";
import type { SkillMetadata } from "./protocol/v2/SkillMetadata";

export type ExtensionsTab = "skills" | "plugins" | "mcp" | "apps" | "hooks" | "import";

interface McpServer {
  name: string;
  runtimeStatus: string | null;
  tools: Record<string, unknown>;
  toolsError: string | null;
  authStatus: string;
  pluginId?: string | null;
  httpOrigin: string | null;
}

/** Where a skill comes from, in words: the user's, the project's, another agent's linked in (SKILLS spec), the system's. */
export function skillSource(skill: Pick<SkillMetadata, "scope" | "path">): string {
  const fromAgent = skill.path.match(/[\\/]skills[\\/]from-([a-z0-9-]+)[\\/]/i);
  if (fromAgent) return `from ${fromAgent[1]}`;
  return { user: "yours", repo: "this project's", system: "built in", admin: "set by the machine" }[skill.scope] ?? skill.scope;
}

export { MCP_NAME } from "./mcpservers";

/** Whether Codex skips this hook until it is reviewed: it is not managed and was never trusted, or changed since. */
export function hookNeedsReview(hook: Pick<HookMetadata, "trustStatus">): boolean {
  return hook.trustStatus === "untrusted" || hook.trustStatus === "modified";
}

/** A hook's trust state, in words. */
export function hookTrustLabel(hook: Pick<HookMetadata, "trustStatus">, locale: AdminLocale | null = null): string {
  const label = ({ managed: "hookManaged", trusted: "hookTrusted", untrusted: "hookUntrusted", modified: "hookModified" } as const)[hook.trustStatus];
  return label ? desktopLabel(label, locale) : hook.trustStatus;
}

/** What a hook runs: its command, the MCP tool it calls, or its kind. */
export function hookHandler(hook: HookMetadata): string {
  return hook.handlerType === "command" ? hook.command : hook.handlerType === "mcpTool" ? `${hook.server}.${hook.tool}` : hook.handlerType;
}

/** The hooks every listed folder shows, once each (a user hook is listed for every folder asked about). */
export function uniqueHooks(entries: HooksListEntry[]): HookMetadata[] {
  const seen = new Map<string, HookMetadata>();
  for (const hook of entries.flatMap((entry) => entry.hooks)) if (!seen.has(hook.key)) seen.set(hook.key, hook);
  return [...seen.values()];
}

/** The write that trusts these hooks as they are now: `hooks.state.<key>.trusted_hash` = their current hash, reloaded at once (the TUI's `write_hook_trusts`). */
export function hookTrustEdit(hooks: Pick<HookMetadata, "key" | "currentHash">[]): ConfigBatchWriteParams {
  const value = Object.fromEntries(hooks.map((hook) => [hook.key, { trusted_hash: hook.currentHash }]));
  return { edits: [{ keyPath: "hooks.state", value, mergeStrategy: "upsert" }], filePath: null, expectedVersion: null, reloadUserConfig: true };
}

/** The write that turns a hook off or on again: `hooks.state.<key>.enabled`. */
export function hookEnabledEdit(key: string, enabled: boolean): ConfigBatchWriteParams {
  return { edits: [{ keyPath: "hooks.state", value: { [key]: { enabled } }, mergeStrategy: "upsert" }], filePath: null, expectedVersion: null, reloadUserConfig: true };
}

/** What the Skills page shows while there are none: what a skill is, over the outline of the cards to come. */
function NoSkills() {
  return (
    <>
      <div className="skills-promo"><strong>No skills yet</strong><p>A skill is a folder with a SKILL.md that says how to do one kind of task. Import the ones you have, or ask Ragon to write one.</p></div>
      <div className="card-grid" aria-hidden="true">{[0, 1, 2, 3].map((each) => <div key={each} className="skeleton-card" />)}</div>
    </>
  );
}

export function ExtensionsView(props: { /** The app's place for this page's own sidebar (PageSide.tsx). */ sidebar?: HTMLElement | null; client: RpcClient; listen: Listen; cwd: string | null; tab: ExtensionsTab; setTab: (tab: ExtensionsTab) => void; onClose: () => void; notice: (error: unknown) => void; focusPlugin?: string | null; airgapped?: boolean; thread?: string | null; embedded?: boolean; /** Opens Settings › Import. */ onImport?: () => void; /** Opens Explore (ExploreView.tsx). */ onExplore?: () => void; noteHidden?: boolean; onHideNote?: () => void }) {
  const { locale, text: t, line } = useDesktopText();
  const { client, cwd, notice } = props;
  const thread = props.thread ?? null;
  const [skills, setSkills] = useState<SkillMetadata[] | null>(null);
  const [servers, setServers] = useState<McpServer[] | null>(null);
  const [apps, setApps] = useState<AppInfo[] | null>(null);
  const [marketplaces, setMarketplaces] = useState<PluginMarketplaceEntry[] | null>(null);
  const [hooks, setHooks] = useState<HooksListEntry[] | null>(null);
  const [adding, setAdding] = useState<McpServerForm | null>(null);
  const [changed, setChanged] = useState(false);
  /** The servers installed from a bundle (B45): their Remove, which also deletes the folder, is under Installed from files. */
  const [bundles, setBundles] = useState<string[]>([]);
  /** What a thread last reported of each server's startup while this is open (`mcpServer/startupStatus/updated`). */
  const [startups, setStartups] = useState<Record<string, Startup>>({});
  /** The user's config as the server read it, for the rules per MCP tool (DESKTOP §16 B16). */
  const [config, setConfig] = useState<unknown>(null);
  const [signinEnabled, setSigninEnabled] = useState(false);
  const [signinLink, setSigninLink] = useState<{ name: string; url: string } | null>(null);
  const [authError, setAuthError] = useState<{ name: string; message: string } | null>(null);
  const [authBusy, setAuthBusy] = useState<string | null>(null);
  const [awaitingBrowser, setAwaitingBrowser] = useState<string | null>(null);
  const [toolsOf, setToolsOf] = useState<string | null>(null);
  /** The page header's tools: the search over the plugins, and the Add menu with the marketplace form it opens. */
  const [search, setSearch] = useState("");
  const [addMenu, setAddMenu] = useState(false);
  const [addingMarket, setAddingMarket] = useState(false);
  const addRef = useDismiss(addMenu, () => setAddMenu(false));

  const serverRequest = useRef(0);
  const serverThread = useRef(thread);
  useEffect(() => {
    serverThread.current = thread;
    setServers(null);
    setStartups({});
    return () => { serverRequest.current += 1; };
  }, [thread, client]);

  const loadServers = useCallback(async () => {
    const currentThread = serverThread.current;
    const request = ++serverRequest.current;
    try {
      const answer = await client.request("mcpServerStatus/list", currentThread ? { threadId: currentThread } : {});
      if (request === serverRequest.current) setServers((answer as { data?: McpServer[] }).data ?? []);
    } catch {
      if (request === serverRequest.current) setServers([]);
    }
  }, [client]);
  useEffect(() => { void loadServers(); }, [loadServers, thread]);
  const load = useCallback(() => {
    client.request("skills/list", cwd ? { cwds: [cwd] } : {})
      .then((answer) => setSkills((answer as { data?: { skills: SkillMetadata[] }[] }).data?.flatMap((entry) => entry.skills) ?? []))
      .catch(() => setSkills([]));
    client.request("config/read", {}).then((answer) => setConfig((answer as { config?: unknown }).config ?? null)).catch(() => setConfig(null));
    client.request("app/list", {}).then((answer) => setApps((answer as { data?: AppInfo[] }).data ?? [])).catch(() => setApps([]));
    client.request("plugin/list", cwd ? { cwds: [cwd] } : {}).then((answer) => setMarketplaces((answer as { marketplaces?: PluginMarketplaceEntry[] }).marketplaces ?? [])).catch(() => setMarketplaces([]));
    client.request("hooks/list", cwd ? { cwds: [cwd] } : {}).then((answer) => setHooks((answer as { data?: HooksListEntry[] }).data ?? [])).catch(() => setHooks([]));
    if (mcpBundles.available()) mcpBundles.list().then((list) => setBundles(list.map((bundle) => bundle.name)), () => setBundles([]));
  }, [client, cwd]);
  useEffect(load, [load]);
  useEffect(() => {
    if (props.tab !== "mcp") return;
    let active = true;
    void mcpSignin.enabled().then((enabled) => { if (active) setSigninEnabled(enabled); }, () => { if (active) setSigninEnabled(false); });
    return () => { active = false; };
  }, [props.tab]);
  useEffect(() => {
    if (!signinEnabled) return;
    return props.listen((notification) => {
      if (notification.method !== "mcpServer/oauthLogin/completed" || notification.params.threadId != null) return;
      const { name, success } = notification.params;
      setSigninLink((link) => link?.name === name ? null : link);
      setAwaitingBrowser((pending) => pending === name ? null : pending);
      if (!success && awaitingBrowser === name) setAuthError({ name, message: "MCP server sign-in did not finish. Try signing in again." });
      void loadServers();
    });
  }, [signinEnabled, props.listen, loadServers, awaitingBrowser]);
  useEffect(() => props.listen((notification) => {
    if (notification.method !== "mcpServer/startupStatus/updated") return;
    const { threadId, name, status, error } = notification.params;
    if (threadId !== thread) return;
    setStartups((known) => ({ ...known, [name]: { status, error } }));
    if (thread && status === "ready") void loadServers();
  }), [props.listen, thread, loadServers]);

  /** A change through the server, then everything read again. */
  const act = async (method: "skills/config/write" | "plugin/install" | "plugin/uninstall" | "marketplace/add" | "marketplace/remove" | "config/mcpServer/reload", params: Record<string, unknown>) => {
    try {
      await client.request(method, params as never);
      setChanged(true);
      load();
      void loadServers();
      return true;
    } catch (error) {
      notice(error);
      return false;
    }
  };

  /** A `config/batchWrite` (hooks trusted or turned off or on, a plugin turned off or on, a server removed), then everything read again. */
  const writeHooks = async (params: ConfigBatchWriteParams) => {
    try {
      await client.request("config/batchWrite", params);
      setChanged(true);
      load();
      void loadServers();
    } catch (error) {
      notice(error);
    }
  };
  const trust = (chosen: HookMetadata[]) => {
    const commands = chosen.map((hook) => `${hook.eventName}: ${hookHandler(hook)}`).join("\n");
    if (!window.confirm(`Trust ${chosen.length === 1 ? "this hook" : `these ${chosen.length} hooks`}? ${chosen.length === 1 ? "It runs" : "They run"} at points of every turn, as you, outside the sandbox:\n\n${commands}`)) return;
    void writeHooks(hookTrustEdit(chosen));
  };
  const listedHooks = hooks ? uniqueHooks(hooks) : [];
  const waiting = listedHooks.filter(hookNeedsReview);

  const write = async (keyPath: string, value: unknown) => {
    try {
      await client.request("config/value/write", { keyPath, value: value as never, mergeStrategy: "upsert" });
      setChanged(true);
      load();
      void loadServers();
    } catch (error) {
      notice(error);
    }
  };

  /** Remove, after a confirmation: `mcp_servers.<name>` taken out of config.toml (B34). */
  const removeServer = (name: string) => {
    if (!window.confirm(`Remove the MCP server ${name}? Its entry leaves config.toml, with its settings.`)) return;
    if (toolsOf === name) setToolsOf(null);
    void writeHooks(bundleRemoval(name));
  };
  const addServer = (form: McpServerForm) => {
    void write(`mcp_servers.${form.name}`, serverValue(form));
    setAdding(null);
  };

  const changeSignIn = async (server: McpServer) => {
    setAuthBusy(server.name);
    setAuthError(null);
    try {
      if (server.authStatus === "oAuth") {
        await mcpSignin.signOut(server.name);
      } else {
        const url = await mcpSignin.start(server.name, props.thread ?? null, cwd);
        setSigninLink({ name: server.name, url });
      }
    } catch (error) {
      setAuthError({ name: server.name, message: error instanceof Error ? error.message : String(error) });
    } finally {
      if (server.authStatus === "oAuth") await loadServers();
      setAuthBusy(null);
    }
  };

  const inPlugins = props.tab === "plugins" || props.tab === "mcp" || props.tab === "apps";
  const content = (
    <>
        {changed ? <div className="notice">{t("savedToConfig")}</div> : null}
        {props.tab === "import" ? <ImportPanel client={client} listen={props.listen} cwd={cwd} notice={notice} onImported={() => { setChanged(true); load(); void loadServers(); }} /> : null}
        {props.tab === "skills" ? (
          <>
            {props.onImport && !props.noteHidden ? (
              <aside className="page-banner" aria-label="Skills you already have">
                <span className="page-banner-icon" aria-hidden="true"><Icon name="terminal" size={20} /></span>
                <div><strong>Use the skills you already have</strong><p>Bring them over from another agent, then type $ in a chat to use one.</p></div>
                <button className="page-add" onClick={props.onImport}>Import skills</button>
                <button className="icon" aria-label="Dismiss the import card" title="Dismiss" onClick={props.onHideNote}><Icon name="x" size={16} /></button>
              </aside>
            ) : null}
            {skills === null ? <p className="empty small">…</p> : skills.length === 0 ? <NoSkills /> : (() => {
              const { installed, system } = splitSkills(skills);
              return (
                <>
                  {([["Installed", installed], ["System", system]] as const).map(([name, group]) => group.length ? (
                    <details key={name} className="card-section" open>
                      <summary><h3>{name}</h3><Icon name="chevronRight" size={16} /></summary>
                      <div className="card-grid">
                        {group.map((skill) => (
                          <div key={skill.path} className={`card skill-card${skill.enabled ? "" : " off"}`}>
                            <span className="card-badge" aria-hidden="true"><Icon name="terminal" size={18} /></span>
                            <span className="card-title" title={"$" + skill.name}>{friendlyName(skill.name)}</span>
                            <span className="card-text" title={skill.shortDescription || skill.description}>{oneLine(skill.shortDescription || skill.description) || skillSource(skill)}</span>
                            <span className="card-action">
                              <button className={`card-button${skill.enabled ? " on" : ""}`} aria-pressed={skill.enabled} aria-label={`${skill.enabled ? "Turn off" : "Turn on"} ${friendlyName(skill.name)}`} title={`${skill.enabled ? "On" : "Off"} · ${skillSource(skill)}`}
                                onClick={() => void act("skills/config/write", { path: skill.path, enabled: !skill.enabled })}><Icon name={skill.enabled ? "check" : "plus"} size={16} /></button>
                            </span>
                          </div>
                        ))}
                      </div>
                    </details>
                  ) : null)}
                </>
              );
            })()}
          </>
        ) : null}
        {props.tab === "plugins" ? <PluginsTab client={client} marketplaces={marketplaces} focusPlugin={props.focusPlugin} search={search} adding={addingMarket} onCloseAdd={() => setAddingMarket(false)} act={act} writeConfig={writeHooks} notice={notice} /> : null}
        {props.tab === "hooks" ? (
          <>
            <div className="page-subtitle">
              <p className="dialog-note">{t("hooksNote")}</p>
              <button onClick={load}>{t("reloadHooks")}</button>
            </div>
            {waiting.length ? (
              <div className="notice" role="status">
                {waiting.length === 1 ? t("oneHookSkipped") : line("hooksSkipped", { n: waiting.length })}
                {waiting.length > 1 ? <> <button className="link-button" onClick={() => trust(waiting)}>{line("trustAll", { n: waiting.length })}</button></> : null}
              </div>
            ) : null}
            {hooks === null ? <p className="empty small">…</p> : listedHooks.length === 0 ? <div className="setting-rows table-card"><p className="empty small">{t("noHooks")}</p></div> : (
              <div className="setting-rows table-card"><table className="shortcut-table">
                <tbody>
                  {listedHooks.map((hook) => (
                    <tr key={hook.key} className={hookNeedsReview(hook) ? "hook-review" : undefined}>
                      <td><code>{hook.eventName}</code>{hook.matcher ? <span className="planned-note"> {hook.matcher}</span> : null}</td>
                      <td><code>{hookHandler(hook)}</code><div className="planned-note" title={hook.sourcePath}>{hook.pluginId ? line("fromPlugin", { name: hook.pluginId }) : hook.sourcePath}</div></td>
                      <td className="planned-note">{hook.enabled ? t("stateOn") : t("stateOff")} · {hookTrustLabel(hook, locale)}</td>
                      <td>
                        {hookNeedsReview(hook) ? <button onClick={() => trust([hook])} aria-label={line("trustHook", { hook: hookHandler(hook) })}>{t("trust")}</button> : null}
                        {hook.isManaged ? null : <button onClick={() => void writeHooks(hookEnabledEdit(hook.key, !hook.enabled))}>{hook.enabled ? t("turnOff") : t("turnOn")}</button>}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table></div>
            )}
          </>
        ) : null}
        {props.tab === "mcp" ? (
          <>
            <p className="dialog-note">MCP servers give the agent tools. They run outside airgapped's reach, as ragon airgapped says: add only servers you trust.</p>
            {servers === null ? <p className="empty small">…</p> : servers.length === 0 ? <p className="empty small">No MCP servers are configured.</p> : (
              <table className="shortcut-table">
                <tbody>
                  {servers.map((server) => (
                    <tr key={server.name}>
                      <td><strong>{server.name}</strong>{server.httpOrigin ? <span className="planned-note"> {server.httpOrigin}</span> : null}</td>
                      <td>{server.toolsError ? `tools unavailable: ${server.toolsError}` : (
                        <button className="link-button" aria-expanded={toolsOf === server.name} onClick={() => setToolsOf(toolsOf === server.name ? null : server.name)}>{Object.keys(server.tools).length} tools</button>
                      )}</td>
                      <td className="planned-note">
                        {startupLabel(server, serverEnabled(config, server.name) && server.runtimeStatus !== "disabled", startups[server.name])}
                        {signinEnabled && server.authStatus === "oAuth" ? <div>{signInLabel(server, serverEnabled(config, server.name) && server.runtimeStatus !== "disabled", startups[server.name])}</div> : null}
                        {signinEnabled && authError?.name === server.name ? <div role="alert">{authError.message}</div> : null}
                        {signinEnabled && awaitingBrowser === server.name ? <div role="status">Finish signing in in your browser.</div> : null}
                      </td>
                      <td className="shortcut-actions">
                        {signinEnabled && server.authStatus === "notLoggedIn" && serverEnabled(config, server.name) ? <>
                          <button className="link-button" aria-label={`Sign in to ${server.name}`} disabled={props.airgapped || authBusy !== null} onClick={() => void changeSignIn(server)}>Sign in</button>
                          {props.airgapped ? <div>MCP server sign-in is unavailable while airgapped is on.</div> : null}
                        </> : null}
                        {signinEnabled && server.authStatus === "oAuth" ? <button className="link-button" aria-label={`Sign out of ${server.name}`} disabled={authBusy !== null} onClick={() => void changeSignIn(server)}>Sign out</button> : null}
                        {server.runtimeStatus === "disabled" || !serverEnabled(config, server.name)
                          ? <button className="link-button" onClick={() => void write(`mcp_servers.${server.name}.enabled`, true)}>Turn on</button>
                          : <button className="link-button" onClick={() => void write(`mcp_servers.${server.name}.enabled`, false)}>Turn off</button>}
                        {removable(server, config, bundles) ? <button className="link-button" aria-label={`Remove ${server.name}`} onClick={() => removeServer(server.name)}>Remove</button> : null}
                      </td>
                    </tr>
                  )).flatMap((row, index) => {
                    const server = servers[index];
                    if (toolsOf !== server.name) return [row];
                    const rules = toolRules(config, server.name, Object.keys(server.tools));
                    return [row, (
                      <tr key={`${server.name}-tools`} className="mcp-tools-row">
                        <td colSpan={4}>
                          {rules.length === 0 ? <p className="empty small">This server offers no tools.</p> : (
                            <table className="mcp-tools" aria-label={`${server.name}'s tools`}>
                              <tbody>
                                {rules.map((entry) => (
                                  <tr key={entry.tool}>
                                    <td><code>{entry.tool}</code></td>
                                    <td>
                                      <select aria-label={`When ${entry.tool} runs`} value={entry.rule} disabled={!entry.editable} title={entry.editable ? undefined : "This name cannot be written as a setting"}
                                        onChange={(event) => void writeHooks({ edits: ruleEdits(config, server.name, entry.tool, event.target.value as ToolRule), reloadUserConfig: true })}>
                                        {(Object.keys(RULE_LABELS) as ToolRule[]).map((rule) => <option key={rule} value={rule}>{RULE_LABELS[rule]}</option>)}
                                      </select>
                                    </td>
                                  </tr>
                                ))}
                              </tbody>
                            </table>
                          )}
                          <p className="planned-note">Always allow runs the tool without asking; Ask each time asks before every call; Off takes it away from the agent. Kept in ~/.ragon/config.toml.</p>
                        </td>
                      </tr>
                    )];
                  })}
                </tbody>
              </table>
            )}
            {adding ? (
              <>
              <McpServerAdd form={adding} setForm={setAdding} taken={(name) => configured(config, name) || (servers ?? []).some((server) => server.name === name)} onAdd={() => addServer(adding)} onCancel={() => setAdding(null)} />
              {/* Recommended servers (DESKTOP §16 B26): a click fills the form in; nothing installs until Add. */}
              {props.airgapped ? (
                <p className="dialog-note">Recommended servers are not offered while airgapped is on: a package runner fetches each of them from the network.</p>
              ) : (
                <div className="mcp-recommended" role="list" aria-label="Recommended MCP servers">
                  {offeredServers(false, (servers ?? []).map((server) => server.name)).map((server) => (
                    <div key={server.name} role="listitem" className="mcp-recommended-entry">
                      <button className="link-button" onClick={() => setAdding(serverForm({ name: server.name, target: server.command, args: server.args }))}>{server.title}</button>
                      <span className="small">{server.description} <span className="needs-network" title={server.network}>Needs the network: {server.network}.</span></span>
                    </div>
                  ))}
                </div>
              )}
              </>
            ) : (
              <div className="buttons dialog-buttons">
                <button className="link-button" onClick={() => setAdding(serverForm())}>Add an MCP server</button>
                <button className="link-button" onClick={() => void act("config/mcpServer/reload", {})}>Read the servers again</button>
              </div>
            )}
            {mcpBundles.available() ? <McpBundles config={config} airgapped={props.airgapped} notice={notice} onChanged={() => { setChanged(true); load(); void loadServers(); }} /> : null}
          </>
        ) : null}
        {props.tab === "apps" ? (
          <>
            <p className="dialog-note">Apps are Ragon's own connectors (Gmail, Drive …), signed in on this machine; their tools only read.</p>
            {apps === null ? <p className="empty small">…</p> : apps.length === 0 ? <p className="empty small">No apps are set up. `ragon apps` sets one up.</p> : (
              <table className="shortcut-table">
                <tbody>
                  {apps.map((app) => (
                    <tr key={app.id}>
                      <td><strong>{app.name}</strong></td>
                      <td>{app.description}</td>
                      <td className="planned-note">{app.isAccessible ? "signed in" : "not signed in"}
                        <AppConnect id={app.id} name={app.name} connected={app.isAccessible} airgapped={props.airgapped} notice={notice} onConnected={load} />
                      </td>
                      <td className="shortcut-actions">
                        <button className="link-button" onClick={() => void write(`apps.${app.id}.enabled`, !app.isEnabled)}>{app.isEnabled ? "Turn off" : "Turn on"}</button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
          </>
        ) : null}
    </>
  );
  // Hooks and Import live in Settings now (owner answer 8): the same panes, without the dialog around them.
  if (props.embedded) return <div className="extensions-embedded">{content}</div>;
  const plugins = installedPlugins(marketplaces ?? []);
  const ownSkills = splitSkills(skills ?? []).installed;
  return (
    <>
      <PageSide host={props.sidebar} title="Customize">
        <button className={`nav-row${inPlugins ? " selected" : ""}`} aria-current={inPlugins ? "page" : undefined} onClick={() => props.setTab("plugins")}><Icon name="plug" />Plugins</button>
        <button className={`nav-row${props.tab === "skills" ? " selected" : ""}`} aria-current={props.tab === "skills" ? "page" : undefined} onClick={() => props.setTab("skills")}><Icon name="terminal" />Skills</button>
        {props.onExplore ? <button className="nav-row" onClick={props.onExplore}><Icon name="search" />Explore</button> : null}
        <h3 className="section-label">Installed</h3>
        {marketplaces !== null && skills !== null && plugins.length + ownSkills.length === 0 ? <p className="empty no-projects">Nothing is installed</p> : null}
        {plugins.map(({ plugin }) => <PageSideEntry key={plugin.id} icon="plug" name={plugin.name} onClick={() => props.setTab("plugins")} />)}
        {ownSkills.map((skill) => <PageSideEntry key={skill.path} icon="terminal" name={friendlyName(skill.name)} onClick={() => props.setTab("skills")} />)}
      </PageSide>
      <section className="page extensions-page" aria-label="Skills and tools">
        <button className="icon page-close" aria-label="Close" onClick={props.onClose}><Icon name="x" size={16} /></button>
        <header className="page-title">
          <div><h2>{props.tab === "skills" ? "Skills" : "Plugins"}</h2><p>{props.tab === "skills" ? "Give Ragon the know-how for a kind of task." : "Add what Ragon can reach: plugins, servers and apps."}</p></div>
          <div className="page-tools">
            {props.tab === "plugins" ? <input type="search" aria-label="Search plugins" placeholder="Search plugins" value={search} onChange={(event) => setSearch(event.target.value)} /> : null}
            <button className="icon" aria-label="Refresh" title="Refresh" onClick={load}><Icon name="refresh" size={16} /></button>
            {props.onExplore ? <button onClick={props.onExplore}>Explore</button> : null}
            {props.onImport ? <button className="icon" aria-label={t("pageImport")} title={t("pageImport")} onClick={props.onImport}><Icon name="archive" size={16} /></button> : null}
            {inPlugins ? (
              <span className="menu-anchor" ref={addRef}>
                <button className="page-add" aria-label="Add a plugin or a server" aria-haspopup="menu" aria-expanded={addMenu} onClick={() => setAddMenu(!addMenu)}>Add<Icon name="chevronDown" size={14} /></button>
                {addMenu ? (
                  <span className="menu" role="menu" aria-label="Add a plugin or a server" onKeyDown={(event) => event.key === "Escape" && setAddMenu(false)} onClick={() => setAddMenu(false)}>
                    <button role="menuitem" autoFocus onClick={() => { props.setTab("plugins"); setAddingMarket(true); }}>Add a marketplace</button>
                    <button role="menuitem" onClick={() => { props.setTab("mcp"); setAdding((form) => form ?? serverForm()); }}>Add an MCP server</button>
                  </span>
                ) : null}
              </span>
            ) : null}
          </div>
        </header>
        <nav className="review-scopes" aria-label="Kinds">
          {(["skills", "plugins"] as const).map((tab) => (
            <button key={tab} className={(tab === "plugins" ? inPlugins : props.tab === tab) ? "selected" : ""} aria-pressed={tab === "plugins" ? inPlugins : props.tab === tab} onClick={() => props.setTab(tab)}>
              {{ skills: "Skills", plugins: "Plugins" }[tab]}
            </button>
          ))}
        </nav>
        {inPlugins ? (
          <nav className="review-scopes plugin-kinds" aria-label="Plugin kinds">
            {(["plugins", "mcp", "apps"] as const).map((tab) => (
              <button key={tab} className={props.tab === tab ? "selected" : ""} aria-pressed={props.tab === tab} onClick={() => props.setTab(tab)}>
                {{ plugins: "Plugins", mcp: "MCP servers", apps: "Apps" }[tab]}
              </button>
            ))}
          </nav>
        ) : null}
        {content}
      </section>
      {signinLink && props.tab === "mcp" ? <LinkDialog url={signinLink.url} airgappedOn={props.airgapped === true} notice={notice}
        onClose={() => setSigninLink(null)}
        onOpen={() => {
          const { name } = signinLink;
          setSigninLink(null);
          setAwaitingBrowser(name);
          void mcpSignin.open(name, props.thread ?? null, cwd).catch((error: unknown) => {
            setAwaitingBrowser(null);
            setAuthError({ name, message: error instanceof Error ? error.message : String(error) });
          });
        }} /> : null}
    </>
  );
}
