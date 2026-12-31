import { useEffect, useState } from "react";
import { askAnchor } from "../../ask/anchors";
import { openWebLink } from "../../../bridge";
import { copyText } from "../../../clipboard";
import { ActionForm } from "../../ActionForm";
import { en } from "../../english";
import type { AdminTransport, NodeInfo, Session } from "../../transport";
import { forgeText as text } from "./english";
import {
  fixed,
  formatBytes,
  formatEpochUtc,
  loadForge,
  type ForgeBackupState,
  type ForgeMirrorState,
  type ForgeSnapshot,
  type ForgeStatus,
  type ForgeStorage,
} from "./forge";

function statusLine(status: ForgeStatus | null): string {
  if (!status) return text.unavailable;
  if (!status.enabled && status.role === null && !status.running) return text.notSetUp;
  if (status.enabled) return status.running ? text.onRunning : text.onStopped;
  return status.running ? text.offRunning : text.offStopped;
}

function roleLine(status: ForgeStatus | null): string {
  if (!status) return text.unavailable;
  if (status.role === "record") return text.roleRecord;
  if (status.role === "mirror") return text.roleMirror(status.recordName);
  return text.roleUnset;
}

function mirrorLine(mirror: ForgeMirrorState): string {
  if (!mirror.enabled) return text.mirrorOff;
  const base = mirror.at === null ? text.mirrorNever : mirror.ok ? text.mirrorOk : text.mirrorProblems;
  const when = formatEpochUtc(mirror.at);
  const parts = [base];
  if (when) parts.push(when);
  if (mirror.heldCount > 0) parts.push(text.mirrorHeld(mirror.heldCount));
  return parts.join(" · ");
}

function backupErrorText(code: ForgeBackupState["errorCode"]): string {
  if (code === "dump_failed") return text.backupDumpFailed;
  if (code === "incomplete_copies") return text.backupIncompleteCopies;
  if (code === "failed") return text.backupGenericFailure;
  return "";
}

function BackupSection({ backup }: { backup: ForgeBackupState | null }) {
  if (!backup) return <p>{text.unavailable}</p>;
  const warning = backup.destinationWarning && text.backupDestinationWarnings[backup.destinationWarning];
  if (!backup.recorded) {
    return <>
      <p>{backup.latestHeld ? text.backupHeld(backup.latestHeld) : text.backupNever}</p>
      {warning && <p role="status">{warning}</p>}
    </>;
  }
  const outcome = backup.ok === true ? text.backupOk : text.backupFailed;
  const when = formatEpochUtc(backup.at);
  const setPart = backup.set ? ` · ${backup.set}` : "";
  const timePart = when ? ` (${when})` : "";
  const sentPart = backup.savedToFolder
    ? text.backupSavedToFolder
    : backup.sentTo.length > 0 ? text.backupSentTo(backup.sentTo.join(", ")) : text.backupNoDestination;
  const problem = backupErrorText(backup.errorCode);
  return <>
    <p>{outcome}{setPart}{timePart} · {sentPart}</p>
    {problem && <p role="status">{problem}</p>}
    {warning && <p role="status">{warning}</p>}
  </>;
}

/** The forge address folded away under the link, with its own Copy and an announced result. */
export function ForgeAddress({ url, copy = copyText }: { url: string; copy?(value: string): Promise<boolean> }) {
  const [copied, setCopied] = useState<boolean>();
  return <details className="admin-forge-address">
    <summary>{text.forgeAddress}</summary>
    <code>{url}</code>{" "}
    <button type="button" data-admin-control="forge-copy-address" onClick={() => void copy(url).then(setCopied, () => setCopied(false))}>{text.copyAddress}</button>
    <p role="status">{copied === undefined ? "" : copied ? text.addressCopied : text.copyFailed}</p>
  </details>;
}

export function ForgeCardView({ node, status, storage, onOpenLink }: {
  node: string;
  status: ForgeStatus | null;
  storage: ForgeStorage | null;
  onOpenLink?(url: string): void;
}) {
  const backup = storage?.backup ?? status?.backup ?? null;
  const link = status?.link ?? { url: null, refusal: "unavailable" as const };
  return <section className="admin-forge" aria-label={text.title}>
    <h2>{text.status}</h2>
    <dl>
      <dt>{text.status}</dt><dd {...askAnchor("forge", "fact.forge.service-state")}>{statusLine(status)}</dd>
      <dt>{text.role}</dt><dd {...askAnchor("forge", "fact.forge.role")}>{roleLine(status)}</dd>
      <dt>{text.repositories}</dt>
      <dd>
        {!status
          ? text.unavailable
          : !status.repositoriesReadable
            // A list that was not read is "None" only where no Forge was ever set up.
            ? !status.running && status.role === null && !(storage && storage.usage.repositories > 0)
              ? text.repositoriesNone
              : text.repositoriesUnreadable
              : status.repositories.length === 0
                ? text.repositoriesNone
                : status.repositories
                    .map(repo => {
                      const tags = [repo.private ? text.repositoryPrivate : text.repositoryShared];
                      if (repo.archived) tags.push(text.repositoryArchived);
                      if (repo.mirror) tags.push(text.repositoryMirror);
                      return text.repositoryTags(repo.name, tags.join(", "));
                    })
                    .join("; ")}
      </dd>
      {status?.role === "record" && status.githubMirror && <>
        <dt>{text.mirrors}</dt><dd>{mirrorLine(status.githubMirror)}</dd>
      </>}
    </dl>
    {status?.frozen && <p role="status">{text.frozen}</p>}
    <p>{text.repositoryNote}</p>

    <h3>{text.adminPages}</h3>
    {link.url ? <>
      <p><a href={link.url} target="_blank" rel="noopener noreferrer" data-admin-control="forge-open-admin" onClick={event => {
        if (!onOpenLink) return;
        event.preventDefault();
        onOpenLink(link.url!);
      }}>{text.openForge(node)} <span className="admin-help">{text.newTab}</span></a></p>
      <ForgeAddress key={link.url} url={link.url} />
    </> : <p role="status">{link.refusal === "unauthorized" ? text.linkUnauthorized : text.linkUnavailable}</p>}

    <h3>{text.storage}</h3>
    {storage ? <>
      <dl>
        <dt>{text.storageTotal}</dt>
        <dd>{formatBytes(storage.usage.total)} ({text.storageBudget(fixed(storage.budgetGb, 0))})</dd>
        <dt>{text.storageRepositories}</dt><dd>{formatBytes(storage.usage.repositories)}</dd>
        <dt>{text.storageLogs}</dt><dd>{formatBytes(storage.usage.logs_artefacts)}</dd>
        <dt>{text.storageDumps}</dt><dd>{formatBytes(storage.usage.dumps)}</dd>
        <dt>{text.storageOther}</dt><dd>{formatBytes(storage.usage.other)}</dd>
        <dt>{text.storageFree}</dt>
        <dd>{storage.freeGb !== null ? text.storageFreeGb(fixed(storage.freeGb, 1)) : text.unavailable}</dd>
      </dl>
      {storage.warnings.map(warning => <p key={warning} role="status">{warning}</p>)}
    </> : <p>{text.storageUnavailable}</p>}

    <h3>{text.backup}</h3>
    <BackupSection backup={backup} />
  </section>;
}

export function ForgePage({ node, session, transport, openJob }: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
}) {
  const [snapshot, setSnapshot] = useState<ForgeSnapshot | null>(null);
  const [linkProblem, setLinkProblem] = useState("");

  useEffect(() => {
    let active = true;
    setSnapshot(null);
    setLinkProblem("");
    async function refresh() {
      const next = await loadForge(transport, node.id);
      if (active) setSnapshot(next);
    }
    void refresh();
    return () => { active = false; };
  }, [node.id, transport]);

  const actions = transport.catalogue(node.id);
  const turnOn = actions.find(action => action.id === "forge.on");
  const turnOff = actions.find(action => action.id === "forge.off");

  const lifecycle: AdminTransport = {
    ...transport,
    async run(request, token) {
      const answer = await transport.run(request, token);
      if (!("stepUp" in answer) && !answer.greyed) {
        void loadForge(transport, node.id).then(setSnapshot).catch(() => {});
      }
      return answer;
    },
  };

  if (snapshot?.greyedReason) {
    return <>
      <section className="admin-forge" aria-label={text.title}>
        <h2>{text.status}</h2>
        <p role="status">{snapshot.greyedReason}</p>
        <h3>{text.adminPages}</h3>
        <p role="status">{text.linkUnavailable}</p>
      </section>
      <button type="button" disabled>{text.turnOn}</button>
      <button type="button" disabled>{text.turnOff}</button>
    </>;
  }

  return <>
    <ForgeCardView
      node={node.name}
      status={snapshot?.status ?? null}
      storage={snapshot?.storage ?? null}
      onOpenLink={url => {
        setLinkProblem("");
        void openWebLink(url, null).catch(() => setLinkProblem(en.failed));
      }}
    />
    {linkProblem && <p role="alert">{linkProblem}</p>}
    {turnOn
      ? <ActionForm key={`forge-on-${node.id}`} action={turnOn} {...{ node, session, openJob }} transport={lifecycle} />
      : <button type="button" disabled>{text.turnOn}</button>}
    {turnOff
      ? <ActionForm key={`forge-off-${node.id}`} action={turnOff} {...{ node, session, openJob }} transport={lifecycle} />
      : <button type="button" disabled>{text.turnOff}</button>}
    {(!turnOn || !turnOff) && <p>{text.controlsUnavailable}</p>}
  </>;
}
