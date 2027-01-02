import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { CheckStatus, useCheck } from "../../CheckStatus";
import { Confirmation, Dialog, failure, OnceValueRow, StepUpRefused, submit, type CopyOutcome, type Refusal } from "../../ActionForm";
import { askAnchor, askRow, drawOnReach } from "../../ask/anchors";
import { en } from "../../english";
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
import { clearsField } from "../../../../../shared/policy";
import { AdminRunOutcomeUnknown, inputRisk, needsStepUp, type Action, type AdminTransport, type NodeInfo, type Request, type Session } from "../../transport";
import {
  formatEpochUtc,
  groupRemoveRequest,
  groupDraft,
  groupSetRequest,
  inviteDurations,
  inviteRequest,
  inviteRevokeRequest,
  inviteRoles,
  loadAccounts,
  readFeedbackPage,
  removedUserRequest,
  replacedNames,
  removeUserRequest,
  resetRequest,
  roleRequest,
  stopKeyRequest,
  stopTargetRequest,
  limitsDraft,
  savedLimits,
  setAsideRequest,
  fieldsOfSave,
  openFieldsOf,
  typeLimit,
  unsavedGroupEdits,
  unsavedLimit,
  unsavedLimitEdits,
  userLimitsRequest,
  withoutTicks,
  type AccountEntry,
  type AccountsSnapshot,
  type GroupEdits,
  type LimitEdits,
  type OpenInviteEntry,
  type RegularKeyEntry,
  type OpenField,
} from "./accounts";
import { accountsText as text } from "./english";
import { AccountDetail } from "./AccountDetail";
import { parseLinks, personRequest, type LinkEntry } from "../signin/signin";

// The text of an open invite's row and of a key's row, in the Admin language with dates still in UTC.
export function InviteSummary({ inv }: { inv: OpenInviteEntry }) {
  return <>{inv.id} · {inv.role}{inv.group ? ` · ${inv.group}` : ""} · {text.labelValue(text.expiresLabel, formatEpochUtc(inv.expires))}</>;
}

export function KeySummary({ entry }: { entry: RegularKeyEntry }) {
  return <><strong>{entry.username}</strong> · <span>{entry.name}</span> · {text.labelValue(text.lastUseLabel, formatEpochUtc(entry.lastUse, text.never))}</>;
}

type Pending = { request: Request; action: Action; handOverUser?: string; verb?: string; details?: ReactNode };

export interface AccountsMutationCallbacks {
  wasRequired: boolean;
  selectedUser: string | null;
  submitAction?: typeof submit;
  reloadAccounts?: (transport: AdminTransport, nodeId: string) => Promise<AccountsSnapshot | undefined>;
  onStepUp(item: Pending, refused?: Refusal): void;
  onStepUpRefused(item: Pending, required: boolean, reason: Refusal): void;
  onCommitted(result: {
    summary: string;
    once?: { values: Record<string, string>; handOverUser?: string };
    job?: string;
    clearSelectedUser: boolean;
  }): void;
  onRefreshed(snapshot: AccountsSnapshot, activeSelectedUser: string | null): void;
  onRefreshFailed(): void;
  onActionFailed(error: unknown): void;
}

export async function runAccountsMutation(
  transport: AdminTransport,
  nodeId: string,
  item: Pending,
  proof: string | undefined,
  callbacks: AccountsMutationCallbacks,
): Promise<void> {
  const runSubmit = callbacks.submitAction ?? submit;
  const runReload = callbacks.reloadAccounts ?? loadAccounts;
  let answer: Awaited<ReturnType<typeof submit>>;
  try {
    answer = await runSubmit(transport, item.request, proof);
  } catch (error) {
    if (error instanceof StepUpRefused) {
      callbacks.onStepUpRefused(item, callbacks.wasRequired, error.reason);
      return;
    }
    callbacks.onActionFailed(error);
    return;
  }

  if (needsStepUp(answer)) {
    callbacks.onStepUp(item, proof === undefined ? undefined : "proof");
    return;
  }

  const removedTarget =
    item.request.action === "node.user.remove" ? String(item.request.inputs.name ?? "") : "";
  const clearSelectedUser =
    Boolean(removedTarget) && callbacks.selectedUser === removedTarget;
  const activeSelectedUser = clearSelectedUser ? null : callbacks.selectedUser;
  const once =
    answer.once && Object.keys(answer.once).length > 0
      ? { values: answer.once, handOverUser: item.handOverUser }
      : undefined;

  // Commit the action's summary, one-time secret and job id before refreshing so a
  // failing post-action read can never discard an already-minted invite or reset link.
  callbacks.onCommitted({
    summary: answer.summary,
    once,
    job: answer.job,
    clearSelectedUser,
  });

  try {
    const next = await runReload(transport, nodeId);
    if (!next) {
      callbacks.onRefreshFailed();
      return;
    }
    callbacks.onRefreshed(next, activeSelectedUser);
  } catch {
    callbacks.onRefreshFailed();
  }
}

export type PeopleSortColumn = "name" | "role" | "group" | "lastUse";
export const ACCOUNTS_PAGE_SIZE = 25;
const NO_GROUP_FILTER = "__none__";

function safeQrSrc(svg: string | undefined): string | undefined {
  if (!svg || !svg.startsWith("<svg ") || /<script/i.test(svg)) return undefined;
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

export function AccountsOnceDialog({
  values,
  handOverUser,
  close,
  initialCopyStates,
  copy,
}: {
  values: Record<string, string>;
  handOverUser?: string;
  close(): void;
  initialCopyStates?: Record<string, CopyOutcome>;
  copy?: (text: string) => Promise<boolean>;
}) {
  const qrSrc = safeQrSrc(values.qr);
  const entries: Array<[string, string]> = [];
  if (values.link) entries.push([handOverUser ? text.onceResetLink : text.onceLink, values.link]);
  if (values.code) entries.push([text.onceCode, values.code]);
  return <Dialog title={en.once} close={close}>
    <p>{en.onceHint}</p>
    {handOverUser && <p role="alert">{text.resetHandOverWarning(handOverUser)}</p>}
    {qrSrc && <img src={qrSrc} alt={text.onceQr} width={180} height={180} />}
    {entries.map(([label, value]) => <OnceValueRow
      key={label}
      label={label}
      value={value}
      initialState={initialCopyStates?.[label]}
      copy={copy}
    />)}
    <button type="button" onClick={close}>{en.close}</button>
  </Dialog>;
}

function PrimaryFeedback() {
  const [offset, setOffset] = useState(0);
  const [page, setPage] = useState<Awaited<ReturnType<typeof readFeedbackPage>>>();
  useEffect(() => {
    const token = localStorage.getItem("ragon.account.token");
    if (!token) return;
    const controller = new AbortController();
    setPage(undefined);
    readFeedbackPage(token, offset, controller.signal).then(result => {
      if (!controller.signal.aborted) setPage(result);
    }).catch(() => { if (!controller.signal.aborted) setPage(undefined); });
    return () => controller.abort();
  }, [offset]);
  if (!page) return null;
  return <section aria-label={text.feedback}>
    <h2>{text.feedback}</h2>
    {page.entries.length ? <ul>{page.entries.map(entry =>
      <li key={entry.id}><strong>{entry.username}</strong><p>{entry.text}</p></li>)}</ul> : <p>{text.noFeedback}</p>}
    {offset > 0 && <button onClick={() => setOffset(0)}>{text.newestFeedback}</button>}
    {page.next !== null && <button onClick={() => setOffset(page.next!)}>{text.olderFeedback}</button>}
  </section>;
}

export function AccountsPeopleSection({
  users,
  groupNames,
  selectedUser,
  onSelectPerson,
  pageSize = ACCOUNTS_PAGE_SIZE,
  initialSearch = "",
  initialRoleFilter = "all",
  initialGroupFilter = "",
  initialSort,
  initialPage = 1,
}: {
  users: AccountEntry[];
  groupNames: string[];
  selectedUser: string | null;
  onSelectPerson(username: string | null): void;
  pageSize?: number;
  initialSearch?: string;
  initialRoleFilter?: "all" | "user" | "admin";
  initialGroupFilter?: string;
  initialSort?: SortState<PeopleSortColumn>;
  initialPage?: number;
}) {
  const [search, setSearch] = useState(initialSearch);
  const [roleFilter, setRoleFilter] = useState<"all" | "user" | "admin">(initialRoleFilter);
  const [groupFilter, setGroupFilter] = useState(initialGroupFilter);
  const [sort, setSort] = useState<SortState<PeopleSortColumn> | undefined>(initialSort);
  const [page, setPage] = useState(initialPage);

  if (users.length === 0) {
    return <section {...askAnchor("accounts", "node.user.list")} aria-label={text.usersHeading} data-admin-control="accounts.people">
      <h2>{text.usersHeading}</h2>
      <p>{text.noUsers}</p>
    </section>;
  }

  const needle = search.trim().toLowerCase();
  const filtered = users.filter(account => {
    if (roleFilter !== "all" && account.role !== roleFilter) return false;
    if (groupFilter === NO_GROUP_FILTER && account.group !== null) return false;
    if (groupFilter && groupFilter !== NO_GROUP_FILTER && account.group !== groupFilter) return false;
    if (!needle) return true;
    return (
      account.username.toLowerCase().includes(needle)
      || account.role.toLowerCase().includes(needle)
      || (account.group ?? "").toLowerCase().includes(needle)
    );
  });

  const comparators: Record<PeopleSortColumn, (a: AccountEntry, b: AccountEntry, dir: SortDirection) => number> = {
    name: (a, b, dir) => compareText(a.username, b.username, dir),
    role: (a, b, dir) => compareText(a.role, b.role, dir),
    group: (a, b, dir) => compareText(a.group ?? "", b.group ?? "", dir),
    lastUse: (a, b, dir) => compareNullableNumber(a.lastUse, b.lastUse, dir),
  };

  const sorted = sortRows(filtered, sort, comparators);
  const { pageRows, currentPage, totalPages, startIndex, endIndex } = paginateRows(sorted, page, pageSize);
  const isFiltered = needle !== "" || roleFilter !== "all" || groupFilter !== "";
  const clearFilters = () => {
    setSearch("");
    setRoleFilter("all");
    setGroupFilter("");
    setPage(1);
  };

  const distinctGroups = Array.from(new Set([
    ...groupNames,
    ...users.map(u => u.group).filter((g): g is string => Boolean(g)),
  ]));

  return <section {...askAnchor("accounts", "node.user.list")} aria-label={text.usersHeading} data-admin-control="accounts.people">
    <h2>{text.usersHeading}</h2>
    <TableToolbar
      controlPrefix="accounts-people"
      ariaLabel={text.peopleToolbar}
      filterLabel={text.filterPeople}
      filterPlaceholder={text.filterPeoplePlaceholder}
      search={search}
      onSearch={value => { setSearch(value); setPage(1); }}
      filters={<>
        <label>{text.filterRole}
          <select aria-label={text.filterRole} {...askAnchor("accounts", "accounts.filter-role")} data-admin-control="accounts-people.filter-role" value={roleFilter}
            onChange={event => { setRoleFilter(event.target.value as "all" | "user" | "admin"); setPage(1); }}>
            <option value="all">{text.allRoles}</option>
            <option value="user">{text.roleUser}</option>
            <option value="admin">{text.roleAdmin}</option>
          </select></label>
        <label>{text.filterGroup}
          <select aria-label={text.filterGroup} {...askAnchor("accounts", "accounts.filter-group")} data-admin-control="accounts-people.filter-group" value={groupFilter}
            onChange={event => { setGroupFilter(event.target.value); setPage(1); }}>
            <option value="">{text.allGroups}</option>
            <option value={NO_GROUP_FILTER}>{text.inviteNoGroup}</option>
            {distinctGroups.map(g => <option key={g} value={g}>{g}</option>)}
          </select></label>
      </>}
      isFiltered={isFiltered}
      onClearFilters={clearFilters}
      clearFiltersLabel={text.clearFilters}
      countText={text.showingPeople(startIndex, endIndex, filtered.length, users.length)}
      currentPage={currentPage}
      totalPages={totalPages}
      onPage={setPage}
    />

    {filtered.length === 0 ? <div role="status">
      <p>{text.noMatchingUsers}</p>
      <button type="button" data-admin-control="accounts-people.empty-clear-filters" onClick={clearFilters}>
        {text.clearFilters}
      </button>
    </div> : <table className="admin-people-table" data-admin-control="accounts-people.table">
      <thead><tr>
        <SortHeader column="name" label={text.colName} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="accounts-people" />
        <SortHeader column="role" label={text.colRole} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="accounts-people" />
        <SortHeader column="group" label={text.colGroup} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="accounts-people" />
        <SortHeader column="lastUse" label={text.colLastUse} sort={sort}
          onSort={col => { setSort(prev => nextSort(prev, col)); setPage(1); }} controlPrefix="accounts-people" />
        <th scope="col">{text.colActions}</th>
      </tr></thead>
      <tbody>
        {pageRows.map(account => {
          const isSelected = selectedUser === account.username;
          return <tr key={account.username} data-person={account.username} data-selected={isSelected || undefined}>
            <th scope="row">{account.username}</th>
            <td>{account.role === "admin" ? text.roleAdmin : text.roleUser}</td>
            <td>{account.group ?? text.noGroupCell}</td>
            <td>{formatEpochUtc(account.lastUse, text.never)}</td>
            <td>
              <button
                type="button"
                aria-pressed={isSelected}
                aria-expanded={isSelected}
                aria-label={text.personDetailsAria(account.username)}
                data-admin-control={`accounts-people.select.${account.username}`}
                onClick={() => onSelectPerson(isSelected ? null : account.username)}
              >
                {isSelected ? text.hidePersonDetails : text.viewPersonDetails}
              </button>
            </td>
          </tr>;
        })}
      </tbody>
    </table>}
  </section>;
}

export function AccountsPage({
  node,
  session,
  transport,
  openJob,
  initialSnapshot = null,
  initialSelectedUser = null,
}: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
  initialSnapshot?: AccountsSnapshot | null;
  initialSelectedUser?: string | null;
}) {
  const [snapshot, setSnapshot] = useState<AccountsSnapshot | undefined | null>(initialSnapshot);
  const [selectedUser, setSelectedUser] = useState<string | null>(initialSelectedUser);
  const { check, run } = useCheck<AccountsSnapshot>(initialSnapshot ? "complete" : "pending");
  const [pending, setPending] = useState<Pending>();
  const [required, setRequired] = useState(false);
  const [refused, setRefused] = useState<Refusal>();
  const [once, setOnce] = useState<{ values: Record<string, string>; handOverUser?: string }>();
  const [message, setMessage] = useState("");
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);

  const [resetChannel, setResetChannel] = useState("");
  const [limitEdits, setLimitEdits] = useState<LimitEdits>({ username: initialSelectedUser ?? "" });
  /** What was sent and the list may not show yet: an edit of such a field stays, also one equal to the listed value. */
  const openFields = useRef<readonly OpenField[]>([]);
  const [groupName, setGroupName] = useState("");
  const [groupEdits, setGroupEdits] = useState<GroupEdits>({ ticks: {} });
  /** The list is read before a group is saved; the form waits, so what is sent is what it showed. */
  const [readingGroup, setReadingGroup] = useState(false);
  /** The group the form names now, for an answer that arrives later. */
  const namedGroup = useRef("");
  const [stopKind, setStopKind] = useState<"device" | "session">("device");
  const [stopTarget, setStopTarget] = useState("");

  const catalogue = transport.catalogue(node.id);
  const find = (id: string) => catalogue.find(entry => entry.id === id);
  const primaryNode = transport.nodes.find(item => item.id === transport.primary);

  const [links, setLinks] = useState<LinkEntry[]>([]);
  const linksListed = catalogue.some(entry => entry.id === "node.sso.links");
  function selectPerson(username: string | null) {
    setSelectedUser(username);
    setResetChannel("");
    setStopTarget("");
    setStopKind("device");
    setLimitEdits({ username: username ?? "" });
  }

  /** Drops the edits that equal the list's values, except those of a field still open. */
  function forgetUnchanged(list: AccountsSnapshot) {
    const open = openFields.current;
    const group = namedGroup.current;
    setLimitEdits(prev => {
      const account = list.users.find(u => u.username === prev.username);
      return account ? unsavedLimitEdits(prev, account.username, account.limits, openFieldsOf(open, "node.user.limits", account.username)) : prev;
    });
    setGroupEdits(prev => unsavedGroupEdits(prev, list.groups.find(g => g.name === group), openFieldsOf(open, "node.group.set", group)));
  }

  /** The list shown now, for a read that ends later. */
  const shown = useRef<AccountsSnapshot | undefined>(undefined);
  /** Shows a list read after the answers in `lost` were lost: it says what those saves did. */
  function showRead(next: AccountsSnapshot, lost: readonly OpenField[]) {
    // What was typed for an account goes when its name belongs to another one now.
    const replaced = replacedNames(shown.current, next);
    shown.current = next;
    if (replaced.length) {
      openFields.current = openFields.current.filter(entry => entry.action !== "node.user.limits" || !replaced.includes(String(entry.target)));
      setGroupEdits(prev => withoutTicks(prev, replaced));
      setLimitEdits(prev => (replaced.includes(prev.username) ? { username: "" } : prev));
      setSelectedUser(prev => (prev && replaced.includes(prev) ? null : prev));
    }
    setSnapshot(next);
    if (!lost.length) return;
    openFields.current = openFields.current.filter(entry => !lost.includes(entry));
    forgetUnchanged(next);
  }

  const refresh = useCallback(() => run(async () => {
    const lost = openFields.current.filter(entry => entry.lost);
    const next = await loadAccounts(transport, node.id);
    if (!next) throw new Error(text.unreadable);
    showRead(next, lost);
    if (linksListed) setLinks(parseLinks(await transport.read(node.id, "node.sso.links", {}).catch(() => undefined)) ?? []);
    return next;
  }), [run, transport, node.id]);

  useEffect(() => { void refresh(); }, [refresh]);

  // "Take me to the daily token limit" (spec §18.3 rows 22, 23): a person's limits are in their details, so
  // with nobody open the box opens the person the destination names, else the signed-in administrator, else
  // the first person listed. It only opens the details; nothing is submitted.
  const drawLimits = useRef<(row?: string) => boolean>(() => false);
  useLayoutEffect(() => {
    drawLimits.current = row => {
      const users = snapshot?.users ?? [];
      if (!users.length || (selectedUser && users.some(u => u.username === selectedUser))) return false;
      const named = users.find(u => u.username === row) ?? users.find(u => u.username === session.user) ?? users[0];
      selectPerson(named.username);
      return true;
    };
  });
  useLayoutEffect(() => drawOnReach("accounts", "node.user.limits", (_, row) => drawLimits.current(row)), []);
  const checkStatus = <CheckStatus id="accounts" check={check} retry={refresh} failure={text.unreadable} pending={text.loading} stale />;

  /** A save counts as saved even if the list cannot be read after it, so the next save does not send it again. */
  function acknowledgeLimits(sent: Request["inputs"]) {
    const account = snapshot?.users.find(u => u.username === sent.name);
    if (!account) return;
    const saved = savedLimits(account.limits, sent);
    setSnapshot(prev => prev && {
      ...prev,
      users: prev.users.map(u => (u.username === account.username ? { ...u, limits: savedLimits(u.limits, sent) } : u)),
    });
    const open = openFieldsOf(openFields.current, "node.user.limits", account.username);
    setLimitEdits(prev => unsavedLimitEdits(prev, account.username, saved, open));
  }

  /** `list` is the one the request was built from, where it is newer than the list of this render. */
  async function execute(item: Pending, proof?: string, list = snapshot) {
    const asked = required;
    const currentSelected = selectedUser;
    setPending(undefined);
    setRequired(false);
    setRefused(undefined);
    setBusy(true);
    const { action, inputs } = item.request;
    if (action === "node.user.limits" || action === "node.group.set") openFields.current = [...openFields.current, ...fieldsOfSave(item.request)];
    const groupSave = item.request.action === "node.group.set" ? item.request.inputs : undefined;
    const groupBeforeSave = groupSave && list?.groups.find(g => g.name === groupSave.group);
    try {
      await runAccountsMutation(transport, node.id, item, proof, {
        wasRequired: asked,
        selectedUser: currentSelected,
        onStepUp(nextItem, reason) {
          // Nothing ran: ask in the same dialog; after a proof, say it was not accepted.
          setRequired(true);
          setRefused(reason);
          setPending(nextItem);
        },
        onStepUpRefused(nextItem, prevRequired, reason) {
          // Nothing ran: the same dialog opens again, empty, with the reason.
          setRequired(prevRequired);
          setRefused(reason);
          setPending(nextItem);
        },
        onCommitted({ summary, once: oncePayload, job, clearSelectedUser }) {
          setMessage(summary);
          setProblem("");
          // What the node took is known now, also for an earlier save of the same field.
          const target = inputs.name ?? inputs.group;
          openFields.current = openFields.current.filter(entry => entry.action !== action || entry.target !== target || !(entry.field in inputs));
          if (groupSave) {
            const saved = {
              name: String(groupSave.group),
              members: Array.isArray(groupSave.members) ? groupSave.members : groupBeforeSave?.members ?? [],
              ...savedLimits({
                sessions: groupBeforeSave?.sessions ?? null,
                tokensPerDay: groupBeforeSave?.tokensPerDay ?? null,
              }, groupSave),
            };
            // Use the accepted values even if the following read fails.
            setSnapshot(prev => prev && {
              ...prev,
              groups: groupBeforeSave
                ? prev.groups.map(g => g.name === saved.name ? saved : g)
                : [...prev.groups, saved],
            });
            if (namedGroup.current === saved.name) {
              const open = openFieldsOf(openFields.current, action, saved.name);
              setGroupEdits(prev => unsavedGroupEdits(prev, saved, open));
            }
          }
          if (item.request.action === "node.user.limits") {
            acknowledgeLimits(item.request.inputs);
          }
          if (clearSelectedUser) {
            selectPerson(null);
          }
          if (oncePayload) {
            setOnce(oncePayload);
          }
          if (job) {
            openJob(job);
          }
        },
        onRefreshed(next, activeSelectedUser) {
          showRead(next, openFields.current.filter(entry => entry.lost));
          if (linksListed) {
            transport.read(node.id, "node.sso.links", {})
              .then(raw => setLinks(parseLinks(raw) ?? []))
              .catch(() => setLinks([]));
          }
          if (activeSelectedUser) {
            if (!next.users.some(u => u.username === activeSelectedUser)) selectPerson(null);
          }
        },
        onRefreshFailed() {
          setProblem(text.refreshFailed);
        },
        onActionFailed(error) {
          // A membership refusal can mean the snapshot went stale. Re-read before retrying,
          // as for a save whose outcome the node did not confirm.
          if (error instanceof AdminRunOutcomeUnknown || typeof groupSave?.expectedMembers === "string") {
            openFields.current = openFields.current.map(entry => (entry.save === inputs ? { ...entry, lost: true } : entry));
          }
          setProblem(failure(error));
        },
      });
    } finally {
      // Still open and not lost: the node wrote nothing, so a field put back to its listed value is no edit.
      if (openFields.current.some(entry => entry.save === inputs && !entry.lost)) {
        openFields.current = openFields.current.filter(entry => entry.save !== inputs);
        if (list) forgetUnchanged(list);
      }
      setBusy(false);
    }
  }

  function dispatch(baseAction: Action | undefined, request: Request, custom?: Partial<Action>, handOverUser?: string,
    named?: Pick<Pending, "verb" | "details">, list = snapshot) {
    if (!baseAction) return;
    const action: Action = { ...baseAction, ...custom };
    const resolved = inputRisk(action, request.inputs);
    const item: Pending = { request, action, handOverUser, ...named };
    const clears = Object.entries(request.inputs).some(([key, value]) => clearsField(action.id, key, value));
    if (resolved === "danger" || resolved === "risky" || clears) setPending(item);
    else void execute(item, undefined, list);
  }

  if (!snapshot) return checkStatus;

  const usernames = snapshot.users.map(u => u.username);
  const groupNames = snapshot.groups.map(g => g.name);
  const savedGroup = snapshot.groups.find(g => g.name === groupName.trim());
  const group = groupDraft(savedGroup, groupEdits, usernames);
  function changeGroupLimit(field: "sessions" | "tokensPerDay", raw: string) {
    const key = field === "sessions" ? "sessions" : "tokens";
    const value = openFieldsOf(openFields.current, "node.group.set", groupName.trim()).includes(field)
      ? raw
      : unsavedLimit(raw, savedGroup?.[field] ?? null);
    setGroupEdits(prev => ({ ...prev, [key]: value }));
  }
  async function saveGroup() {
    const name = groupName.trim();
    let list = snapshot!;
    let edits = groupEdits;
    // A save replaces the whole member list. After a lost one the list shown may be older than what the node has,
    // so the ticks go on top of a list read now; without it nothing is sent.
    if (Object.keys(edits.ticks).length && openFieldsOf(openFields.current, "node.group.set", name).includes("members")) {
      const lost = openFields.current.filter(entry => entry.lost);
      setBusy(true);
      setReadingGroup(true);
      const next = await loadAccounts(transport, node.id).catch(() => null);
      setReadingGroup(false);
      setBusy(false);
      if (!next) {
        setProblem(text.unreadable);
        return;
      }
      edits = withoutTicks(edits, replacedNames(list, next));
      showRead(next, lost);
      list = next;
      edits = unsavedGroupEdits(edits, next.groups.find(g => g.name === name));
    }
    try {
      const req = groupSetRequest(node.id, name, list.groups.find(g => g.name === name), edits, list.users,
        openFieldsOf(openFields.current, "node.group.set", name));
      dispatch(find("node.group.set"), req, undefined, undefined, undefined, list);
    } catch {
      setProblem(text.failed);
    }
  }
  const openInviteIds = snapshot.invites.map(i => i.id);
  const selectedAccount = selectedUser ? snapshot.users.find(u => u.username === selectedUser) : undefined;
  const fleetSessions = snapshot.fleetLimits.sessions === null ? text.unlimited : String(snapshot.fleetLimits.sessions);
  const fleetTokens = snapshot.fleetLimits.tokensPerDay === null ? text.unlimited : String(snapshot.fleetLimits.tokensPerDay);

  function revokeKey(entry: RegularKeyEntry) {
    const base = find("node.user.stop");
    if (!base) return;
    try {
      const req = stopKeyRequest(node.id, entry, snapshot!.keys);
      dispatch(base, req, {
        label: text.revokeKey,
        effect: targetNode => text.revokeKeyEffect(entry.name, entry.username, targetNode),
      });
    } catch {
      setProblem(text.failed);
    }
  }

  const personKeys = selectedAccount
    ? snapshot.keys.filter(entry => entry.username === selectedAccount.username)
    : [];

  return <div className="admin-accounts">
    {checkStatus}
    <p>{text.primaryNote(primaryNode?.name ?? transport.primary)}</p>
    {session.signedIn && session.role === "admin" && !session.apiKey && <PrimaryFeedback key={session.user} />}
    <p>{text.fleetDefaults(fleetSessions, fleetTokens)}</p>
    {snapshot.keysUnavailable && <p role="alert">{text.keysUnavailable}</p>}
    {message && <p role="status">{message}</p>}
    {problem && <p role="alert">{problem}</p>}

    {find("node.user.invite") && <section {...askAnchor("accounts", "node.user.invite")} aria-label={text.inviteHeading} data-admin-control="accounts.invite">
      <h2>{text.inviteHeading}</h2>
      <form onSubmit={event => {
        event.preventDefault();
        const data = new FormData(event.currentTarget);
        try {
          const req = inviteRequest(
            node.id,
            String(data.get("role") ?? "user"),
            String(data.get("expires") ?? "24h"),
            groupNames,
            String(data.get("group") ?? "") || undefined,
            String(data.get("note") ?? "") || undefined,
          );
          dispatch(find("node.user.invite"), req);
        } catch {
          setProblem(text.failed);
        }
      }}>
        <label>{text.inviteRole} <select {...askAnchor("accounts", "node.user.invite.role")} name="role" defaultValue="user"
          aria-describedby="accounts-invite-role-help" data-admin-control="accounts.invite-role">
          {inviteRoles.map(role => <option key={role} value={role}>{role}</option>)}
        </select></label>
        <p id="accounts-invite-role-help" data-admin-control="accounts.role-help">{text.rolesExplanation}</p>
        <label>{text.inviteExpires} <select {...askAnchor("accounts", "node.user.invite.expires")} name="expires" defaultValue="24h" data-admin-control="accounts.invite-expires">
          {inviteDurations.map(dur => <option key={dur} value={dur}>{dur}</option>)}
        </select></label>
        <label>{text.inviteGroup} <select {...askAnchor("accounts", "node.user.invite.group")} name="group" defaultValue="" data-admin-control="accounts.invite-group">
          <option value="">{text.inviteNoGroup}</option>
          {groupNames.map(g => <option key={g} value={g}>{g}</option>)}
        </select></label>
        <label>{text.inviteNote} <input {...askAnchor("accounts", "node.user.invite.note")} name="note" type="text" maxLength={200} autoComplete="off"
          data-admin-control="accounts.invite-note" /></label>
        <button disabled={busy} data-admin-control="accounts.create-invite">{text.createInvite}</button>
      </form>
    </section>}

    <AccountsPeopleSection
      users={snapshot.users}
      groupNames={groupNames}
      selectedUser={selectedAccount?.username ?? null}
      onSelectPerson={selectPerson}
    />

    {selectedAccount && (() => {
      const effSess = selectedAccount.effectiveLimits.sessions === null
        ? text.unlimited
        : String(selectedAccount.effectiveLimits.sessions);
      const effTok = selectedAccount.effectiveLimits.tokensPerDay === null
        ? text.unlimited
        : String(selectedAccount.effectiveLimits.tokensPerDay);
      const limits = limitsDraft(selectedAccount.limits, limitEdits);
      const changeLimit = (limit: keyof typeof selectedAccount.limits, raw: string) => {
        const open = openFieldsOf(openFields.current, "node.user.limits", selectedAccount.username);
        setLimitEdits(prev => typeLimit(prev, limit, raw, selectedAccount.limits, open));
      };
      const chats = selectedAccount.channels.map(ch => ch.kind).join(", ") || text.noneValue;
      const hasDevicesOrSessions = selectedAccount.devices.length > 0 || selectedAccount.sessions.length > 0;
      const targetOptions = stopKind === "device"
        ? selectedAccount.devices.map(dev => ({ value: dev, label: dev }))
        : selectedAccount.sessions.map(s => ({
          value: s.id,
          label: text.sessionOptionLabel(s.device, s.client, s.id),
        }));

      return <section
        className="admin-node-card admin-person-detail"
        aria-label={text.personDetailHeading(selectedAccount.username)}
        data-admin-control="accounts.person-detail"
      >
        <header className="admin-fleet-actions">
          <h3>{text.personDetailHeading(selectedAccount.username)}</h3>
          <button
            type="button"
            data-admin-control="accounts.person-close"
            onClick={() => selectPerson(null)}
          >
            {text.closePersonDetails}
          </button>
        </header>

        <dl>
          <dt>{text.colRole}</dt>
          <dd>{selectedAccount.role === "admin" ? text.roleAdmin : text.roleUser}</dd>
          <dt>{text.colGroup}</dt>
          <dd>{selectedAccount.group ?? text.noGroupCell}</dd>
          <dt>{text.effectiveLimitsLabel}</dt>
          <dd>{text.effectiveLimitsValue(effSess, effTok)}</dd>
          <dt>{text.boundChatsLabel}</dt>
          <dd>{chats}</dd>
          <dt>{text.colLastUse}</dt>
          <dd>{formatEpochUtc(selectedAccount.lastUse, text.never)}</dd>
        </dl>

        <AccountDetail
          account={selectedAccount}
          link={links.find(item => item.username === selectedAccount.username)}
          keys={snapshot.keys}
          canUnlock={Boolean(find("node.user.unlock"))}
          busy={busy}
          unlock={() => dispatch(find("node.user.unlock"), personRequest(node.id, "node.user.unlock", selectedAccount.username, usernames))}
        />

        {find("node.user.limits") && <section {...askAnchor("accounts", "node.user.limits")} aria-label={text.limitsHeading} data-admin-control="accounts.person-limits">
          <h4>{text.limitsHeading}</h4>
          <form onSubmit={event => {
            event.preventDefault();
            try {
              const resend = openFieldsOf(openFields.current, "node.user.limits", selectedAccount.username)
                .filter(field => limitEdits[field as keyof typeof limits] !== undefined);
              const req = userLimitsRequest(node.id, selectedAccount.username, usernames, selectedAccount.limits, limits.sessions, limits.tokensPerDay, resend, selectedAccount.userId);
              dispatch(find("node.user.limits"), req);
            } catch {
              setProblem(text.failed);
            }
          }}>
            <label>{text.maxSessions} <input {...askAnchor("accounts", "node.user.limits.sessions")} type="number" min={0} max={64} value={limits.sessions}
              data-admin-control="accounts.person-max-sessions"
              onChange={e => changeLimit("sessions", e.target.value)} /></label>
            <label>{text.maxTokens} <input {...askAnchor("accounts", "node.user.limits.tokensPerDay")} type="number" min={0} max={100_000_000} value={limits.tokensPerDay}
              data-admin-control="accounts.person-max-tokens"
              onChange={e => changeLimit("tokensPerDay", e.target.value)} /></label>
            <button disabled={busy} data-admin-control="accounts.person-save-limits">{text.saveLimits}</button>
          </form>
        </section>}

        {find("node.user.stop") && <section {...askAnchor("accounts", "node.user.stop")} aria-label={text.stopHeading} data-admin-control="accounts.person-devices">
          <h4>{text.stopHeading}</h4>
          {!hasDevicesOrSessions ? <p>{text.noDevicesOrSessions}</p> : <>
            {selectedAccount.devices.length > 0 && <p>{text.devicesSummary(selectedAccount.devices.join(", "))}</p>}
            {selectedAccount.sessions.length > 0 && <p>{text.sessionsSummary(selectedAccount.sessions.length)}</p>}
            <form onSubmit={event => {
              event.preventDefault();
              try {
                const req = stopTargetRequest(node.id, selectedAccount, stopKind, stopTarget);
                dispatch(find("node.user.stop"), req, {
                  label: text.stopButton,
                  effect: targetNode => text.stopTargetEffect(stopKind, selectedAccount.username, targetNode),
                });
              } catch {
                setProblem(text.failed);
              }
            }}>
              <label>{text.stopKind} <select {...askAnchor("accounts", "accounts.stop-kind")} value={stopKind}
                data-admin-control="accounts.person-stop-kind"
                onChange={e => { setStopKind(e.target.value as "device" | "session"); setStopTarget(""); }}>
                <option value="device">{text.stopDevice}</option>
                <option value="session">{text.stopSession}</option>
              </select></label>
              <label>{text.stopTarget} <select {...askAnchor("accounts", "accounts.stop-target")} value={stopTarget} required
                data-admin-control="accounts.person-stop-target"
                onChange={e => setStopTarget(e.target.value)}>
                <option value="">{text.choose}</option>
                {targetOptions.map(opt => <option key={opt.value} value={opt.value}>{opt.label}</option>)}
              </select></label>
              <button disabled={busy || !stopTarget} data-admin-control="accounts.person-stop-submit">{text.stopButton}</button>
            </form>
          </>}
        </section>}

        <section {...askAnchor("accounts", "accounts.keys")} aria-label={text.keysHeading} data-admin-control="accounts.person-keys">
          <h4>{text.keysHeading}</h4>
          <p>{text.keysNote}</p>
          {snapshot.keysUnavailable ? <p role="alert">{text.keysUnavailable}</p>
            : personKeys.length === 0 ? <p>{text.noKeys}</p>
            : <table className="admin-person-keys-table" data-admin-control="accounts.person-keys-table">
              <thead><tr>
                <th scope="col">{text.colName}</th>
                <th scope="col">{text.colLastUse}</th>
                <th scope="col">{text.colActions}</th>
              </tr></thead>
              <tbody>
                {personKeys.map((entry, index) => <tr key={entry.selector}>
                  <th scope="row">{entry.name}</th>
                  <td>{formatEpochUtc(entry.lastUse, text.never)}</td>
                  <td>
                    {find("node.user.stop") && <button className="danger-button" type="button" disabled={busy}
                      aria-label={text.revokeKeyAria(entry.name, entry.username)}
                      data-admin-control={`accounts.person-revoke-key.${index}`}
                      onClick={() => revokeKey(entry)}>
                      {text.revokeKey}
                    </button>}
                  </td>
                </tr>)}
              </tbody>
            </table>}
        </section>

        {find("node.user.reset") && <section {...askAnchor("accounts", "node.user.reset")} aria-label={text.resetHeading} data-admin-control="accounts.person-reset">
          <h4>{text.resetHeading}</h4>
          <form onSubmit={event => {
            event.preventDefault();
            try {
              const hasChats = selectedAccount.channels.length > 0;
              const req = hasChats
                ? resetRequest(node.id, selectedAccount, resetChannel, false)
                : resetRequest(node.id, selectedAccount, undefined, true);
              dispatch(find("node.user.reset"), req, undefined, hasChats ? undefined : selectedAccount.username);
            } catch {
              setProblem(text.failed);
            }
          }}>
            {selectedAccount.channels.length > 0 ? <label>{text.resetChannel} <select {...askAnchor("accounts", "node.user.reset.channel")}
              value={resetChannel} required data-admin-control="accounts.person-reset-channel"
              onChange={e => setResetChannel(e.target.value)}>
              <option value="">{text.choose}</option>
              {selectedAccount.channels.map(ch => <option key={ch.id} value={ch.id}>{ch.kind} ({ch.id.slice(0, 8)})</option>)}
            </select></label> : <p>{text.resetHandOverWarning(selectedAccount.username)}</p>}
            <button disabled={busy || (selectedAccount.channels.length > 0 && !resetChannel)}
              data-admin-control="accounts.person-reset-submit">
              {selectedAccount.channels.length === 0 ? text.issueHandOver : text.sendReset}
            </button>
          </form>
        </section>}

        {(find("node.user.promote") || find("node.user.demote") || (selectedAccount.username !== session.user && find("node.user.remove"))) && (
          <section aria-label={text.roleSectionHeading} data-admin-control="accounts.person-role">
            <h4>{text.roleSectionHeading}</h4>
            <p>{text.rolesExplanation}</p>
            <div className="admin-fleet-actions">
              {selectedAccount.role === "user" && find("node.user.promote") && <button {...askRow("accounts", "node.user.promote", selectedAccount.username)} type="button" disabled={busy}
                data-admin-control="accounts.person-promote"
                onClick={() => dispatch(find("node.user.promote"), roleRequest(node.id, "node.user.promote", selectedAccount.username, usernames))}>
                {text.promote}
              </button>}
              {selectedAccount.role === "admin" && find("node.user.demote") && <button {...askRow("accounts", "node.user.demote", selectedAccount.username)} type="button" disabled={busy}
                data-admin-control="accounts.person-demote"
                onClick={() => {
                  const selfDemote = selectedAccount.username === session.user;
                  dispatch(
                    find("node.user.demote"),
                    roleRequest(node.id, "node.user.demote", selectedAccount.username, usernames),
                    {
                      cuts: selfDemote,
                      effect: targetNode => text.demoteEffect(selectedAccount.username, targetNode, selfDemote),
                    },
                  );
                }}>
                {text.demote}
              </button>}
              {selectedAccount.username !== session.user && find("node.user.remove") && <button {...askRow("accounts", "node.user.remove", selectedAccount.username)} className="danger-button" type="button" disabled={busy}
                aria-label={text.deleteNamed(selectedAccount.username)} data-admin-control="accounts-delete-user"
                onClick={() => dispatch(find("node.user.remove"), removeUserRequest(node.id, selectedAccount.username, usernames),
                  undefined, undefined, { verb: text.deleteNamed(selectedAccount.username) })}>
                {text.deleteUser}
              </button>}
            </div>
          </section>
        )}
      </section>;
    })()}

    <section aria-label={text.openInvites} data-admin-control="accounts.invitations">
      <h2 {...askAnchor("accounts", "node.user.invites")}>{text.openInvites}</h2>
      {snapshot.invites.length === 0 ? <p>{text.noInvites}</p> : <table className="admin-invites-table">
        <thead><tr>
          <th scope="col">{text.colInvite}</th>
          <th scope="col">{text.colRole}</th>
          <th scope="col">{text.colGroup}</th>
          <th scope="col">{text.colExpires}</th>
          <th scope="col">{text.colActions}</th>
        </tr></thead>
        <tbody>
          {snapshot.invites.map(inv => <tr key={inv.id}>
            <th scope="row">{inv.id}</th>
            <td>{inv.role}</td>
            <td>{inv.group ?? text.noGroupCell}</td>
            <td>{formatEpochUtc(inv.expires)}</td>
            <td>
              {find("node.user.invite-revoke") && <button {...askRow("accounts", "node.user.invite-revoke", inv.id)} className="danger-button" type="button" disabled={busy}
                aria-label={text.revokeInviteAria(inv.id)}
                data-admin-control={`accounts.revoke-invite.${inv.id}`}
                onClick={() => dispatch(find("node.user.invite-revoke"), inviteRevokeRequest(node.id, inv.id, openInviteIds))}>
                {text.revokeInvite}
              </button>}
            </td>
          </tr>)}
        </tbody>
      </table>}
    </section>

    <section {...askAnchor("accounts", "node.group.list")} aria-label={text.groupsHeading} data-admin-control="accounts.groups">
      <h2>{text.groupsHeading}</h2>
      <p>{text.groupsNote}</p>
      {snapshot.groups.length === 0 ? <p>{text.noGroups}</p> : <table className="admin-groups-table">
        <thead><tr>
          <th scope="col">{text.colName}</th>
          <th scope="col">{text.colMembers}</th>
          <th scope="col">{text.colLimits}</th>
          <th scope="col">{text.colActions}</th>
        </tr></thead>
        <tbody>
          {snapshot.groups.map(grp => <tr key={grp.name}>
            <th scope="row">{grp.name}</th>
            <td>{grp.members.join(", ") || text.noMembers}</td>
            <td>{text.groupLimitsSummary(
              String(grp.sessions ?? text.unlimited),
              String(grp.tokensPerDay ?? text.unlimited),
            )}</td>
            <td>
              {find("node.group.remove") && <button {...askRow("accounts", "node.group.remove", grp.name)} className="danger-button" type="button" disabled={busy}
                aria-label={text.removeGroupAria(grp.name)}
                data-admin-control={`accounts.remove-group.${grp.name}`}
                onClick={() => dispatch(find("node.group.remove"), groupRemoveRequest(node.id, grp.name, groupNames))}>
                {text.removeGroup}
              </button>}
            </td>
          </tr>)}
        </tbody>
      </table>}
      {snapshot.setAside.length > 0 && <div data-admin-control="accounts.set-aside">
        <h3>{text.setAsideHeading}</h3>
        <p>{text.setAsideNote}</p>
        <table className="admin-groups-table">
          <thead><tr>
            <th scope="col">{text.colName}</th>
            <th scope="col">{text.colGroup}</th>
            <th scope="col">{text.colLimits}</th>
            <th scope="col">{text.colActions}</th>
          </tr></thead>
          <tbody>
            {snapshot.setAside.map(entry => <tr key={entry.name}>
              <th scope="row">{entry.name}</th>
              <td>{entry.group ?? text.noGroupCell}</td>
              <td>{text.groupLimitsSummary(String(entry.sessions ?? text.unlimited), String(entry.tokensPerDay ?? text.unlimited))}</td>
              <td>{!entry.userId ? text.setAsideNobody : find("node.user.limits") && <>
                <button type="button" disabled={busy} data-admin-control={`accounts.set-aside-give.${entry.name}`}
                  onClick={() => dispatch(find("node.user.limits"), setAsideRequest(node.id, entry, "give"), { risk: "risky" })}>
                  {text.setAsideGive(entry.name)}
                </button>
                <button type="button" className="danger-button" disabled={busy} data-admin-control={`accounts.set-aside-drop.${entry.name}`}
                  onClick={() => dispatch(find("node.user.limits"), setAsideRequest(node.id, entry, "drop"), { risk: "risky" })}>
                  {text.setAsideDrop(entry.name)}
                </button>
              </>}</td>
            </tr>)}
          </tbody>
        </table>
      </div>}
      {find("node.group.set") && <form onSubmit={event => {
        event.preventDefault();
        void saveGroup();
      }}>
        <label>{text.groupName} <input {...askAnchor("accounts", "node.group.set.group")} value={groupName} required disabled={readingGroup} onChange={e => {
          const next = e.target.value;
          // Edits belong to the saved group they were made on; another one shows as it was saved.
          if (snapshot.groups.find(g => g.name === next.trim()) !== savedGroup) setGroupEdits({ ticks: {} });
          setGroupName(next);
          namedGroup.current = next.trim();
        }} autoComplete="off" /></label>
        <fieldset {...askAnchor("accounts", "node.group.set.members")}><legend>{text.groupMembers}</legend>
          {usernames.map(name => <label key={name}>
            <input data-ask-part="node.group.set.members" type="checkbox" checked={group.members.includes(name)} disabled={readingGroup} onChange={e => {
              const { checked } = e.target;
              const keep = openFieldsOf(openFields.current, "node.group.set", groupName.trim()).includes("members")
                || checked !== (savedGroup?.members.includes(name) ?? false);
              setGroupEdits(prev => {
                const ticks = { ...prev.ticks, [name]: checked };
                if (!keep) delete ticks[name];
                return { ...prev, ticks };
              });
            }} />
            {name}
          </label>)}
        </fieldset>
        <label>{text.groupSessions} <input {...askAnchor("accounts", "node.group.set.sessions")} type="number" min={0} max={64} value={group.sessions} disabled={readingGroup}
          onChange={e => changeGroupLimit("sessions", e.target.value)} /></label>
        <label>{text.groupTokens} <input {...askAnchor("accounts", "node.group.set.tokensPerDay")} type="number" min={0} max={100_000_000} value={group.tokens} disabled={readingGroup}
          onChange={e => changeGroupLimit("tokensPerDay", e.target.value)} /></label>
        <button {...askAnchor("accounts", "node.group.set")} disabled={busy || !groupName.trim()}>{text.saveGroup}</button>
      </form>}
    </section>

    <section {...askAnchor("accounts", "accounts.removed")} aria-label={text.removedHeading} data-admin-control="accounts-removed">
      <h2>{text.removedHeading}</h2>
      {snapshot.removed.length === 0 ? <p>{text.noRemoved}</p> : <>
        <ul>
          {snapshot.removed.map(entry => <li key={entry.selector}>
            <strong>{entry.name}</strong> · {text.keptUntil(formatEpochUtc(entry.keptUntil))}
            {find("node.user.restore") && <button type="button" disabled={busy}
              {...askRow("accounts", "node.user.restore", entry.selector)}
              aria-label={text.restoreNamed(entry.name)} data-admin-control="accounts-restore"
              onClick={() => dispatch(find("node.user.restore"), removedUserRequest(node.id, "node.user.restore", entry.selector, snapshot.removed), {
                label: text.restoreUser,
                effect: targetNode => text.restoreEffect(entry.name, targetNode),
              }, undefined, { verb: text.restoreNamed(entry.name) })}>
              {text.restoreUser}
            </button>}
          </li>)}
        </ul>
        {find("node.user.purge") && <section aria-labelledby="accounts-purge-heading" data-admin-control="accounts-purge">
          <h3 id="accounts-purge-heading">{text.purgeHeading}</h3>
          <p>{text.purgeNote}</p>
          <ul>
            {snapshot.removed.map(entry => <li key={entry.selector}>
              <button className="danger-button" type="button" disabled={busy}
                {...askRow("accounts", "node.user.purge", entry.selector)}
                onClick={() => dispatch(find("node.user.purge"), removedUserRequest(node.id, "node.user.purge", entry.selector, snapshot.removed), {
                  label: text.purgeUser,
                  effect: targetNode => text.purgeEffect(entry.name, targetNode),
                }, undefined, {
                  verb: text.purgeNamed(entry.name),
                  details: <>
                    <p>{text.purgeDeadline(entry.name, formatEpochUtc(entry.keptUntil))}</p>
                    <p>{text.purgeLoss}</p>
                  </>,
                })}>
                {text.purgeNamed(entry.name)}
              </button>
            </li>)}
          </ul>
        </section>}
      </>}
    </section>

    {pending && <Confirmation action={pending.action} inputs={pending.request.inputs} node={node}
      accounts={session.accounts} stepUp={required} refused={refused} verb={pending.verb} details={pending.details}
      close={() => { setPending(undefined); setRequired(false); setRefused(undefined); }}
      confirm={proof => void execute(pending, proof === "" ? undefined : proof)} />}
    {once && <AccountsOnceDialog values={once.values} handOverUser={once.handOverUser} close={() => setOnce(undefined)} />}
  </div>;
}
