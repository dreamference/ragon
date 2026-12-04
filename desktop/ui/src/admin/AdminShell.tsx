import { useState, useSyncExternalStore, type ReactNode } from "react";
import { ActionForm, Dialog } from "./ActionForm";
import { areas, en, type Area } from "./english";
import type { AdminTransport, NodeInfo, Session } from "./transport";
import { AuditPage } from "./pages/audit/AuditPage";
import { downloadFile, transportAudit } from "./pages/audit/auditTransport";
import { ModelResultFields, ModelsPage } from "./pages/models/ModelsPage";
import type { ModelsController } from "./pages/models/controller";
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

export function AdminPage({ area, node, session, transport, openJob, save = downloadFile, modelsController }: {
  area: Area; node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void;
  save?(name: string, text: string): void; modelsController?: ModelsController;
}) {
  const actions = transport.catalogue(node.id).filter(action => action.area === area);
  const jobs = transport.jobs(node.id);
  return <><h1>{en.page(areas[area], node.name)}</h1>
    {area === "jobs" ? jobs.length ? jobs.map(job => <button key={job.id} onClick={() => openJob(job.id)}>
      {job.label} · {en[job.state]}</button>) : <p>{en.noJobs}</p>
    : node.state === "offline" ? <p>{en.away}</p>
    : area === "audit" ? <AuditPage key={node.id} source={transportAudit(transport, node.id)} save={save} />
    : area === "models" ? <ModelsPage key={node.id} {...{ node, session, transport, openJob }} controller={modelsController} />
    : actions.length ? actions.map(action =>
      <ActionForm key={action.id} {...{ action, node, session, transport, openJob }} />) : <p>{en.unavailable}</p>}
  </>;
}

export function AdminLayout({ session, transport, modes, phone, initialArea = "dashboard", initialJobId, modelsController }: {
  session: Session; transport: AdminTransport; modes: ReactNode; phone: boolean;
  initialArea?: Area; initialJobId?: string; modelsController?: ModelsController;
}) {
  const [area, setArea] = useState<Area>(initialArea);
  const [target, setTarget] = useState(transport.primary);
  const [expanded, setExpanded] = useState(false);
  const [jobId, setJobId] = useState<string | undefined>(initialJobId);
  const node = transport.nodes.find(item => item.id === target)!;
  useSyncExternalStore(transport.watchJobs ?? (() => () => {}), transport.jobVersion ?? (() => 0), () => 0);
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
      <p className="admin-preview">{en.preview}</p>
      <AdminPage key={JSON.stringify([area, node.id])} {...{ area, node, session, transport, modelsController }} openJob={setJobId} />
    </main>
    {job && <Dialog drawer title={en.job} close={() => setJobId(undefined)}>
      <h3>{en.page(job.label, node.name)}</h3><p>{en[job.state]}</p>
      {job.bytesFetched !== undefined && !!job.totalBytes && <progress value={job.bytesFetched} max={job.totalBytes} />}
      <pre>{job.log.join("\n")}</pre>
      <ModelResultFields fields={job.fields ?? (job.state === "running" ? { bytesFetched: job.bytesFetched } : undefined)} />
      {job.state === "running" && <button onClick={() => { transport.cancel(job.id); setJobId(undefined); }}>{en.stopJob}</button>}
      <button onClick={() => setJobId(undefined)}>{en.close}</button>
    </Dialog>}
  </div>;
}
export function AdminShell(props: Omit<Parameters<typeof AdminLayout>[0], "phone">) {
  const phone = useSyncExternalStore(watchPhone, () => window.matchMedia(phoneQuery).matches, () => false);
  return <AdminLayout {...props} phone={phone} />;
}
