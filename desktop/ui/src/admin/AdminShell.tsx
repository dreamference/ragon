import { useEffect, useId, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { adminLocaleAttributes, resolveAdminLocale } from "../i18n";
import { Icon, type IconName } from "../icons";
import { ActionForm, Dialog } from "./ActionForm";
import { CheckStatus } from "./CheckStatus";
import { areaMenu, areas, checkText, en, unavailableArea, type Area } from "./english";
import type { AdminTransport, NodeInfo, Session } from "./transport";
import { AuditPage } from "./pages/audit/AuditPage";
import { downloadFile, transportAudit } from "./pages/audit/auditTransport";
import { DashboardPage } from "./pages/dashboard/DashboardPage";
import { DeveloperPage, DeveloperSettings } from "./pages/developer/DeveloperPage";
import { nodeSourceCapability } from "./pages/developer/developer";
import { AccountsPage } from "./pages/accounts/AccountsPage";
import { BackupsPage } from "./pages/backups/BackupsPage";
import { EnergyPage } from "./pages/energy/EnergyPage";
import { ForgePage } from "./pages/forge/ForgePage";
import { HostPage } from "./pages/host/HostPage";
import { saveBundleFile } from "./pages/host/host";
import { LabsPage } from "./pages/labs/LabsPage";
import { transportLabs } from "./pages/labs/labsSource";
import { ServerPage } from "./pages/server/ServerPage";
import { SidecarsPage } from "./pages/sidecars/SidecarsPage";
import { KeysPage } from "./pages/keys/KeysPage";
import { adminHref, adminLocation, areaGroups, matchesArea, navigateAdmin, readAdminRoute, watchAdminRoute } from "./navigation";
import { CommandPalette } from "./palette/Palette";
import { useAskBox } from "./ask/AskBox";
import type { AskPorts } from "./ask/port";
import { previewAsk } from "./ask/preview";
import "./admin.css";

const areaIcons: Record<Area, IconName> = {
  dashboard: "panelLeft", jobs: "clock", server: "terminal", models: "archive", nodes: "monitor",
  accounts: "shield", remote: "globe", messengers: "messageSquare", updates: "refresh", host: "monitor",
  night: "moon", forge: "gitFork", monitor: "activity", services: "plug", adapters: "plug",
  mail: "messageSquare", storage: "folder", backups: "archive", sidecars: "plug", keys: "shield",
  settings: "settings", energy: "activity", labs: "code", audit: "file", developer: "terminal",
};

const phoneQuery = "(width < 700px)";
function watchPhone(update: () => void) {
  const query = window.matchMedia(phoneQuery);
  query.addEventListener("change", update);
  return () => query.removeEventListener("change", update);
}
export function ModeSwitch({ view, admin, select, children }: {
  view: "ask" | "work" | "admin"; admin: boolean; select(view: "ask" | "work" | "admin"): void; children?: ReactNode;
}) {
  const modes = admin ? ["ask", "work", "admin"] as const : ["ask", "work"] as const;
  return <nav className="views" aria-label={en.views}>
    {modes.map(mode =>
      <button key={mode} className={view === mode ? "selected" : ""} aria-pressed={view === mode}
        onClick={() => select(mode)}>{en[mode]}</button>)}
    {children}
  </nav>;
}

function sourceSnapshotKey(transport: AdminTransport, node: NodeInfo): string {
  const cap = nodeSourceCapability(transport, node);
  if (!cap) return "unknown";
  return `${cap.hasSource ? 1 : 0}:${cap.codex ? 1 : 0}:${cap.desktop ? 1 : 0}`;
}

export function AdminConnection({ failed, retry, lastSuccess }: { failed: boolean; retry?: () => void; lastSuccess?: number }) {
  return <section><h1>{failed ? en.connectionHeading : en.admin}</h1>
    <CheckStatus id="primary-connection" failure={checkText.primaryFailed} pending={en.connecting}
      check={{ phase: failed ? "failed" : "pending", lastSuccess }} retry={retry} /></section>;
}

export function AdminPage({
  area, node, session, transport, openJob, openArea, phone = false, save = downloadFile,
  saveBundle = saveBundleFile, developerEnabled = false, onDeveloperChange,
}: {
  area: Area; node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
  openArea?(area: Area, nodeId?: string): void; phone?: boolean; save?(name: string, text: string): void;
  saveBundle?(name: string, bytes: Uint8Array): void; developerEnabled?: boolean; onDeveloperChange?(next: boolean): void;
}) {
  const actions = transport.catalogue(node.id).filter(action => action.area === area);
  const jobs = transport.jobs(node.id);
  const labs = useMemo(() => transportLabs(transport, node.id), [transport, node.id]);
  const sourceCap = nodeSourceCapability(transport, node);
  const nodeHasSource = sourceCap?.hasSource === true;
  const [reason, next] = node.state === "offline"
    ? [unavailableArea.offline, unavailableArea.reconnect]
    : unavailableArea[area];
  const unavailable = <section className="admin-area-unavailable" data-admin-state="unavailable">
    <h2>{unavailableArea.title}</h2><p>{reason}</p><p>{next}</p>
    {openArea && <button type="button" data-admin-control="area-back"
      onClick={() => openArea(area === "developer" ? "settings" : "dashboard")}>
      {areas[area === "developer" ? "settings" : "dashboard"]}
    </button>}
  </section>;
  const heading = area === "dashboard" ? en.fleetOverview : area === "audit" ? en.fleetAudit
    : area === "keys" ? areas.keys : en.page(areas[area], node.name);
  return <><h1>{heading}</h1>
    {area === "dashboard" ? <DashboardPage {...{ node, session, transport, openJob, phone }} openArea={openArea ?? (() => {})} />
    : area === "jobs" ? jobs.length ? jobs.map(job => <button key={job.id} onClick={() => openJob(job.id)}>
      {job.label} · {en[job.state]}</button>) : <p data-admin-state="empty">{en.noJobs}</p>
    : area === "accounts" && actions.some(action => action.id === "node.user.list")
      ? (session.accounts ? <AccountsPage key={node.id} {...{ node, session, transport, openJob }} /> : unavailable)
    : area === "keys" ? (actions.some(action => action.id === "cert.list")
      ? <KeysPage key={node.id} {...{ node, session, transport, openJob }} /> : unavailable)
    : node.state === "offline" ? unavailable
    : area === "audit" ? <AuditPage key={node.id} source={transportAudit(transport, node.id)} save={save} />
    : area === "backups" ? actions.some(action => action.id === "backup.status")
      && actions.some(action => action.id === "backup.destinations")
      ? <BackupsPage key={node.id} {...{ node, session, transport }} /> : unavailable
    : area === "energy" ? <EnergyPage key={node.id} transport={transport} node={node.id} />
    : area === "forge" ? actions.some(action => action.id === "forge.status")
      && actions.some(action => action.id === "forge.storage")
      ? <ForgePage key={node.id} {...{ node, session, transport, openJob }} /> : unavailable
    : area === "host" ? actions.some(action => action.id === "host.check" || action.id === "diag.bundle")
      ? <HostPage key={node.id} {...{ node, session, transport, openJob, openArea }} saveBundle={saveBundle} />
      : unavailable
    : area === "sidecars" ? actions.some(action =>
        action.id === "airgap.status" || action.id === "searxng.status" || action.id === "images.status" || action.id === "voice.status")
      ? <SidecarsPage key={node.id} {...{ node, session, transport, openJob, openArea }} />
      : unavailable
    : area === "server" ? <ServerPage key={node.id} {...{ node, session, transport, openJob }} />
    : area === "labs" ? <LabsPage key={node.id} source={labs} />
    : area === "settings" ? (nodeHasSource
      ? <>
          <DeveloperSettings key={`dev-settings-${node.id}`} node={node} enabled={developerEnabled} onChange={onDeveloperChange ?? (() => {})} />
          {actions.map(action =>
            <ActionForm key={JSON.stringify([node.id, action.id])} {...{ action, node, session, transport, openJob }} />)}
        </>
      : actions.length ? actions.map(action =>
          <ActionForm key={JSON.stringify([node.id, action.id])} {...{ action, node, session, transport, openJob }} />) : unavailable)
    : area === "developer" ? (developerEnabled && nodeHasSource && actions.length > 0
      ? <DeveloperPage key={node.id} {...{ node, session, transport, openJob, openArea }} />
      : unavailable)
    : actions.length ? actions.map(action =>
      <ActionForm key={JSON.stringify([node.id, action.id])} {...{ action, node, session, transport, openJob }} />) : unavailable}
  </>;
}

export function AdminLayout({ session, transport, modes, phone, initialArea = "dashboard", initialNode, initialDeveloper = false, ask }: {
  session: Session; transport: AdminTransport; modes: ReactNode; phone: boolean;
  initialArea?: Area; initialNode?: string; initialDeveloper?: boolean;
  /**
   * The Ask Ragon box's answering and action paths; the preview uses sample ones. Pass a stable object
   * (built once beside the transport): a new one ends the box session and clears its history.
   */
  ask?: AskPorts;
}) {
  const route = readAdminRoute(useSyncExternalStore(watchAdminRoute, adminLocation, () => ""));
  const area = route?.area ?? initialArea;
  const target = route?.target ?? initialNode ?? transport.primary;
  const [expanded, setExpanded] = useState(false);
  const [query, setQuery] = useState("");
  const [focusAction, setFocusAction] = useState<{ id: string }>();
  const menuButton = useRef<HTMLButtonElement>(null);
  const main = useRef<HTMLElement>(null);
  const drawerId = useId();
  const closeAreas = () => {
    setExpanded(false);
    setQuery("");
  };
  useEffect(() => {
    if (!expanded) return;
    const trigger = menuButton.current;
    return () => { if (trigger?.isConnected) trigger.focus(); };
  }, [expanded]);
  useEffect(() => {
    if (!focusAction) return;
    const selector = `[data-admin-action="${CSS.escape(focusAction.id)}"]`;
    const control = main.current?.querySelector(selector)?.querySelector<HTMLElement>("input, select, textarea, button:not([disabled])");
    if (control) control.focus();
    else {
      const heading = main.current?.querySelector("h1");
      heading?.setAttribute("tabindex", "-1");
      heading?.focus();
    }
  }, [focusAction]);
  const [jobId, setJobId] = useState<string>();
  const developerKey = `ragon.admin.developer:${JSON.stringify([session.accounts, session.user])}`;
  const [developerOn, setDeveloperOn] = useState(() => {
    try { return typeof window === "undefined" ? initialDeveloper : sessionStorage.getItem(developerKey) === "on" || initialDeveloper; }
    catch { return initialDeveloper; }
  });
  const changeDeveloper = (enabled: boolean) => {
    setDeveloperOn(enabled);
    try {
      if (enabled) sessionStorage.setItem(developerKey, "on");
      else sessionStorage.removeItem(developerKey);
    } catch { /* The preference still applies while this view is mounted. */ }
  };
  const node = transport.nodes.find(item => item.id === target)
    ?? transport.nodes.find(item => item.id === transport.primary) ?? transport.nodes[0];
  useEffect(() => {
    const closeOnBack = () => {
      setExpanded(false);
      setQuery("");
      setJobId(undefined);
    };
    window.addEventListener("popstate", closeOnBack);
    return () => window.removeEventListener("popstate", closeOnBack);
  }, []);
  useEffect(() => { if (!phone) setExpanded(false); }, [phone]);
  const subscribeSources = useMemo(
    () => transport.watchSourceCapability ?? (() => () => {}),
    [transport],
  );
  const sourceKey = useSyncExternalStore(
    subscribeSources,
    () => sourceSnapshotKey(transport, node),
    () => sourceSnapshotKey(transport, node),
  );
  void sourceKey;
  useEffect(() => {
    if (node.state === "offline" || nodeSourceCapability(transport, node) !== null) return;
    void transport.probeSourceCapability?.(node.id);
  }, [node, transport]);
  const nodeHasSource = nodeSourceCapability(transport, node)?.hasSource === true;
  const developerVisible = developerOn && nodeHasSource;
  const visibleAreas = (Object.keys(areas) as Area[]).filter(id => id !== "developer" || developerVisible);
  const shown = new Set(visibleAreas.filter(id => matchesArea(id, areas[id], query)));
  const activeArea: Area = area === "developer" && !developerVisible ? "dashboard" : area;
  const job = transport.jobs(node.id).find(item => item.id === jobId);
  const openArea = (next: Area, nodeId = node.id) => {
    if (next === "developer" && !developerVisible && nodeId === node.id) return;
    const nextTarget = transport.nodes.some(item => item.id === nodeId) ? nodeId : node.id;
    navigateAdmin({ area: next, target: nextTarget });
    setJobId(undefined);
    closeAreas();
  };
  const nav = <nav className="settings-nav" aria-label={en.menu}>
    <label className="admin-areas-search">{areaMenu.filter}
      <input type="search" value={query} data-admin-control="areas-filter" onChange={event => setQuery(event.target.value)} />
    </label>
    {Object.entries(areaGroups).map(([group, ids]) => {
      const matches = ids.filter(id => shown.has(id));
      return matches.length > 0 && <div key={group} className="admin-areas-group" role="group" aria-label={areaMenu[group as keyof typeof areaGroups]}>
        <span className="admin-areas-group-label">{areaMenu[group as keyof typeof areaGroups]}</span>
        {matches.map(id => <a key={id} data-admin-control={`area-${id}`} aria-current={activeArea === id ? "page" : undefined}
          href={typeof window === "undefined" ? `?admin=${id}&target=${encodeURIComponent(node.id)}`
            : adminHref(new URL(window.location.href), { area: id, target: node.id })}
          onClick={event => {
            if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey || event.button !== 0) return;
            event.preventDefault();
            openArea(id);
          }}><Icon name={areaIcons[id]} />{areas[id]}</a>)}
      </div>;
    })}
    {shown.size === 0 && <p role="status">{areaMenu.none}</p>}
  </nav>;
  const drawerOpen = phone && expanded;
  const askPorts = useMemo(() => ask ?? (transport.preview ? previewAsk(transport) : undefined), [ask, transport]);
  const askBox = useAskBox({ ports: askPorts, transport, session, area: activeArea, node, phone, openJob: setJobId, visible: visibleAreas,
    openArea });
  return <div className="admin-shell" dir={adminLocaleAttributes(resolveAdminLocale()).dir === "rtl" ? "rtl" : undefined} data-ask-open={(askBox.open && !phone) || undefined}>
    <aside>{modes}
      <CommandPalette catalogue={transport.catalogue(node.id)} visibleAreas={visibleAreas} choose={command => {
        openArea(command.area);
        if (command.action) setFocusAction({ id: command.action });
      }} />
      {phone && <button className="admin-menu" ref={menuButton} aria-expanded={drawerOpen} aria-haspopup="dialog"
        aria-controls={drawerOpen ? drawerId : undefined} data-admin-control="areas-open" onClick={() => setExpanded(true)}>{en.menu}</button>}
      {!phone && nav}
      {drawerOpen && <Dialog id={drawerId} drawer className="admin-areas-drawer" title={en.menu} close={closeAreas}
        onKeyDown={event => {
          if (event.key !== "Escape") return;
          event.preventDefault();
          closeAreas();
        }}>
        <button type="button" data-admin-control="areas-close" onClick={closeAreas}>{en.close}</button>
        <p className="admin-areas-current">{areaMenu.current(areas[activeArea])}</p>
        {nav}
      </Dialog>}
    </aside>
    <main ref={main}>{askBox.button}<label>{en.node} <select value={node.id} data-admin-control="target-node" onChange={event => openArea(activeArea, event.target.value)}>
      {transport.nodes.map(item => <option key={item.id} value={item.id}>● {item.name} · {en[item.state]}</option>)}</select></label>
      {transport.preview && <p className="admin-preview">{en.preview}</p>}
      <AdminPage key={JSON.stringify([activeArea, node.id])} {...{ node, session, transport, phone }}
        area={activeArea} developerEnabled={developerOn} onDeveloperChange={changeDeveloper}
        openJob={setJobId} openArea={openArea} />
    </main>
    {askBox.panel}
    {job && <Dialog drawer title={en.job} close={() => setJobId(undefined)}>
      <h3>{en.page(job.label, node.name)}</h3><p>{en[job.state]}</p><pre>{job.log.join("\n")}</pre>
      {job.state === "running" && <button onClick={() => { transport.cancel(job.id); setJobId(undefined); }}>{en.stopJob}</button>}
      <button onClick={() => setJobId(undefined)}>{en.close}</button>
    </Dialog>}
  </div>;
}
export function AdminShell(props: Omit<Parameters<typeof AdminLayout>[0], "phone">) {
  const phone = useSyncExternalStore(watchPhone, () => window.matchMedia(phoneQuery).matches, () => false);
  return <AdminLayout {...props} phone={phone} />;
}
