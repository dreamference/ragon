import { desktopLine } from "../i18n/desktop";
import { PowerPage } from "./pages/power/PowerPage";
import { NightPage } from "./pages/night/NightPage";
import { transportNight } from "./pages/night/api";
import { StoragePage } from "./pages/storage/StoragePage";
import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { NodePlacement } from "./pages/placement/Placement";
import { MovePage } from "./pages/nodes/move/MovePage";
import { AuthorityCard } from "./pages/nodes/authority/AuthorityCard";
import { adminLocale, adminLocaleAttributes, applyAdminDocument } from "../i18n";
import { Icon, type IconName } from "../icons";
import { ActionForm, AdminPreview, Dialog } from "./ActionForm";
import { CheckStatus } from "./CheckStatus";
import { areaMenu, areas, catalogueText, checkText, en, unavailableArea, type Area } from "./english";
import type { AdminSignInAnswer, AdminState } from "../account";
import { AdminAnswerError, canAdmin, madeForPrimary, primaryNow, type AdminTransport, type IdleLockState, type NodeInfo, type Session } from "./transport";
import { NodesTable } from "./pages/nodes/table/NodesTable";
import { PairingPanel } from "./pages/nodes/pairing/PairingPanel";
import { JobDrawer, JobsPage, jobsSnapshotKey, restoreJobsDrawerFocus } from "./pages/jobs/JobsPage";
import { AuditPage } from "./pages/audit/AuditPage";
import { downloadFile, transportAudit } from "./pages/audit/auditTransport";
import { MessageLogPage } from "./pages/messageLog/MessageLogPage";
import { DashboardPage } from "./pages/dashboard/DashboardPage";
import { DeveloperPage, DeveloperSettings, TypedActionCard } from "./pages/developer/DeveloperPage";
import { nodeSourceCapability } from "./pages/developer/developer";
import { AccountsPage } from "./pages/accounts/AccountsPage";
import { accountsText } from "./pages/accounts/english";
import { SigninSection } from "./pages/signin/SigninPage";
import { BackupsPage } from "./pages/backups/BackupsPage";
import { EnergyPage } from "./pages/energy/EnergyPage";
import { ForgePage } from "./pages/forge/ForgePage";
import { HostPage } from "./pages/host/HostPage";
import { saveBundleFile } from "./pages/host/host";
import { LabsPage } from "./pages/labs/LabsPage";
import { transportLabs } from "./pages/labs/labsSource";
import { ServerPage } from "./pages/server/ServerPage";
import { SidecarsPage } from "./pages/sidecars/SidecarsPage";
import { TracesPage } from "./pages/traces/TracesPage";
import { RollbackSection } from "./pages/updates/UpdatesPage";
import { UsagePage } from "./pages/usage/UsagePage";
import { usageText } from "./pages/usage/text";
import { SettingsPage } from "./pages/settings/SettingsPage";
import { KeysPage } from "./pages/keys/KeysPage";
import { FirstRunOffer, FirstRunReopen, FirstRunWizard } from "./pages/first-run/FirstRunWizard";
import { browserStore, shouldOffer, wizardShown } from "./pages/first-run/firstRun";
import { adminHref, adminLocation, areaGroups, matchesArea, navigateAdmin, readAdminRoute, watchAdminRoute } from "./navigation";
import { CommandPalette } from "./palette/Palette";
import { ASK_ACTIONS_IN_APP } from "./askSwitch";
import { useAskBox } from "./ask/AskBox";
import type { AskPorts } from "./ask/port";
import { previewAsk } from "./ask/preview";
import { LanguageSettings } from "./LanguageSettings";
import "./admin.css";

const areaIcons: Record<Area, IconName> = {
  dashboard: "panelLeft", jobs: "clock", server: "terminal", models: "archive", nodes: "monitor",
  accounts: "shield", usage: "activity", remote: "globe", messengers: "messageSquare", updates: "refresh", host: "monitor",
  night: "moon", forge: "gitFork", monitor: "activity", services: "plug", adapters: "plug",
  mail: "messageSquare", storage: "folder", backups: "archive", sidecars: "plug", keys: "shield",
  settings: "settings", energy: "activity", labs: "code", audit: "file", traces: "activity", developer: "terminal",
};

// Not `width < 700px`: Safari 15.4 reads no range syntax. This is the same boundary, fractions included.
const phoneQuery = "not all and (min-width: 700px)";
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

interface CatalogueFormsProps {
  actions: ReturnType<AdminTransport["catalogue"]>; node: NodeInfo; session: Session;
  transport: AdminTransport; openJob(id: string): void;
}

/** The forms, below why a pick list could not be read: without it an empty list looks like "there are none". */
function CatalogueForms(props: CatalogueFormsProps) {
  const [unread, setUnread] = useState<string[]>([]);
  return <>{unread.map(reason => <p key={reason} role="alert">{reason}</p>)}<PickedForms {...props} setUnread={setUnread} /></>;
}

function PickedForms({ actions, node, session, transport, openJob, setUnread }: CatalogueFormsProps & {
  setUnread(reasons: string[]): void;
}) {
  const sources = [...new Set(actions.flatMap(action => Object.values(action.inputs)
    .flatMap(input => typeof input.kind === "string" && /^(?:list:)?pick:/.test(input.kind)
      ? [input.kind.replace(/^(?:list:)?pick:|\?$/g, "")] : [])))].sort().join(",");
  const [, refresh] = useState(0);
  useEffect(() => {
    if (!sources || !transport.fetchPicks) return;
    let active = true;
    void Promise.allSettled(sources.split(",").map(source => transport.fetchPicks!(node.id, source)))
      .then(reads => {
        if (!active) return;
        refresh(count => count + 1);
        setUnread([...new Set(reads.flatMap(read => read.status === "fulfilled" ? []
          : [read.reason instanceof AdminAnswerError && read.reason.said || en.failed]))]);
      });
    return () => { active = false; setUnread([]); };
  }, [node.id, sources, transport]);
  const drawnFor = primaryNow(transport);
  return <>{actions.map(action => action.catalogueForm
    ? <TypedActionCard key={JSON.stringify([node.id, drawnFor, action.id])} {...{ action, node, session, transport, openJob }}
        picksOf={list => transport.picks(node.id, list)} />
    : <ActionForm key={JSON.stringify([node.id, drawnFor, action.id])} {...{ action, node, session, transport, openJob }} />)}</>;
}

function idleLockSnapshotKey(transport: AdminTransport): string {
  const state = transport.idleLock?.();
  if (!state) return "0:0:0:";
  return `${state.locked ? 1 : 0}:${state.busy ? 1 : 0}:${state.bootstrap ? 1 : 0}:${state.error}`;
}

function IdleUnlockDialog({ transport, state }: { transport: AdminTransport; state: IdleLockState }) {
  const [password, setPassword] = useState("");
  const ready = !state.busy && password.length > 0;
  const dismiss = () => transport.dismissIdleLock?.();
  return <Dialog title={en.idleLockTitle} close={dismiss}>
    <p>{en.idleLockNotice}</p>
    {state.error && <p role="alert" data-admin-control="idle-unlock-error">{state.error}</p>}
    <form onSubmit={event => {
      event.preventDefault();
      if (!ready || !transport.unlock) return;
      void transport.unlock(password).then(ok => {
        if (ok) setPassword("");
      });
    }}>
      <label>{en.accountPassword}
        <input
          data-admin-control="idle-unlock-password"
          required
          type="password"
          autoComplete="current-password"
          disabled={state.busy}
          value={password}
          onChange={event => setPassword(event.target.value)}
        />
      </label>
      <div className="admin-dialog-actions">
        <button type="button" data-admin-control="idle-unlock-cancel" disabled={state.busy} onClick={dismiss}>
          {en.cancel}
        </button>
        <button className="primary" data-admin-control="idle-unlock-submit" disabled={!ready}>
          {state.busy ? en.idleUnlocking : en.idleUnlockAction}
        </button>
      </div>
    </form>
  </Dialog>;
}

export function AdminConnection({ failed, retry, lastSuccess }: { failed: boolean; retry?: () => void; lastSuccess?: number }) {
  return <section><h1>{failed ? en.connectionHeading : en.admin}</h1>
    <CheckStatus id="primary-connection" failure={checkText.primaryFailed} pending={en.connecting}
      check={{ phase: failed ? "failed" : "pending", lastSuccess }} retry={retry} /></section>;
}

/** The sentence with why after it, when why is a code or an HTTP status: nothing else of an error is shown. */
function withCause(said: string, cause?: string): string {
  return cause && /^(?:[A-Z][A-Z0-9_]{1,63}|HTTP \d{3})$/.test(cause) ? `${said} (${cause})` : said;
}

/** Admin's own sign-in in the desktop app: its grant is kept in memory only, so a restart asks for the password once. */
export function AdminPassword({ account, node, signIn, done }: {
  /** Whose password, and for which node: the names main sends it by, not the ones the window shows elsewhere. */
  account: string; node: string;
  signIn(password: string): Promise<AdminSignInAnswer>; done(): void;
}) {
  const [password, setPassword] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  // The server checks no password for a moment after a wrong one, the right one included: the button waits it out.
  const [wait, setWait] = useState(0);
  useEffect(() => {
    if (!wait) return;
    const timer = window.setTimeout(() => setWait(0), wait * 1000);
    return () => window.clearTimeout(timer);
  }, [wait]);
  return <section><h1>{en.admin}</h1>
    {error && <p role="alert" data-admin-control="admin-password-error">{error}</p>}
    <form onSubmit={event => {
      event.preventDefault();
      if (busy || wait) return;
      setBusy(true);
      setError("");
      void signIn(password).catch((): AdminSignInAnswer => ({ ok: false, reason: "unreachable" })).then(answer => {
        setBusy(false);
        setPassword("");
        // Another account, node or session is active by now and nothing was sent: Admin asks again, for that one.
        if (answer.ok || answer.reason === "changed") done();
        else if (answer.reason === "password") setWait(answer.seconds);
        if (!answer.ok && answer.reason !== "changed") setError(answer.reason === "password" ? en.idleUnlockFailed : answer.reason === "limited" ? accountsText.lockedFor(Math.ceil(answer.seconds / 60)) : withCause(checkText.primaryFailed, "cause" in answer ? answer.cause : undefined));
      });
    }}>
      <p><bdi data-admin-field="account">{account}</bdi> · <bdi data-admin-field="node">{node}</bdi></p>
      <label>{en.accountPassword}
        <input data-admin-control="admin-password" type="password" autoComplete="current-password" autoFocus
          disabled={busy} value={password} onChange={event => setPassword(event.target.value)} />
      </label>
      <button className="primary" data-admin-control="admin-password-submit" disabled={busy || wait > 0}>
        {busy ? en.idleUnlocking : en.idleUnlockAction}
      </button>
    </form></section>;
}

export function AdminPage({
  area, node, session, transport: connection, openJob, openArea, phone = false, save = downloadFile,
  saveBundle = saveBundleFile, developerEnabled = false, onDeveloperChange,
}: {
  area: Area; node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string, opener?: HTMLElement | null): void;
  openArea?(area: Area, nodeId?: string): void; phone?: boolean; save?(name: string, text: string): void;
  saveBundle?(name: string, bytes: Uint8Array): void; developerEnabled?: boolean; onDeveloperChange?(next: boolean): void;
}) {
  // The page is drawn for the primary known now, and what it sends says so. Pages with something for the whole fleet
  // are keyed by it: another primary draws them anew, without the dialogs, choices and lists made for the last one.
  const transport = madeForPrimary(connection);
  const drawnFor = JSON.stringify([node.id, primaryNow(connection)]);
  // A node's tags have their own controls on the dashboard's cards.
  const offered = transport.catalogue(node.id).filter(action => action.area === area && !action.id.startsWith("fleet.tag."));
  // Nodes and Services can mount dedicated pages alongside catalogue operations.
  // Keep the generic operations in their typed renderer on either page.
  const mixedArea = area === "nodes" || area === "services";
  const additional = mixedArea ? offered.filter(action => action.catalogueForm) : [];
  const actions = mixedArea ? offered.filter(action => !action.catalogueForm) : offered;
  const night = useMemo(() => transportNight(transport, node.id), [transport, node.id]);
  const fleetActions = area === "nodes" ? transport.catalogue(transport.primary) : [];
  const hasPlacement = fleetActions.some(action => action.id === "placement.show");
  const hasTable = fleetActions.some(action => action.id === "fleet.nodes");
  const canMove = fleetActions.some(action => action.id === "node.primary");
  const [paired, setPaired] = useState(0);
  const messageLog = useMemo(() => ({ page: async (after: number, limit: number) => transport.messageLog?.(after, limit) }), [transport]);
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
    : area === "keys" ? areas.keys : area === "usage" ? usageText.heading : area === "traces" ? areas.traces : en.page(areas[area], node.name);
  return <><h1>{heading}</h1>
    {area === "messengers" && node.state !== "offline" && actions.length > 0 && <p>{en.messengerThreadHelp}</p>}
    {transport.primaryUnknown && ["dashboard", "nodes", "accounts", "keys", "backups", "updates", "audit"].includes(area) &&
      <div role="status"><p>{en.primaryUnknown}</p>
        {transport.refreshAskMode && <button type="button" data-admin-control="primary-unknown-retry"
          onClick={() => void transport.refreshAskMode!()}>{checkText.retry}</button>}</div>}
    {area === "nodes" && transport.authority &&
      <AuthorityCard key={transport.primary} load={transport.authority} save={save} />}
    {area === "dashboard" ? <>
      {node.id === transport.primary && session.accounts && canAdmin(session) && transport.pairing &&
        <PairingPanel key={JSON.stringify([node.id, session.user])} api={transport.pairing} />}
      <DashboardPage key={drawnFor} {...{ node, session, transport, openJob, phone }} openArea={openArea ?? (() => {})} />
    </>
    : area === "jobs" ? <JobsPage key={drawnFor} {...{ node, session, transport, openJob }} />
    : area === "accounts" && actions.some(action => action.id === "node.user.list")
      ? (session.accounts ? <>
        <AccountsPage key={drawnFor} {...{ node, session, transport, openJob }} />
        {session.role === "admin" && actions.some(action => action.id === "node.sso.show")
          && <SigninSection key={`${drawnFor}:signin`} {...{ node, session, transport, openJob }} />}
      </> : unavailable)
    : area === "keys" ? (actions.some(action => action.id === "cert.list")
      ? <KeysPage key={drawnFor} {...{ node, session, transport, openJob }} /> : unavailable)
    : area === "audit" ? !transport.primaryUnknown && <>
        <AuditPage key={transport.primary} source={transportAudit(transport, transport.primary)} save={save} />
        {transport.messageLogOn?.() && canAdmin(session) && <MessageLogPage key={`${transport.primary}:messages`} source={messageLog} />}
      </>
    : area === "usage" ? (session.accounts && transport.catalogue(transport.primary).some(action => action.id === "node.user.usage")
      ? <UsagePage transport={transport} node={transport.primary} download={save} /> : unavailable)
    : area === "traces" ? (transport.telemetry?.() ? <TracesPage transport={transport} /> : unavailable)
    : area === "nodes" && (hasTable || hasPlacement || canMove) ? <>
        {hasTable && <NodesTable key={`${drawnFor}:${paired}`} {...{ session, transport, openJob }} />}
        {hasTable && session.accounts && canAdmin(session) && transport.pairing &&
          <PairingPanel key={JSON.stringify([transport.primary, session.user])} api={transport.pairing} approved={() => setPaired(count => count + 1)} />}
        {hasPlacement && <NodePlacement key={`${drawnFor}:placement`} {...{ session, transport, openJob }} drains={!hasTable} />}
        {canMove && transport.moveJob &&
          <MovePage nodes={transport.nodes} primary={transport.primary} accounts={session.accounts}
            transport={{ call: transport.run, stepUp: transport.stepUp, job: transport.moveJob }} />}
        {node.state === "offline" ? <p>{en.away}</p> : actions.filter(action =>
          !["placement.show", "placement.set", "node.drain", "node.undrain", "node.upgrade", "node.primary", "fleet.nodes", "fleet.cap.set", "fleet.user-cap.set"].includes(action.id)).map(action =>
          <ActionForm key={`${drawnFor}:${action.id}`} {...{ action, node, session, transport, openJob }} />)}
      </>
    : node.state === "offline" ? unavailable
    : area === "backups" ? actions.some(action => action.id === "backup.status")
      && actions.some(action => action.id === "backup.destinations")
      ? <BackupsPage key={drawnFor} {...{ node, session, transport, openJob }} /> : unavailable
    : area === "energy" ? <EnergyPage key={node.id} transport={transport} node={node.id} />
    : area === "forge" ? actions.some(action => action.id === "forge.status")
      && actions.some(action => action.id === "forge.storage")
      ? <ForgePage key={node.id} {...{ node, session, transport, openJob }} /> : unavailable
    : area === "host" ? actions.some(action => action.id === "host.check" || action.id === "diag.bundle")
      ? <HostPage key={node.id} {...{ node, session, transport, openJob, openArea }} saveBundle={saveBundle} />
      : unavailable
    : area === "night" && actions.some(action => action.id === "night.status") ? <>
        <NightPage key={node.id} api={night} node={node.name} nodeId={node.id} offers={id => actions.some(a => a.id === id)} />
        {actions.filter(action => !["night.status", "night.enable", "night.pause", "night.resume"].includes(action.id)).map(action =>
          <ActionForm key={`${drawnFor}:${action.id}`} {...{ action, node, session, transport, openJob }} />)}
      </>
    : area === "services" && actions.some(action => ["node.reboot", "node.shutdown", "services.restart"].includes(action.id)) ? <>
        <PowerPage key={node.id} {...{ node, session, transport, openJob }} />
        {actions.filter(action => !["node.reboot", "node.shutdown", "services.restart"].includes(action.id)).map(action =>
          <ActionForm key={`${drawnFor}:${action.id}`} {...{ action, node, session, transport, openJob }} />)}
      </>
    : area === "storage" && actions.some(action => action.id === "storage.usage") ? <StoragePage {...{ node, session, transport }} />
    : area === "sidecars" ? actions.some(action =>
        action.id === "airgap.status" || action.id === "searxng.status" || action.id === "images.status" || action.id === "voice.status")
      ? <SidecarsPage key={node.id} {...{ node, session, transport, openJob, openArea }} />
      : unavailable
    : area === "server" ? <ServerPage key={node.id} {...{ node, session, transport, openJob }} />
    : area === "labs" ? <LabsPage key={node.id} source={labs} />
    : area === "settings" ? <><LanguageSettings />{(nodeHasSource || actions.length > 0) ? <>
        {actions.some(action => action.id === "settings.get") &&
          <SettingsPage key={node.id} node={node.id} transport={transport} editable={actions.some(action => action.id === "settings.set")} />}
        {nodeHasSource && <DeveloperSettings node={node} enabled={developerEnabled} onChange={onDeveloperChange ?? (() => {})} />}
        {actions.filter(action => action.id !== "settings.get" && action.id !== "settings.set").map(action =>
          <ActionForm key={`${drawnFor}:${action.id}`} {...{ action, node, session, transport, openJob }} />)}
      </> : unavailable}</>
    : area === "developer" ? (developerEnabled && nodeHasSource && actions.length > 0
      ? <DeveloperPage key={node.id} {...{ node, session, transport, openJob, openArea }} />
      : unavailable)
    : area === "mail" && actions.length ? <>
        {catalogueText.mailSections.map(section => {
          const offered = actions.filter(action => action.id.split(".", 1)[0] === section.namespace);
          return <section key={section.namespace}><h2>{section.heading}</h2>
            {offered.length ? <CatalogueForms actions={offered} {...{ node, session, transport, openJob }} />
              : <p>{section.empty}</p>}
          </section>;
        })}
      </>
    : area === "updates" && actions.some(action => action.id === "update.rollback") ? <>
        <CatalogueForms actions={actions.filter(action => action.id !== "update.rollback")} {...{ node, session, transport, openJob }} />
        <RollbackSection key={drawnFor} {...{ node, session, transport, openJob }}
          action={actions.find(action => action.id === "update.rollback")!}
          forms={actions => <CatalogueForms {...{ actions, node, session, transport, openJob }} />} />
      </>
    : actions.length ? <CatalogueForms {...{ actions, node, session, transport, openJob }} /> : additional.length ? null : unavailable}
    {additional.length > 0 && node.state !== "offline" &&
      <CatalogueForms actions={additional} {...{ node, session, transport, openJob }} />}
  </>;
}

/** Developer tools are shown once switched on, traces while the primary has telemetry on; every other area always. */
const areaOffered = (area: Area, developer: boolean, traces: boolean): boolean =>
  area === "developer" ? developer : area === "traces" ? traces : true;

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
  const [firstRunStore] = useState(browserStore);
  const [firstRunAt, setFirstRunAt] = useState<Area | null>(null);
  const [, setFirstRunSaved] = useState(0);
  const currentJobIdRef = useRef<string | undefined>(jobId);
  currentJobIdRef.current = jobId;
  const jobOpenerRef = useRef<HTMLElement | null>(null);
  const restoreFocusJobRef = useRef<{ opener: HTMLElement | null; jobId: string } | null>(null);
  const openJobDrawer = useCallback((id: string, opener?: HTMLElement | null) => {
    if (opener !== undefined) {
      jobOpenerRef.current = opener;
    } else if (currentJobIdRef.current === undefined) {
      const active = typeof document !== "undefined" ? document.activeElement : null;
      jobOpenerRef.current =
        active instanceof HTMLElement && active !== document.body && active !== document.documentElement
          ? active
          : null;
    }
    currentJobIdRef.current = id;
    setJobId(id);
  }, []);
  const closeJobDrawer = useCallback(() => {
    const closing = currentJobIdRef.current;
    if (closing !== undefined) {
      restoreFocusJobRef.current = { opener: jobOpenerRef.current, jobId: closing };
      jobOpenerRef.current = null;
      currentJobIdRef.current = undefined;
    }
    setJobId(undefined);
  }, []);
  const node = transport.nodes.find(item => item.id === target)
    ?? transport.nodes.find(item => item.id === transport.primary) ?? transport.nodes[0];
  useEffect(() => {
    const closeOnBack = () => {
      setExpanded(false);
      setQuery("");
      closeJobDrawer();
    };
    window.addEventListener("popstate", closeOnBack);
    return () => window.removeEventListener("popstate", closeOnBack);
  }, [closeJobDrawer]);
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
  const subscribeJobs = useMemo(
    () => transport.watchJobs ?? (() => () => {}),
    [transport],
  );
  const jobsKey = useSyncExternalStore(
    subscribeJobs,
    () => jobsSnapshotKey(transport),
    () => jobsSnapshotKey(transport),
  );
  void jobsKey;
  const subscribeIdleLock = useMemo(
    () => transport.watchIdleLock ?? (() => () => {}),
    [transport],
  );
  const idleKey = useSyncExternalStore(
    subscribeIdleLock,
    () => idleLockSnapshotKey(transport),
    () => idleLockSnapshotKey(transport),
  );
  void idleKey;
  const subscribePrimary = useMemo(() => transport.watchPrimary ?? (() => () => {}), [transport]);
  void useSyncExternalStore(subscribePrimary, () => primaryNow(transport), () => primaryNow(transport));
  const idleState = transport.idleLock?.() ?? { locked: false, busy: false, error: "" };
  useEffect(() => {
    if (idleState.bootstrap || node.state === "offline" || nodeSourceCapability(transport, node) !== null) return;
    void transport.probeSourceCapability?.(node.id);
  }, [idleState.bootstrap, node, transport]);
  const nodeHasSource = nodeSourceCapability(transport, node)?.hasSource === true;
  const developerVisible = developerOn && nodeHasSource;
  const tracesVisible = transport.telemetry?.() === true;
  const visibleAreas = (Object.keys(areas) as Area[]).filter(id => areaOffered(id, developerVisible, tracesVisible));
  const shown = new Set(visibleAreas.filter(id => matchesArea(id, areas[id], query)));
  const activeArea: Area = areaOffered(area, developerVisible, tracesVisible) ? area : "dashboard";
  const firstRunOpen = wizardShown(firstRunAt, activeArea, node.id, transport.primary);
  useEffect(() => { if (firstRunAt !== null && !firstRunOpen) setFirstRunAt(null); }, [firstRunAt, firstRunOpen]);
  const firstRunOffer = firstRunAt === null && activeArea === "dashboard"
    && shouldOffer(firstRunStore, transport.primary, transport.preview === true);
  const openFirstRun = (from: Area) => { navigateAdmin({ area: activeArea, target: transport.primary }); closeJobDrawer(); setFirstRunAt(from); };
  const job = transport.nodes.flatMap(item => transport.jobs(item.id)).find(item => item.id === jobId);
  const jobNode = job ? (transport.nodes.find(item => item.id === job.node) ?? node) : node;
  useEffect(() => {
    if (jobId !== undefined || typeof document === "undefined") return;
    const pending = restoreFocusJobRef.current;
    if (!pending) return;
    restoreFocusJobRef.current = null;
    restoreJobsDrawerFocus(pending.opener, pending.jobId);
  }, [jobId]);
  const openArea = (next: Area, nodeId = node.id) => {
    if (next === "traces" && !tracesVisible) return;
    if (next === "developer" && !developerVisible && nodeId === node.id) return;
    const nextTarget = transport.nodes.some(item => item.id === nodeId) ? nodeId : node.id;
    navigateAdmin({ area: next, target: nextTarget });
    closeJobDrawer();
    closeAreas();
  };
  const askPorts = useMemo(() => ask ?? (transport.preview ? previewAsk(transport) : undefined), [ask, transport]);
  // Ask's mode on the node (read at connect, again before a review card sends): the notice and the
  // review cards follow it; an advisor node drops any card the box still holds.
  const askMode = useSyncExternalStore(
    useCallback((listener: () => void) => transport.watchAskMode?.(listener) ?? (() => {}), [transport]),
    () => transport.askMode?.() ?? "advisor",
    () => transport.askMode?.() ?? "advisor",
  );
  const askBox = useAskBox({ acting: ASK_ACTIONS_IN_APP && askMode === "acting", ports: idleState.locked ? undefined : askPorts, transport, session, area: activeArea, node, phone, openJob: openJobDrawer, visible: visibleAreas,
    openArea: (next, nodeId) => openArea(next, nodeId) });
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
  // The page takes Admin's language and direction before it paints; leaving Admin puts the app's back.
  useLayoutEffect(() => applyAdminDocument(adminLocale()), []);
  const { lang, dir } = adminLocaleAttributes(adminLocale());
  if (idleState.bootstrap) {
    return <div className="admin-shell" lang={lang} dir={dir === "rtl" ? "rtl" : undefined}>
      <aside>{modes}</aside>
      <main>
        <p role="status">{en.idleLockNotice}</p>
        {!idleState.locked && (
          <button
            type="button"
            className="primary"
            data-admin-control="idle-unlock-reopen"
            onClick={() => transport.reopenIdleLock?.()}
          >
            {en.idleUnlockAction}
          </button>
        )}
      </main>
      {idleState.locked && <IdleUnlockDialog transport={transport} state={idleState} />}
    </div>;
  }
  return <div className="admin-shell" lang={lang} dir={dir === "rtl" ? "rtl" : undefined} data-ask-open={(askBox.open && !phone) || undefined}>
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
    <main ref={main}><AdminPreview.Provider value={transport.preview === true}>{askBox.button}<label>{en.node} <select value={node.id} data-admin-control="target-node" onChange={event => openArea(activeArea, event.target.value)}>
      {transport.nodes.map(item => <option key={item.id} value={item.id}>● {item.name} · {en[item.state]}</option>)}</select></label>
      {node.publicPage && <p className="public-page-notice" role="note">{en.publicPage(node.publicPage, "ragon-admin web public disable")}</p>}
      {node.publicSignInCounts && <p>{desktopLine("internetSignInCounts", adminLocale(), {
        failures: node.publicSignInCounts[0], lockouts: node.publicSignInCounts[1],
      })}</p>}
      {node.publicCertificateWarning && <p className="public-cert-warning" role="alert">{node.publicCertificateWarning}</p>}
      {transport.preview && <p className="admin-preview">{en.preview}</p>}
      {firstRunOffer && <FirstRunOffer
        node={transport.nodes.find(item => item.id === transport.primary) ?? node} store={firstRunStore}
        primary={transport.primary} start={() => openFirstRun("dashboard")} later={() => setFirstRunSaved(n => n + 1)} />}
      {firstRunOpen ? <FirstRunWizard node={node}
        session={session} transport={madeForPrimary(transport)} store={firstRunStore} openJob={setJobId} close={() => setFirstRunAt(null)}
        openArea={next => { setFirstRunAt(null); openArea(next, transport.primary); }} />
      : <AdminPage key={JSON.stringify([activeArea, node.id])} {...{ node, session, transport, phone }}
        area={activeArea} developerEnabled={developerOn} onDeveloperChange={changeDeveloper}
        openJob={openJobDrawer} openArea={openArea} />}
      {firstRunAt === null && activeArea === "settings" &&
        <FirstRunReopen store={firstRunStore} primary={transport.primary} open={() => openFirstRun("settings")} />}
    </AdminPreview.Provider></main>
    {askBox.panel}
    {job && <JobDrawer key={primaryNow(transport)} job={job} node={jobNode} session={session} transport={madeForPrimary(transport)}
      close={closeJobDrawer} openJob={openJobDrawer} />}
    {idleState.locked && <IdleUnlockDialog transport={transport} state={idleState} />}
  </div>;
}
/** Admin before its transport is in: already in Admin's language and direction, as the shell will be. */
export function AdminConnecting({ failed, modes, lastSuccess, retry, state, signIn, browserOnly, failure }: {
  failed: boolean;
  failure?: unknown;
  /** The node has no accounts: Admin of it is opened in the browser on the node itself (adminOnlyInBrowser). */
  browserOnly?: boolean; modes: ReactNode; lastSuccess?: number; retry?: () => void;
  /** What the desktop app's Admin lacks to open, when a person can say it or should know it. */
  state?: AdminState | null;
  signIn?(password: string, binding: string): Promise<AdminSignInAnswer>;
}) {
  useLayoutEffect(() => applyAdminDocument(adminLocale()), []);
  const { lang, dir } = adminLocaleAttributes(adminLocale());
  return <main className="admin-shell" lang={lang} dir={dir === "rtl" ? "rtl" : undefined}><aside>{modes}</aside>{browserOnly ? <section><h1>{en.admin}</h1><p data-admin-state="browser-only">{en.browserOnlyAdmin}</p></section>
    : failure instanceof AdminAnswerError && failure.status === 503 && failure.refused === "node_identity_missing" && failure.said
      ? <section><h1>{en.admin}</h1><p role="status">{failure.said}</p></section>
    : state?.wants === "company" ? <section><h1>{en.admin}</h1><p data-admin-state="company-account">{en.companyAccount}</p></section>
    : state?.wants === "password" && signIn ? <AdminPassword key={state.binding} account={state.account} node={state.node} signIn={password => signIn(password, state.binding)} done={() => retry?.()} />
    : <AdminConnection failed={failed} lastSuccess={lastSuccess} retry={retry} />}</main>;
}

export function AdminShell(props: Omit<Parameters<typeof AdminLayout>[0], "phone">) {
  const phone = useSyncExternalStore(watchPhone, () => window.matchMedia(phoneQuery).matches, () => false);
  return <AdminLayout {...props} phone={phone} />;
}
