import { askAnchor, askRow } from "../../ask/anchors";
import { useEffect, useRef, useState } from "react";
import { Confirmation, submit } from "../../ActionForm";
import { Help } from "../../help/Help";
import { formatAdminNumber } from "../../../i18n";
import {
  compareNullableNumber,
  compareText,
  nextSort,
  paginateRows,
  SortHeader,
  sortRows,
  TableToolbar,
  type SortDirection,
  type SortState,
} from "../../TableToolbar";
import { needsStepUp, type Action, type AdminTransport, type NodeInfo, type Request, type Session } from "../../transport";
import { AdminKeyMintForm } from "./AdminKeyMintForm";
import { keysText as text } from "./english";
import {
  ADMIN_KEY_MINT,
  buildAdminKeyRevokeRequest,
  buildRegularKeyRevokeRequest,
  classifyCertificateExpiry,
  formatEpochUtc,
  formatIsoUtc,
  keyUsageTotal,
  loadKeysInventory,
  type AdminKeyEntry,
  type CertificateEntry,
  type KeysInventorySnapshot,
  type KeyUsageDay,
  type KeysRegularEntry,
} from "./keys";

interface PendingRevoke {
  action: Action;
  request: Request;
  stepUp: boolean;
}

export type KeySortColumn = "name" | "owner" | "scope" | "lastUse" | "status";
export const KEYS_PAGE_SIZE = 25;

interface UnifiedKeyRow {
  id: string;
  name: string;
  owner: string;
  kind: "user" | "admin";
  scopeLabel: string;
  /** The row's revoke or stop control for the Ask reference. */
  ask?: ReturnType<typeof askRow>;
  lastUse: number | null;
  lastUseLabel: string;
  usage: KeyUsageDay[];
  statusKind: "active" | "revoked" | "expired";
  expiryStatusLabel: string;
  statusTimestamp: number | null;
  created: number | null;
  canRevoke: boolean;
  revokeAria: string;
  revokeButtonLabel: string;
  onRevoke?: () => void;
}

function unavailableBannerText(reason: string | null): string {
  if (reason === "node_identity_mismatch") return text.certsUnavailableMismatch;
  if (reason === "node_identity_unavailable") return text.certsUnavailableIdentity;
  if (reason === "node_disconnected") return text.certsUnavailableDisconnected;
  return text.certsUnavailableGeneric;
}

function stateLabel(cert: CertificateEntry): string {
  if (cert.state === "available") return text.stateAvailable;
  if (cert.state === "not_configured") return text.stateNotConfigured;
  return text.stateUnavailable;
}

/** The latest days of a key's use that its row menu lists. */
const USAGE_DAYS_LISTED = 7;

function KeyUsage({ use }: { use: Omit<KeyUsageDay, "day"> }) {
  return <>{text.usage(formatAdminNumber(use.requests), formatAdminNumber(use.inputTokens), formatAdminNumber(use.outputTokens))}</>;
}

export function KeysInventoryTable({
  snapshot,
  primaryDisplayName,
  evalNow,
  canRevokeRegular,
  canRevokeAdmin,
  busy,
  onRevokeRegular,
  onRevokeAdmin,
  pageSize = KEYS_PAGE_SIZE,
  initialSearch = "",
  initialScope = "all",
  initialStatus = "all",
  initialSort,
  initialPage = 1,
}: {
  snapshot: KeysInventorySnapshot;
  primaryDisplayName: string;
  evalNow: number;
  canRevokeRegular: boolean;
  canRevokeAdmin: boolean;
  busy: boolean;
  onRevokeRegular(entry: KeysRegularEntry): void;
  onRevokeAdmin(entry: AdminKeyEntry): void;
  pageSize?: number;
  initialSearch?: string;
  initialScope?: "all" | "user" | "admin";
  initialStatus?: "all" | "active" | "revoked" | "expired";
  initialSort?: SortState<KeySortColumn>;
  initialPage?: number;
}) {
  const [search, setSearch] = useState(initialSearch);
  const [scopeFilter, setScopeFilter] = useState<"all" | "user" | "admin">(initialScope);
  const [statusFilter, setStatusFilter] = useState<"all" | "active" | "revoked" | "expired">(initialStatus);
  const [sort, setSort] = useState<SortState<KeySortColumn> | undefined>(initialSort);
  const [page, setPage] = useState(initialPage);

  const rows: UnifiedKeyRow[] = [];

  if (!snapshot.regularKeysUnavailable) {
    for (const entry of snapshot.regularKeys) {
      const rowKey = entry.selector ?? `${entry.accountId}:${entry.keyId}:${entry.status}`;
      const isActive = entry.status === "active" && entry.revocable && entry.selector !== null;
      const expiryStatusLabel = isActive
        ? text.statusActive
        : entry.revokedAt !== null
          ? text.statusRevokedAt(formatEpochUtc(entry.revokedAt, text.neverUsed))
          : text.statusRevoked;
      rows.push({
        id: `regular:${rowKey}`,
        name: entry.name,
        owner: entry.username,
        kind: "user",
        ask: askRow("keys", "node.user.stop", entry.selector ?? `${entry.accountId}:${entry.keyId}:${entry.status}`),
        scopeLabel: text.scopeUserApi,
        lastUse: entry.lastUse,
        lastUseLabel: formatEpochUtc(entry.lastUse, text.neverUsed),
        usage: entry.usage ?? [],
        statusKind: isActive ? "active" : "revoked",
        expiryStatusLabel,
        statusTimestamp: entry.revokedAt,
        created: entry.created,
        canRevoke: Boolean(isActive && canRevokeRegular),
        revokeAria: text.revokeRegularAria(entry.name, entry.username),
        revokeButtonLabel: text.revokeRegularButton,
        onRevoke: () => onRevokeRegular(entry),
      });
    }
  }

  if (!snapshot.adminKeysUnavailable) {
    for (const entry of snapshot.adminKeys) {
      const owner = entry.username || primaryDisplayName;
      const isExpired = entry.expires !== null && entry.expires * 1000 <= evalNow;
      const expiryStatusLabel = isExpired
        ? text.statusExpiredAt(formatEpochUtc(entry.expires, text.neverUsed))
        : entry.expires !== null
          ? text.statusActiveExpires(formatEpochUtc(entry.expires, text.neverUsed))
          : text.statusActive;
      rows.push({
        id: `admin:${entry.id}`,
        name: entry.name,
        owner,
        kind: "admin",
        ask: askRow("keys", "admin.key.revoke", entry.id),
        scopeLabel: entry.actions.length > 0
          ? text.scopeAdminActions(entry.actions.join(", "))
          : text.scopeAdminApi,
        lastUse: entry.lastUse,
        lastUseLabel: formatEpochUtc(entry.lastUse, text.neverUsed),
        usage: [],
        statusKind: isExpired ? "expired" : "active",
        expiryStatusLabel,
        statusTimestamp: entry.expires,
        created: entry.created,
        canRevoke: Boolean(entry.revocable && canRevokeAdmin),
        revokeAria: text.revokeAdminAria(entry.name, owner),
        revokeButtonLabel: text.revokeAdminButton,
        onRevoke: () => onRevokeAdmin(entry),
      });
    }
  }

  // A node that counts no use has no such column.
  const counted = rows.some(row => row.usage.length > 0);
  const needle = search.trim().toLowerCase();
  const filtered = rows.filter(row => {
    if (scopeFilter !== "all" && row.kind !== scopeFilter) return false;
    if (statusFilter !== "all" && row.statusKind !== statusFilter) return false;
    if (!needle) return true;
    return (
      row.name.toLowerCase().includes(needle)
      || row.owner.toLowerCase().includes(needle)
      || row.scopeLabel.toLowerCase().includes(needle)
      || row.expiryStatusLabel.toLowerCase().includes(needle)
    );
  });

  const comparators: Record<KeySortColumn, (a: UnifiedKeyRow, b: UnifiedKeyRow, dir: SortDirection) => number> = {
    name: (a, b, dir) => compareText(a.name, b.name, dir),
    owner: (a, b, dir) => compareText(a.owner, b.owner, dir),
    scope: (a, b, dir) => compareText(a.scopeLabel, b.scopeLabel, dir),
    lastUse: (a, b, dir) => compareNullableNumber(a.lastUse, b.lastUse, dir),
    status: (a, b, dir) => {
      const byKind = compareText(a.expiryStatusLabel, b.expiryStatusLabel, dir);
      return byKind !== 0 ? byKind : compareNullableNumber(a.statusTimestamp, b.statusTimestamp, dir);
    },
  };

  const sorted = sortRows(filtered, sort, comparators);
  const { pageRows, currentPage, totalPages, startIndex, endIndex } = paginateRows(sorted, page, pageSize);
  const isFiltered = needle !== "" || scopeFilter !== "all" || statusFilter !== "all";
  const clearFilters = () => {
    setSearch("");
    setScopeFilter("all");
    setStatusFilter("all");
    setPage(1);
  };

  return <div {...askAnchor("keys", "keys")}>
    {snapshot.regularKeysUnavailable && <p role="alert">{text.regularKeysUnavailable}</p>}
    {!snapshot.regularKeysUnavailable && snapshot.regularKeys.length === 0 && <p>{text.noRegularKeys}</p>}
    {snapshot.adminKeysUnavailable && <p>{text.adminKeysUnavailable}</p>}
    {!snapshot.adminKeysUnavailable && snapshot.adminKeys.length === 0 && <p>{text.noAdminKeys}</p>}

    {rows.length > 0 && <>
      <TableToolbar
        controlPrefix="keys"
        ariaLabel={text.keysToolbar}
        filterLabel={text.filterKeys}
        filterPlaceholder={text.filterKeysPlaceholder}
        search={search}
        onSearch={value => { setSearch(value); setPage(1); }}
        filters={<>
          <label>{text.filterScope}
            <select aria-label={text.filterScope} {...askAnchor("keys", "keys.filter-scope")} data-admin-control="keys.filter-scope" value={scopeFilter}
              onChange={event => { setScopeFilter(event.target.value as "all" | "user" | "admin"); setPage(1); }}>
              <option value="all">{text.allScopes}</option>
              <option value="user">{text.scopeUserApi}</option>
              <option value="admin">{text.scopeAdminApi}</option>
            </select></label>
          <label>{text.filterStatus}
            <select aria-label={text.filterStatus} {...askAnchor("keys", "keys.filter-status")} data-admin-control="keys.filter-status" value={statusFilter}
              onChange={event => { setStatusFilter(event.target.value as "all" | "active" | "revoked" | "expired"); setPage(1); }}>
              <option value="all">{text.allStatuses}</option>
              <option value="active">{text.statusActive}</option>
              <option value="revoked">{text.statusRevoked}</option>
              <option value="expired">{text.statusExpired}</option>
            </select></label>
        </>}
        isFiltered={isFiltered}
        onClearFilters={clearFilters}
        clearFiltersLabel={text.clearFilters}
        countText={text.showingKeys(startIndex, endIndex, filtered.length, rows.length)}
        currentPage={currentPage}
        totalPages={totalPages}
        onPage={setPage}
      />

      {filtered.length === 0 ? <div role="status">
        <p>{text.noMatchingKeys}</p>
        <button type="button" data-admin-control="keys.empty-clear-filters" onClick={clearFilters}>
          {text.clearFilters}
        </button>
      </div> : <table className="admin-keys-table">
        <thead><tr>
          <SortHeader column="name" label={text.colName} sort={sort}
            onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="keys" />
          <SortHeader column="owner" label={text.colOwner} sort={sort}
            onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="keys" />
          <SortHeader column="scope" label={text.colScope} sort={sort}
            onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="keys" />
          <SortHeader column="lastUse" label={text.colLastUse} sort={sort}
            onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="keys" />
          {counted && <th scope="col">{text.colUsage}</th>}
          <SortHeader column="status" label={text.colExpiryStatus} sort={sort}
            onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="keys" />
          <th scope="col">{text.colActions}</th>
        </tr></thead>
        <tbody>
          {pageRows.map(row => <tr key={row.id} data-key-scope={row.kind} data-key-status={row.statusKind}>
            <th scope="row">{row.name}</th>
            <td>{row.owner}</td>
            <td>{row.scopeLabel}</td>
            <td>{row.lastUseLabel}</td>
            {counted && <td>{row.usage.length > 0 && <KeyUsage use={keyUsageTotal(row.usage)} />}</td>}
            <td>{row.expiryStatusLabel}</td>
            <td>
              <details className="admin-row-menu" data-admin-control={`keys.row-menu.${row.id}`}>
                <summary aria-label={text.rowMenuAria(row.name, row.owner)}>{text.rowMenuLabel}</summary>
                <div>
                  {row.created !== null && <p>{text.createdDetail(formatEpochUtc(row.created, text.neverUsed))}</p>}
                  {row.usage.length > 0 && <ul aria-label={text.usageByDay}>
                    {row.usage.slice(-USAGE_DAYS_LISTED).map(day => <li key={day.day}>{day.day} · <KeyUsage use={day} /></li>)}
                  </ul>}
                  {row.canRevoke ? (
                    <button
                      {...row.ask}
                      className="danger-button"
                      type="button"
                      disabled={busy}
                      aria-label={row.revokeAria}
                      onClick={row.onRevoke}
                    >
                      {row.revokeButtonLabel}
                    </button>
                  ) : (
                    <span>{text.noRowActions}</span>
                  )}
                </div>
              </details>
            </td>
          </tr>)}
        </tbody>
      </table>}
    </>}
  </div>;
}

export function KeysPage({
  node,
  session,
  transport,
  openJob,
  nowMs,
  initialSnapshot = null,
}: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
  nowMs?: number;
  initialSnapshot?: KeysInventorySnapshot | null;
}) {
  const [snapshot, setSnapshot] = useState<KeysInventorySnapshot | null>(initialSnapshot);
  const [pending, setPending] = useState<PendingRevoke | null>(null);
  const [message, setMessage] = useState("");
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);
  const mounted = useRef(false);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  async function refresh() {
    const next = await loadKeysInventory(transport, node, session.accounts);
    if (mounted.current) setSnapshot(next);
  }

  useEffect(() => {
    let active = true;
    setSnapshot(null);
    setPending(null);
    setMessage("");
    setProblem("");
    loadKeysInventory(transport, node, session.accounts)
      .then(next => {
        if (active) setSnapshot(next);
      })
      .catch(() => {
        if (active) {
          setSnapshot({
            nodeId: null,
            certificatesUnavailable: true,
            certificatesReason: "node_disconnected",
            certificates: [],
            regularKeys: [],
            regularKeysUnavailable: true,
            adminKeys: [],
            adminKeysUnavailable: true,
          });
        }
      });
    return () => {
      active = false;
    };
  }, [transport, node.id, node.state, session.accounts]);

  const localActions = transport.catalogue(node.id);
  const primaryActions =
    node.id === transport.primary ? localActions : transport.catalogue(transport.primary);
  const certListAction = localActions.find(entry => entry.id === "cert.list");
  const mintAction = primaryActions.find(entry => entry.id === ADMIN_KEY_MINT);
  const stopAction =
    localActions.find(entry => entry.id === "node.user.stop")
    ?? primaryActions.find(entry => entry.id === "node.user.stop");
  const adminRevokeAction =
    localActions.find(entry => entry.id === "admin.key.revoke")
    ?? primaryActions.find(entry => entry.id === "admin.key.revoke");
  const primaryNode = transport.nodes.find(item => item.id === transport.primary);
  const primaryDisplayName = primaryNode?.name ?? transport.primary;

  async function executePending(item: PendingRevoke, proof?: string) {
    setPending(null);
    setBusy(true);
    try {
      const answer = await submit(transport, item.request, proof);
      if (!mounted.current) return;
      if (needsStepUp(answer)) {
        if (proof !== undefined) throw new Error(text.failed);
        setPending({ ...item, stepUp: true });
        return;
      }
      if (answer.greyed || answer.ok === false) {
        await refresh();
        if (!mounted.current) return;
        setProblem(answer.summary || text.failed);
        return;
      }
      const fallbackSummary =
        item.request.action === "admin.key.revoke"
          ? text.adminKeyRevokedSummary(String(item.request.inputs.key ?? ""))
          : "";
      if (answer.job) openJob(answer.job);
      await refresh();
      if (!mounted.current) return;
      setMessage(answer.summary || fallbackSummary);
      setProblem("");
    } catch {
      if (mounted.current) setProblem(text.failed);
    } finally {
      if (mounted.current) setBusy(false);
    }
  }

  function promptRegularKeyRevoke(entry: KeysRegularEntry) {
    if (!stopAction || !snapshot) return;
    try {
      const request = buildRegularKeyRevokeRequest(node.id, entry, snapshot.regularKeys);
      const action: Action = {
        ...stopAction,
        label: text.revokeRegularButton,
        effect: () => text.revokeRegularEffect(entry.name, entry.username, primaryDisplayName),
      };
      setPending({ action, request, stepUp: false });
    } catch {
      setProblem(text.failed);
    }
  }

  function promptAdminKeyRevoke(entry: AdminKeyEntry) {
    if (!adminRevokeAction || !snapshot) return;
    try {
      const request = buildAdminKeyRevokeRequest(node.id, entry, snapshot.adminKeys);
      const action: Action = {
        ...adminRevokeAction,
        label: text.revokeAdminButton,
        effect: targetNode => text.revokeAdminEffect(entry.name, targetNode),
      };
      setPending({ action, request, stepUp: false });
    } catch {
      setProblem(text.failed);
    }
  }

  const evalNow = nowMs ?? Date.now();
  const availableCerts = snapshot
    ? snapshot.certificates.filter(cert => cert.state === "available")
    : [];
  const expiredCount = availableCerts.filter(
    cert => classifyCertificateExpiry(cert.expiresAt, evalNow) === "expired",
  ).length;
  const expiringSoonCount = availableCerts.filter(
    cert => classifyCertificateExpiry(cert.expiresAt, evalNow) === "expiring_soon",
  ).length;
  const allNotConfigured =
    snapshot !== null
    && !snapshot.certificatesUnavailable
    && snapshot.certificates.length > 0
    && snapshot.certificates.every(cert => cert.state === "not_configured");

  return (
    <div className="admin-keys">
      {certListAction && <Help action={certListAction} />}
      {message && <p role="status">{message}</p>}
      {problem && <p role="alert">{problem}</p>}

      <section aria-label={text.certsHeading(node.name)}>
        <h2>{text.certsHeading(node.name)}</h2>
        <p>{text.certsIntro}</p>
        <p>{text.lifecycleNote}</p>

        {snapshot === null ? (
          <>
            <p>{text.certsLoading}</p>
            <div>
              <button type="button" disabled aria-disabled="true">{text.renewButton}</button>
              <button type="button" disabled aria-disabled="true">{text.revokeCertButton}</button>
            </div>
          </>
        ) : snapshot.certificatesUnavailable ? (
          <>
            <p role="alert">{unavailableBannerText(snapshot.certificatesReason)}</p>
            <div>
              <button type="button" disabled aria-disabled="true">{text.renewButton}</button>
              <button type="button" disabled aria-disabled="true">{text.revokeCertButton}</button>
            </div>
          </>
        ) : (
          <>
            {snapshot.nodeId && <p>{text.boundNodeUuid(snapshot.nodeId)}</p>}
            {expiredCount > 0 && (
              <p role="alert">{text.expiryBannerExpired(expiredCount)}</p>
            )}
            {expiringSoonCount > 0 && (
              <p role="alert">{text.expiryBannerSoon(expiringSoonCount)}</p>
            )}
            {snapshot.certificates.length === 0 || allNotConfigured ? (
              <p>{text.certsEmpty}</p>
            ) : (
              <ul>
                {snapshot.certificates.map(cert => {
                  const expiryState =
                    cert.state === "available"
                      ? classifyCertificateExpiry(cert.expiresAt, evalNow)
                      : "ok";
                  const formattedExpiry = formatIsoUtc(cert.expiresAt);
                  const serviceTitle = text.services[cert.service];
                  const evidenceTitle = cert.evidence ? text.evidence[cert.evidence] : null;
                  const reasonDetail = cert.reason ? text.reasons[cert.reason] : null;
                  return (
                    <li key={cert.service}>
                      <h3>{serviceTitle}</h3>
                      <p>
                        <strong>{stateLabel(cert)}</strong>
                        {cert.state === "available" && (
                          <>
                            {" · "}
                            <span>
                              {expiryState === "expired"
                                ? text.expiredBadge
                                : expiryState === "expiring_soon"
                                  ? text.expiringSoonBadge
                                  : text.validBadge}
                            </span>
                          </>
                        )}
                        {evidenceTitle ? ` · ${text.labelColon(text.evidenceLabel, evidenceTitle)}` : ""}
                        {cert.servesWebListener ? ` · ${text.webListenerActive}` : ""}
                      </p>
                      {cert.state === "available" ? (
                        <>
                          <p>{text.labelColon(text.expiresLabel, formattedExpiry)}</p>
                          {expiryState === "expired" && (
                            <p role="alert">{text.expiredAlert(formattedExpiry)}</p>
                          )}
                          {expiryState === "expiring_soon" && (
                            <p role="alert">{text.expiringSoonAlert(formattedExpiry)}</p>
                          )}
                          <p>
                            {text.leafFingerprintLabel}: <code>{cert.fingerprint}</code>
                          </p>
                          <p>
                            {text.issuerFingerprintLabel}: <code>{cert.issuerFingerprint}</code>
                          </p>
                        </>
                      ) : (
                        reasonDetail && <p>{reasonDetail}</p>
                      )}
                      <div>
                        <button
                          type="button"
                          disabled
                          aria-disabled="true"
                          aria-label={text.labelParen(text.renewButton, serviceTitle)}
                        >
                          {text.renewButton}
                        </button>
                        <button className="danger-button"
                          type="button"
                          disabled
                          aria-disabled="true"
                          aria-label={text.labelParen(text.revokeCertButton, serviceTitle)}
                        >
                          {text.revokeCertButton}
                        </button>
                      </div>
                    </li>
                  );
                })}
              </ul>
            )}
          </>
        )}
      </section>

      <section aria-label={text.keysHeading(primaryDisplayName)}>
        <h2>{text.keysHeading(primaryDisplayName)}</h2>
        <p>{text.keysPrimaryNote(primaryDisplayName)}</p>

        {!session.accounts ? (
          <p>{text.accountsOffNote}</p>
        ) : snapshot === null ? (
          <p>{text.certsLoading}</p>
        ) : (
          <>
            {mintAction && primaryNode && primaryNode.state !== "offline" && session.signedIn &&
              session.role === "admin" && !session.apiKey && (
                <AdminKeyMintForm action={mintAction} node={primaryNode} transport={transport} onMint={refresh} />
              )}
            <KeysInventoryTable
              snapshot={snapshot}
              primaryDisplayName={primaryDisplayName}
              evalNow={evalNow}
              canRevokeRegular={Boolean(stopAction)}
              canRevokeAdmin={Boolean(adminRevokeAction)}
              busy={busy}
              onRevokeRegular={promptRegularKeyRevoke}
              onRevokeAdmin={promptAdminKeyRevoke}
            />
          </>
        )}
      </section>

      {pending && (
        <Confirmation
          action={pending.action}
          inputs={pending.request.inputs}
          node={node}
          accounts={session.accounts}
          stepUp={pending.stepUp}
          close={() => setPending(null)}
          confirm={proof =>
            void executePending(
              pending,
              pending.stepUp
                || (pending.action.when?.(pending.request.inputs) ?? pending.action.risk) === "danger"
                ? proof
                : undefined,
            )
          }
        />
      )}
    </div>
  );
}
