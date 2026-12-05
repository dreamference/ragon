import { useMemo, useState, useSyncExternalStore, type ReactNode } from "react";
import { ActionForm, Dialog } from "./ActionForm";
import { areas, en, type Area } from "./english";
import type { AdminTransport, NodeInfo, Session } from "./transport";
import { AuditPage } from "./pages/audit/AuditPage";
import { downloadFile, transportAudit } from "./pages/audit/auditTransport";
import { DashboardPage } from "./pages/dashboard/DashboardPage";
import { AccountsPage } from "./pages/accounts/AccountsPage";
import { BackupsPage } from "./pages/backups/BackupsPage";
import { EnergyPage } from "./pages/energy/EnergyPage";
import { ForgePage } from "./pages/forge/ForgePage";
import { LabsPage } from "./pages/labs/LabsPage";
import { transportLabs } from "./pages/labs/labsSource";
import { ServerPage } from "./pages/server/ServerPage";
import "./admin.css";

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

export function AdminPage({ area, node, session, transport, openJob, openArea, phone = false, save = downloadFile }: {
  area: Area; node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
  openArea?(area: Area, nodeId?: string): void; phone?: boolean; save?(name: string, text: string): void;
}) {
  const actions = transport.catalogue(node.id).filter(action => action.area === area);
  const jobs = transport.jobs(node.id);
  const labs = useMemo(() => transportLabs(transport, node.id), [transport, node.id]);
  return <><h1>{en.page(areas[area], node.name)}</h1>
    {area === "dashboard" ? <DashboardPage {...{ node, session, transport, openJob, phone }} openArea={openArea ?? (() => {})} />
    : area === "jobs" ? jobs.length ? jobs.map(job => <button key={job.id} onClick={() => openJob(job.id)}>
      {job.label} · {en[job.state]}</button>) : <p>{en.noJobs}</p>
    : area === "accounts" && actions.some(action => action.id === "node.user.list")
      ? (session.accounts ? <AccountsPage key={node.id} {...{ node, session, transport, openJob }} /> : <p>{en.unavailable}</p>)
    : node.state === "offline" ? <p>{en.away}</p>
    : area === "audit" ? <AuditPage key={node.id} source={transportAudit(transport, node.id)} save={save} />
    : area === "backups" ? actions.some(action => action.id === "backup.status")
      && actions.some(action => action.id === "backup.destinations")
      ? <BackupsPage key={node.id} {...{ node, session, transport }} /> : <p>{en.unavailable}</p>
    : area === "energy" ? <EnergyPage key={node.id} transport={transport} node={node.id} />
    : area === "forge" ? actions.some(action => action.id === "forge.status")
      && actions.some(action => action.id === "forge.storage")
      ? <ForgePage key={node.id} {...{ node, session, transport, openJob }} /> : <p>{en.unavailable}</p>
    : area === "server" ? <ServerPage key={node.id} {...{ node, session, transport, openJob }} />
    : area === "labs" ? <LabsPage key={node.id} source={labs} />
    : actions.length ? actions.map(action =>
      <ActionForm key={JSON.stringify([node.id, action.id])} {...{ action, node, session, transport, openJob }} />) : <p>{en.unavailable}</p>}
  </>;
}

export function AdminLayout({ session, transport, modes, phone, initialArea = "dashboard", initialNode }: {
  session: Session; transport: AdminTransport; modes: ReactNode; phone: boolean;
  initialArea?: Area; initialNode?: string;
}) {
  const [area, setArea] = useState<Area>(initialArea);
  const [target, setTarget] = useState(initialNode ?? transport.primary);
  const [expanded, setExpanded] = useState(false);
  const [jobId, setJobId] = useState<string>();
  const node = transport.nodes.find(item => item.id === target) ?? transport.nodes[0];
  const job = transport.jobs(node.id).find(item => item.id === jobId);
  return <div className="admin-shell">
    <aside>{modes}
      {phone && <button className="admin-menu" aria-expanded={expanded} onClick={() => setExpanded(!expanded)}>{en.menu}</button>}
      {(!phone || expanded) && <nav aria-label={en.menu}>{(Object.keys(areas) as Area[]).map(id =>
        <button key={id} aria-current={area === id ? "page" : undefined}
          onClick={() => { setArea(id); setExpanded(false); }}>{areas[id]}</button>)}</nav>}
    </aside>
    <main><label>{en.node} <select value={node.id} onChange={event => { setTarget(event.target.value); setJobId(undefined); }}>
      {transport.nodes.map(item => <option key={item.id} value={item.id}>● {item.name} · {en[item.state]}</option>)}</select></label>
      {transport.preview && <p className="admin-preview">{en.preview}</p>}
      <AdminPage key={JSON.stringify([area, node.id])} {...{ area, node, session, transport, phone }}
        openJob={setJobId} openArea={(next, nodeId) => {
          if (nodeId && transport.nodes.some(item => item.id === nodeId)) setTarget(nodeId);
          setArea(next);
          setExpanded(false);
        }} />
    </main>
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
