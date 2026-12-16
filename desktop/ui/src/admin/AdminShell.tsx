import { NodePlacement } from "./pages/placement/Placement";
import { MovePage } from "./pages/nodes/move/MovePage";
import { PowerPage } from "./pages/power/PowerPage";
import { NightPage } from "./pages/night/NightPage";
import { transportNight } from "./pages/night/api";
import { StoragePage } from "./pages/storage/StoragePage";
import { useEffect, useMemo, useState, useSyncExternalStore, type ReactNode } from "react";
import { adminLocaleAttributes, resolveAdminLocale } from "../i18n";
import { Icon, type IconName } from "../icons";
import { ActionForm, Dialog } from "./ActionForm";
import { areas, catalogueText, en, type Area } from "./english";
import type { AdminTransport, NodeInfo, Session } from "./transport";
import { AuditPage } from "./pages/audit/AuditPage";
import { downloadFile, transportAudit } from "./pages/audit/auditTransport";
import { DashboardPage } from "./pages/dashboard/DashboardPage";
import { DeveloperPage, DeveloperSettings, TypedActionCard } from "./pages/developer/DeveloperPage";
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
import { UsagePage } from "./pages/usage/UsagePage";
import { usageText } from "./pages/usage/text";
import { SettingsPage } from "./pages/settings/SettingsPage";
import { KeysPage } from "./pages/keys/KeysPage";
import { useAskBox } from "./ask/AskBox";
import type { AskPorts } from "./ask/port";
import { previewAsk } from "./ask/preview";
import "./admin.css";

const areaIcons: Record<Area, IconName> = {
  dashboard: "panelLeft", jobs: "clock", server: "terminal", models: "archive", nodes: "monitor",
  accounts: "shield", usage: "activity", remote: "globe", messengers: "messageSquare", updates: "refresh", host: "monitor",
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

export function AdminConnection({ failed }: { failed: boolean }) {
  return <section><h1>{failed ? en.connectionHeading : en.admin}</h1>
    <p role="status">{failed ? en.connectionFailed : en.connecting}</p></section>;
}

function CatalogueForms({ actions, node, session, transport, openJob }: {
  actions: ReturnType<AdminTransport["catalogue"]>; node: NodeInfo; session: Session;
  transport: AdminTransport; openJob(id: string): void;
}) {
  const sources = [...new Set(actions.flatMap(action => Object.values(action.inputs)
    .flatMap(input => typeof input.kind === "string" && /^(?:list:)?pick:/.test(input.kind)
      ? [input.kind.replace(/^(?:list:)?pick:|\?$/g, "")] : [])))].sort().join(",");
  const [, refresh] = useState(0);
  useEffect(() => {
    if (!sources || !transport.fetchPicks) return;
    let active = true;
    void Promise.allSettled(sources.split(",").map(source => transport.fetchPicks!(node.id, source)))
      .then(() => { if (active) refresh(count => count + 1); });
    return () => { active = false; };
  }, [node.id, sources, transport]);
  return <>{actions.map(action => action.catalogueForm
    ? <TypedActionCard key={JSON.stringify([node.id, action.id])} {...{ action, node, session, transport, openJob }}
        picksOf={list => transport.picks(node.id, list)} />
    : <ActionForm key={JSON.stringify([node.id, action.id])} {...{ action, node, session, transport, openJob }} />)}</>;
}

export function AdminPage({
  area, node, session, transport, openJob, openArea, phone = false, save = downloadFile,
  saveBundle = saveBundleFile, developerEnabled = false, onDeveloperChange,
}: {
  area: Area; node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
  openArea?(area: Area, nodeId?: string): void; phone?: boolean; save?(name: string, text: string): void;
  saveBundle?(name: string, bytes: Uint8Array): void; developerEnabled?: boolean; onDeveloperChange?(next: boolean): void;
}) {
  const offered = transport.catalogue(node.id).filter(action => action.area === area);
  // Nodes and Services can mount dedicated pages alongside catalogue operations.
  // Keep the generic operations in their typed renderer on either page.
  const mixedArea = area === "nodes" || area === "services";
  const additional = mixedArea ? offered.filter(action => action.catalogueForm) : [];
  const actions = mixedArea ? offered.filter(action => !action.catalogueForm) : offered;
  const fleetActions = area === "nodes" ? transport.catalogue(transport.primary) : [];
  const hasPlacement = fleetActions.some(action => action.id === "placement.show");
  const canMove = fleetActions.some(action => action.id === "node.primary");
  const jobs = transport.jobs(node.id);
  const night = useMemo(() => transportNight(transport, node.id), [transport, node.id]);
  const labs = useMemo(() => transportLabs(transport, node.id), [transport, node.id]);
  const sourceCap = nodeSourceCapability(transport, node);
  const nodeHasSource = sourceCap?.hasSource === true;
  const heading = area === "usage" ? usageText.heading : area === "dashboard" ? en.fleetOverview : area === "audit" ? en.fleetAudit
    : area === "keys" ? areas.keys : en.page(areas[area], node.name);
  return <><h1>{heading}</h1>
    {area === "dashboard" ? <DashboardPage {...{ node, session, transport, openJob, phone }} openArea={openArea ?? (() => {})} />
    : area === "jobs" ? jobs.length ? jobs.map(job => <button key={job.id} onClick={() => openJob(job.id)}>
      {job.label} · {en[job.state]}</button>) : <p>{en.noJobs}</p>
    : area === "accounts" && actions.some(action => action.id === "node.user.list")
      ? (session.accounts ? <AccountsPage key={node.id} {...{ node, session, transport, openJob }} /> : <p>{en.unavailable}</p>)
    : area === "keys" ? (actions.some(action => action.id === "cert.list")
      ? <KeysPage key={node.id} {...{ node, session, transport, openJob }} /> : <p>{en.unavailable}</p>)
    : area === "audit" ? <AuditPage key={transport.primary} source={transportAudit(transport, transport.primary)} save={save} />
    : area === "usage" ? (session.accounts && transport.catalogue(transport.primary).some(action => action.id === "node.user.usage")
      ? <UsagePage transport={transport} node={transport.primary} download={save} /> : <p>{en.unavailable}</p>)
    : area === "nodes" && (hasPlacement || canMove) ? <>
        {hasPlacement && <NodePlacement {...{ session, transport }} />}
        {canMove && transport.moveJob &&
          <MovePage nodes={transport.nodes} primary={transport.primary} accounts={session.accounts}
            transport={{ call: transport.run, stepUp: transport.stepUp, job: transport.moveJob }} />}
        {node.state === "offline" ? <p>{en.away}</p> : actions.filter(action =>
          !["placement.show", "placement.set", "node.drain", "node.undrain", "node.primary"].includes(action.id)).map(action =>
          <ActionForm key={action.id} {...{ action, node, session, transport, openJob }} />)}
      </>
    : node.state === "offline" ? <p>{en.away}</p>
    : area === "backups" ? actions.some(action => action.id === "backup.status")
      && actions.some(action => action.id === "backup.destinations")
      ? <BackupsPage key={node.id} {...{ node, session, transport }} /> : <p>{en.unavailable}</p>
    : area === "energy" ? <EnergyPage key={node.id} transport={transport} node={node.id} />
    : area === "forge" ? actions.some(action => action.id === "forge.status")
      && actions.some(action => action.id === "forge.storage")
      ? <ForgePage key={node.id} {...{ node, session, transport, openJob }} /> : <p>{en.unavailable}</p>
    : area === "host" ? actions.some(action => action.id === "host.check" || action.id === "diag.bundle")
      ? <HostPage key={node.id} {...{ node, session, transport, openJob, openArea }} saveBundle={saveBundle} />
      : <p>{en.unavailable}</p>
    : area === "night" && actions.some(action => action.id === "night.status") ? <>
        <NightPage key={node.id} api={night} node={node.name} nodeId={node.id} offers={id => actions.some(a => a.id === id)} />
        {actions.filter(action => !["night.status", "night.enable", "night.pause", "night.resume"].includes(action.id)).map(action =>
          <ActionForm key={action.id} {...{ action, node, session, transport, openJob }} />)}
      </>
    : area === "services" && actions.some(action => ["node.reboot", "node.shutdown", "services.restart"].includes(action.id)) ? <>
        <PowerPage key={node.id} {...{ node, session, transport, openJob }} />
        {actions.filter(action => !["node.reboot", "node.shutdown", "services.restart"].includes(action.id)).map(action =>
          <ActionForm key={action.id} {...{ action, node, session, transport, openJob }} />)}
      </>
    : area === "storage" && actions.some(action => action.id === "storage.usage") ? <StoragePage {...{ node, session, transport }} />
    : area === "sidecars" ? actions.some(action =>
        action.id === "airgap.status" || action.id === "searxng.status" || action.id === "images.status" || action.id === "voice.status")
      ? <SidecarsPage key={node.id} {...{ node, session, transport, openJob, openArea }} />
      : <p>{en.unavailable}</p>
    : area === "server" ? <ServerPage key={node.id} {...{ node, session, transport, openJob }} />
    : area === "labs" ? <LabsPage key={node.id} source={labs} />
    : area === "settings" && (nodeHasSource || actions.length > 0) ? <>
        {actions.some(action => action.id === "settings.get") &&
          <SettingsPage key={node.id} node={node.id} transport={transport} editable={actions.some(action => action.id === "settings.set")} />}
        {nodeHasSource && <DeveloperSettings node={node} enabled={developerEnabled} onChange={onDeveloperChange ?? (() => {})} />}
        {actions.filter(action => action.id !== "settings.get" && action.id !== "settings.set").map(action =>
          <ActionForm key={action.id} {...{ action, node, session, transport, openJob }} />)}
      </>
    : area === "developer" ? (developerEnabled && nodeHasSource && actions.length > 0
      ? <DeveloperPage key={node.id} {...{ node, session, transport, openJob, openArea }} />
      : <p>{en.unavailable}</p>)
    : area === "mail" && actions.length ? <>
        {catalogueText.mailSections.map(section => {
          const offered = actions.filter(action => action.id.split(".", 1)[0] === section.namespace);
          return <section key={section.namespace}><h2>{section.heading}</h2>
            {offered.length ? <CatalogueForms actions={offered} {...{ node, session, transport, openJob }} />
              : <p>{section.empty}</p>}
          </section>;
        })}
      </>
    : actions.length ? <CatalogueForms {...{ actions, node, session, transport, openJob }} /> : additional.length ? null : <p>{en.unavailable}</p>}
    {additional.length > 0 && node.state !== "offline" &&
      <CatalogueForms actions={additional} {...{ node, session, transport, openJob }} />}
  </>;
}

export function AdminLayout({ session, transport, modes, phone, initialArea = "dashboard", initialNode, initialDeveloper = false, ask }: {
  session: Session; transport: AdminTransport; modes: ReactNode; phone: boolean;
  initialArea?: Area; initialNode?: string; initialDeveloper?: boolean;
  /** The Ask Ragon box's answering and action paths; the preview uses sample ones. */
  ask?: AskPorts;
}) {
  const [area, setArea] = useState<Area>(initialArea);
  const [target, setTarget] = useState(initialNode ?? transport.primary);
  const [expanded, setExpanded] = useState(false);
  const [jobId, setJobId] = useState<string>();
  const [developerOn, setDeveloperOn] = useState(initialDeveloper);
  const node = transport.nodes.find(item => item.id === target) ?? transport.nodes[0];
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
  const activeArea: Area = area === "developer" && !developerVisible ? "dashboard" : area;
  const job = transport.jobs(node.id).find(item => item.id === jobId);
  const askPorts = useMemo(() => ask ?? (transport.preview ? previewAsk(transport) : undefined), [ask, transport]);
  const askBox = useAskBox({ ports: askPorts, transport, session, area: activeArea, node, phone, openJob: setJobId, visible: visibleAreas,
    openArea: (next, nodeId) => { setTarget(nodeId); setArea(next); setExpanded(false); } });
  return <div className="admin-shell" dir={adminLocaleAttributes(resolveAdminLocale()).dir === "rtl" ? "rtl" : undefined} data-ask-open={(askBox.open && !phone) || undefined}>
    <aside>{modes}
      {phone && <button className="admin-menu" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>{en.menu}</button>}
      {(!phone || expanded) && <nav className="settings-nav" aria-label={en.menu}>{visibleAreas.map(id =>
        <button key={id} aria-current={activeArea === id ? "page" : undefined}
          onClick={() => { setArea(id); setExpanded(false); }}><Icon name={areaIcons[id]} />{areas[id]}</button>)}</nav>}
    </aside>
    <main>{askBox.button}<label>{en.node} <select value={node.id} onChange={event => { setTarget(event.target.value); setJobId(undefined); }}>
      {transport.nodes.map(item => <option key={item.id} value={item.id}>● {item.name} · {en[item.state]}</option>)}</select></label>
      {transport.preview && <p className="admin-preview">{en.preview}</p>}
      <AdminPage key={JSON.stringify([activeArea, node.id])} {...{ node, session, transport, phone }}
        area={activeArea} developerEnabled={developerOn} onDeveloperChange={setDeveloperOn}
        openJob={setJobId} openArea={(next, nodeId) => {
          if (nodeId && transport.nodes.some(item => item.id === nodeId)) setTarget(nodeId);
          setArea(next);
          setExpanded(false);
        }} />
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
