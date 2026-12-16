import { useEffect, useState, type ReactNode } from "react";
import { Confirmation, Dialog, OnceValueRow, StepUpRefused, submit, type CopyOutcome, type Refusal } from "../../ActionForm";
import { askAnchor, askRow } from "../../ask/anchors";
import { en } from "../../english";
import { inputRisk, needsStepUp, type Action, type AdminTransport, type NodeInfo, type Request, type Session } from "../../transport";
import {
  formatEpochUtc,
  groupRemoveRequest,
  groupSetRequest,
  inviteDurations,
  inviteRequest,
  inviteRevokeRequest,
  inviteRoles,
  loadAccounts,
  readFeedbackPage,
  removedUserRequest,
  removeUserRequest,
  resetRequest,
  roleRequest,
  stopKeyRequest,
  stopTargetRequest,
  userLimitsRequest,
  type AccountsSnapshot,
  type RegularKeyEntry,
} from "./accounts";
import { accountsText as text } from "./english";
import { AccountDetail } from "./AccountDetail";
import { parseLinks, personRequest, type LinkEntry } from "../signin/signin";

type Pending = { request: Request; action: Action; handOverUser?: string; verb?: string; details?: ReactNode };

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

export function AccountsPage({ node, session, transport, openJob }: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
}) {
  const [snapshot, setSnapshot] = useState<AccountsSnapshot | undefined | null>(null);
  const [pending, setPending] = useState<Pending>();
  const [required, setRequired] = useState(false);
  const [refused, setRefused] = useState<Refusal>();
  const [once, setOnce] = useState<{ values: Record<string, string>; handOverUser?: string }>();
  const [message, setMessage] = useState("");
  const [problem, setProblem] = useState("");
  const [busy, setBusy] = useState(false);

  const [resetUser, setResetUser] = useState("");
  const [resetChannel, setResetChannel] = useState("");
  const [limitsUser, setLimitsUser] = useState("");
  const [limitsSessions, setLimitsSessions] = useState("");
  const [limitsTokens, setLimitsTokens] = useState("");
  const [groupName, setGroupName] = useState("");
  const [groupMembers, setGroupMembers] = useState<string[]>([]);
  const [groupSessions, setGroupSessions] = useState("");
  const [groupTokens, setGroupTokens] = useState("");
  const [stopUser, setStopUser] = useState("");
  const [stopKind, setStopKind] = useState<"device" | "session">("device");
  const [stopTarget, setStopTarget] = useState("");

  const catalogue = transport.catalogue(node.id);
  const find = (id: string) => catalogue.find(entry => entry.id === id);
  const primaryNode = transport.nodes.find(item => item.id === transport.primary);

  const [links, setLinks] = useState<LinkEntry[]>([]);
  const linksListed = catalogue.some(entry => entry.id === "node.sso.links");
  async function refresh() {
    const next = await loadAccounts(transport, node.id);
    setSnapshot(next);
    if (linksListed) setLinks(parseLinks(await transport.read(node.id, "node.sso.links", {}).catch(() => undefined)) ?? []);
  }

  useEffect(() => {
    let live = true;
    setSnapshot(null);
    loadAccounts(transport, node.id)
      .then(next => { if (live) setSnapshot(next); })
      .catch(() => { if (live) setSnapshot(undefined); });
    if (linksListed) {
      transport.read(node.id, "node.sso.links", {})
        .then(raw => { if (live) setLinks(parseLinks(raw) ?? []); })
        .catch(() => { if (live) setLinks([]); });
    }
    return () => { live = false; };
  }, [transport, node.id]);

  async function execute(item: Pending, proof?: string) {
    const asked = required;
    setPending(undefined);
    setRequired(false);
    setRefused(undefined);
    setBusy(true);
    try {
      const answer = await submit(transport, item.request, proof);
      if (needsStepUp(answer)) {
        // Nothing ran: ask in the same dialog; after a proof, say it was not accepted.
        setRequired(true);
        setRefused(proof === undefined ? undefined : "proof");
        setPending(item);
        return;
      }
      setMessage(answer.summary);
      setProblem("");
      if (answer.once && Object.keys(answer.once).length > 0) {
        setOnce({ values: answer.once, handOverUser: item.handOverUser });
      }
      if (answer.job) openJob(answer.job);
      await refresh();
    } catch (error) {
      if (error instanceof StepUpRefused) {
        // Nothing ran: the same dialog opens again, empty, with the reason.
        setRequired(asked);
        setRefused(error.reason);
        setPending(item);
        return;
      }
      setProblem(text.failed);
    } finally {
      setBusy(false);
    }
  }

  function dispatch(baseAction: Action | undefined, request: Request, custom?: Partial<Action>, handOverUser?: string,
    named?: Pick<Pending, "verb" | "details">) {
    if (!baseAction) return;
    const action: Action = { ...baseAction, ...custom };
    const resolved = inputRisk(action, request.inputs);
    const item: Pending = { request, action, handOverUser, ...named };
    if (resolved === "danger" || resolved === "risky") setPending(item);
    else void execute(item);
  }

  if (snapshot === null) return <p>{text.loading}</p>;
  if (!snapshot) return <p>{text.unreadable}</p>;

  const usernames = snapshot.users.map(u => u.username);
  const groupNames = snapshot.groups.map(g => g.name);
  const openInviteIds = snapshot.invites.map(i => i.id);
  const selectedResetAccount = snapshot.users.find(u => u.username === resetUser);
  const selectedStopAccount = snapshot.users.find(u => u.username === stopUser);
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

  return <div className="admin-accounts">
    <p>{text.primaryNote(primaryNode?.name ?? transport.primary)}</p>
    {session.signedIn && session.role === "admin" && !session.apiKey && <PrimaryFeedback key={session.user} />}
    <p>{text.fleetDefaults(fleetSessions, fleetTokens)}</p>
    {message && <p role="status">{message}</p>}
    {problem && <p role="alert">{problem}</p>}

    <section {...askAnchor("accounts", "node.user.list")} aria-label={text.usersHeading}>
      <h2>{text.usersHeading}</h2>
      {snapshot.users.length === 0 ? <p>{text.noUsers}</p> : <ul>
        {snapshot.users.map(account => {
          const effSess = account.effectiveLimits.sessions === null ? text.unlimited : String(account.effectiveLimits.sessions);
          const effTok = account.effectiveLimits.tokensPerDay === null ? text.unlimited : String(account.effectiveLimits.tokensPerDay);
          const chats = account.channels.map(ch => ch.kind).join(", ") || "none";
          return <li key={account.username}>
            <strong>{account.username}</strong> · {account.role}
            {account.group ? ` · group ${account.group}` : ""}
            {` · limits ${effSess} / ${effTok} · chats ${chats} · last use ${formatEpochUtc(account.lastUse, text.never)}`}
            {account.role === "user" && find("node.user.promote") && <button type="button" disabled={busy}
              {...askRow("accounts", "node.user.promote", account.username)}
              onClick={() => dispatch(find("node.user.promote"), roleRequest(node.id, "node.user.promote", account.username, usernames))}>
              {text.promote}
            </button>}
            {account.role === "admin" && find("node.user.demote") && <button type="button" disabled={busy}
              {...askRow("accounts", "node.user.demote", account.username)}
              onClick={() => {
                const selfDemote = account.username === session.user;
                dispatch(
                  find("node.user.demote"),
                  roleRequest(node.id, "node.user.demote", account.username, usernames),
                  {
                    cuts: selfDemote,
                    effect: targetNode => text.demoteEffect(account.username, targetNode, selfDemote),
                  },
                );
              }}>
              {text.demote}
            </button>}
            <AccountDetail account={account} link={links.find(item => item.username === account.username)} keys={snapshot.keys}
              canUnlock={Boolean(find("node.user.unlock"))} busy={busy}
              unlock={() => dispatch(find("node.user.unlock"), personRequest(node.id, "node.user.unlock", account.username, usernames))} />
            {account.username !== session.user && find("node.user.remove") && <button className="danger-button" type="button" disabled={busy}
              {...askRow("accounts", "node.user.remove", account.username)}
              aria-label={text.deleteNamed(account.username)} data-admin-control="accounts-delete-user"
              onClick={() => dispatch(find("node.user.remove"), removeUserRequest(node.id, account.username, usernames),
                undefined, undefined, { verb: text.deleteNamed(account.username) })}>
              {text.deleteUser}
            </button>}
          </li>;
        })}
      </ul>}
    </section>

    {find("node.user.invite") && <section {...askAnchor("accounts", "node.user.invite")} aria-label={text.inviteHeading}>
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
        <label>{text.inviteRole} <select {...askAnchor("accounts", "node.user.invite.role")} name="role" defaultValue="user">
          {inviteRoles.map(role => <option key={role} value={role}>{role}</option>)}
        </select></label>
        <label>{text.inviteExpires} <select {...askAnchor("accounts", "node.user.invite.expires")} name="expires" defaultValue="24h">
          {inviteDurations.map(dur => <option key={dur} value={dur}>{dur}</option>)}
        </select></label>
        <label>{text.inviteGroup} <select {...askAnchor("accounts", "node.user.invite.group")} name="group" defaultValue="">
          <option value="">{text.inviteNoGroup}</option>
          {groupNames.map(g => <option key={g} value={g}>{g}</option>)}
        </select></label>
        <label>{text.inviteNote} <input {...askAnchor("accounts", "node.user.invite.note")} name="note" type="text" maxLength={200} autoComplete="off" /></label>
        <button disabled={busy}>{text.createInvite}</button>
      </form>
      <h3 {...askAnchor("accounts", "node.user.invites")}>{text.openInvites}</h3>
      {snapshot.invites.length === 0 ? <p>{text.noInvites}</p> : <ul>
        {snapshot.invites.map(inv => <li key={inv.id}>
          {inv.id} · {inv.role}{inv.group ? ` · ${inv.group}` : ""} · expires {formatEpochUtc(inv.expires)}
          {find("node.user.invite-revoke") && <button className="danger-button" type="button" disabled={busy}
            {...askRow("accounts", "node.user.invite-revoke", inv.id)}
            onClick={() => dispatch(find("node.user.invite-revoke"), inviteRevokeRequest(node.id, inv.id, openInviteIds))}>
            {text.revokeInvite}
          </button>}
        </li>)}
      </ul>}
    </section>}

    {find("node.user.reset") && <section {...askAnchor("accounts", "node.user.reset")} aria-label={text.resetHeading}>
      <h2>{text.resetHeading}</h2>
      <form onSubmit={event => {
        event.preventDefault();
        if (!selectedResetAccount) return;
        try {
          const hasChats = selectedResetAccount.channels.length > 0;
          const req = hasChats
            ? resetRequest(node.id, selectedResetAccount, resetChannel, false)
            : resetRequest(node.id, selectedResetAccount, undefined, true);
          dispatch(find("node.user.reset"), req, undefined, hasChats ? undefined : selectedResetAccount.username);
        } catch {
          setProblem(text.failed);
        }
      }}>
        <label>{text.resetAccount} <select {...askAnchor("accounts", "node.user.reset.name")} value={resetUser} required
          onChange={e => { setResetUser(e.target.value); setResetChannel(""); }}>
          <option value="">{text.choose}</option>
          {usernames.map(name => <option key={name} value={name}>{name}</option>)}
        </select></label>
        {selectedResetAccount && (selectedResetAccount.channels.length > 0 ? <label>{text.resetChannel} <select {...askAnchor("accounts", "node.user.reset.channel")}
          value={resetChannel} required onChange={e => setResetChannel(e.target.value)}>
          <option value="">{text.choose}</option>
          {selectedResetAccount.channels.map(ch => <option key={ch.id} value={ch.id}>{ch.kind} ({ch.id.slice(0, 8)})</option>)}
        </select></label> : <p>{text.resetHandOverWarning(selectedResetAccount.username)}</p>)}
        <button disabled={busy || !selectedResetAccount || (selectedResetAccount.channels.length > 0 && !resetChannel)}>
          {selectedResetAccount && selectedResetAccount.channels.length === 0 ? text.issueHandOver : text.sendReset}
        </button>
      </form>
    </section>}

    {find("node.user.limits") && <section {...askAnchor("accounts", "node.user.limits")} aria-label={text.limitsHeading}>
      <h2>{text.limitsHeading}</h2>
      <form onSubmit={event => {
        event.preventDefault();
        try {
          const req = userLimitsRequest(node.id, limitsUser, usernames, limitsSessions, limitsTokens);
          dispatch(find("node.user.limits"), req);
        } catch {
          setProblem(text.failed);
        }
      }}>
        <label>{text.limitsAccount} <select {...askAnchor("accounts", "node.user.limits.name")} value={limitsUser} required onChange={e => setLimitsUser(e.target.value)}>
          <option value="">{text.choose}</option>
          {usernames.map(name => <option key={name} value={name}>{name}</option>)}
        </select></label>
        <label>{text.maxSessions} <input {...askAnchor("accounts", "node.user.limits.sessions")} type="number" min={0} max={64} value={limitsSessions}
          onChange={e => setLimitsSessions(e.target.value)} /></label>
        <label>{text.maxTokens} <input {...askAnchor("accounts", "node.user.limits.tokensPerDay")} type="number" min={0} max={100_000_000} value={limitsTokens}
          onChange={e => setLimitsTokens(e.target.value)} /></label>
        <button disabled={busy || !limitsUser}>{text.saveLimits}</button>
      </form>
    </section>}

    <section {...askAnchor("accounts", "node.group.list")} aria-label={text.groupsHeading}>
      <h2>{text.groupsHeading}</h2>
      {snapshot.groups.length === 0 ? <p>{text.noGroups}</p> : <ul>
        {snapshot.groups.map(grp => <li key={grp.name}>
          <strong>{grp.name}</strong> ({grp.members.join(", ") || "no members"})
          {` · sessions ${grp.sessions ?? text.unlimited} · tokens ${grp.tokensPerDay ?? text.unlimited}`}
          {find("node.group.remove") && <button className="danger-button" type="button" disabled={busy}
            {...askRow("accounts", "node.group.remove", grp.name)}
            onClick={() => dispatch(find("node.group.remove"), groupRemoveRequest(node.id, grp.name, groupNames))}>
            {text.removeGroup}
          </button>}
        </li>)}
      </ul>}
      {find("node.group.set") && <form onSubmit={event => {
        event.preventDefault();
        try {
          const req = groupSetRequest(node.id, groupName.trim(), groupMembers, usernames, groupSessions, groupTokens);
          dispatch(find("node.group.set"), req);
        } catch {
          setProblem(text.failed);
        }
      }}>
        <label>{text.groupName} <input {...askAnchor("accounts", "node.group.set.group")} value={groupName} required onChange={e => setGroupName(e.target.value)} autoComplete="off" /></label>
        <fieldset {...askAnchor("accounts", "node.group.set.members")}><legend>{text.groupMembers}</legend>
          {usernames.map(name => <label key={name}>
            <input data-ask-part="node.group.set.members" type="checkbox" checked={groupMembers.includes(name)} onChange={e => {
              setGroupMembers(prev => e.target.checked ? [...prev, name] : prev.filter(m => m !== name));
            }} />
            {name}
          </label>)}
        </fieldset>
        <label>{text.groupSessions} <input {...askAnchor("accounts", "node.group.set.sessions")} type="number" min={0} max={64} value={groupSessions}
          onChange={e => setGroupSessions(e.target.value)} /></label>
        <label>{text.groupTokens} <input {...askAnchor("accounts", "node.group.set.tokensPerDay")} type="number" min={0} max={100_000_000} value={groupTokens}
          onChange={e => setGroupTokens(e.target.value)} /></label>
        <button {...askAnchor("accounts", "node.group.set")} disabled={busy || !groupName.trim()}>{text.saveGroup}</button>
      </form>}
    </section>

    {find("node.user.stop") && <section {...askAnchor("accounts", "node.user.stop")} aria-label={text.stopHeading}>
      <h2>{text.stopHeading}</h2>
      <form onSubmit={event => {
        event.preventDefault();
        if (!selectedStopAccount) return;
        try {
          const req = stopTargetRequest(node.id, selectedStopAccount, stopKind, stopTarget);
          dispatch(find("node.user.stop"), req, {
            label: text.stopButton,
            effect: targetNode => text.stopTargetEffect(stopKind, selectedStopAccount.username, targetNode),
          });
        } catch {
          setProblem(text.failed);
        }
      }}>
        <label>{text.stopAccount} <select {...askAnchor("accounts", "node.user.stop.name")} value={stopUser} required
          onChange={e => { setStopUser(e.target.value); setStopTarget(""); }}>
          <option value="">{text.choose}</option>
          {usernames.map(name => <option key={name} value={name}>{name}</option>)}
        </select></label>
        <label>{text.stopKind} <select {...askAnchor("accounts", "accounts.stop-kind")} value={stopKind}
          onChange={e => { setStopKind(e.target.value as "device" | "session"); setStopTarget(""); }}>
          <option value="device">{text.stopDevice}</option>
          <option value="session">{text.stopSession}</option>
        </select></label>
        <label>{text.stopTarget} <select {...askAnchor("accounts", "accounts.stop-target")} value={stopTarget} required onChange={e => setStopTarget(e.target.value)}>
          <option value="">{text.choose}</option>
          {selectedStopAccount && (stopKind === "device"
            ? selectedStopAccount.devices.map(dev => <option key={dev} value={dev}>{dev}</option>)
            : selectedStopAccount.sessions.map(s => <option key={s.id} value={s.id}>{s.device} ({s.client} #{s.id})</option>))}
        </select></label>
        <button disabled={busy || !selectedStopAccount || !stopTarget}>{text.stopButton}</button>
      </form>
    </section>}

    <section {...askAnchor("accounts", "accounts.keys")} aria-label={text.keysHeading}>
      <h2>{text.keysHeading}</h2>
      <p>{text.keysNote}</p>
      {snapshot.keysUnavailable ? <p role="alert">{text.keysUnavailable}</p>
        : snapshot.keys.length === 0 ? <p>{text.noKeys}</p>
        : <ul>
          {snapshot.keys.map(entry => <li key={entry.selector}>
            <strong>{entry.username}</strong> · <span>{entry.name}</span> · last use {formatEpochUtc(entry.lastUse, text.never)}
            {find("node.user.stop") && <button className="danger-button" type="button" disabled={busy}
              aria-label={`${text.revokeKey} ${entry.name} (${entry.username})`}
              onClick={() => revokeKey(entry)}>
              {text.revokeKey}
            </button>}
          </li>)}
        </ul>}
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
