import { useCallback, useEffect, useRef, useState } from "react";
import { copyText } from "../../../clipboard";
import { Confirmation, submit } from "../../ActionForm";
import { askAnchor } from "../../ask/anchors";
import { en, type Area } from "../../english";
import {
  inputRisk,
  needsStepUp,
  type Action,
  type AdminTransport,
  type NodeInfo,
  type Request,
  type Session,
} from "../../transport";
import { hostText as text } from "./english";
import {
  MANUAL_INSTALL_COMMAND,
  MANUAL_REMOVE_COMMAND,
  parseHostSnapshot,
  parseRootHelperStatus,
  saveBundleFile,
  type BundleJobStatus,
  type HostCheckItem,
  type HostSnapshot,
  type RootHelperStatus,
} from "./host";

const BUNDLE_POLL_MS = 350;

function stateLabel(state: HostCheckItem["state"]): string {
  if (state === "fail") return text.stateFail;
  if (state === "warn") return text.stateWarn;
  return text.stateOk;
}

export function HostView({
  node,
  snapshot,
  helper,
  greyedReason,
  busy,
  manualCommand,
  copied,
  statusMessage,
  bundleJob,
  bundleMessage,
  canSetup,
  canBundle,
  canHelperInstall,
  canHelperRemove,
  checkCommand,
  onCheck,
  onFixAll,
  onFixCheck,
  onShowManual,
  onCopyManual,
  onMakeBundle,
  onDownloadBundle,
  onOpenJobs,
}: {
  node: NodeInfo;
  snapshot: HostSnapshot | null;
  helper: RootHelperStatus | null;
  greyedReason: string | null;
  busy: boolean;
  manualCommand: string | null;
  copied: boolean;
  statusMessage: string;
  bundleJob: BundleJobStatus | null;
  bundleMessage: string;
  canSetup: boolean;
  canBundle: boolean;
  canHelperInstall: boolean;
  canHelperRemove: boolean;
  checkCommand?: string;
  onCheck(): void;
  onFixAll(): void;
  onFixCheck(item: HostCheckItem): void;
  onShowManual(actionId: "host.root-helper.install" | "host.root-helper.remove"): void;
  onCopyManual(command: string): void;
  onMakeBundle(): void;
  onDownloadBundle(): void;
  onOpenJobs?(): void;
}) {
  const checks = snapshot?.checks ?? [];
  const problems = checks.filter(item => item.state !== "ok");
  const hasAutomatedFix = canSetup && problems.some(item => item.fix?.action === "host.setup");

  return (
    <div className="admin-host">
      {greyedReason && <p role="status">{greyedReason}</p>}
      {statusMessage && <p role="status">{statusMessage}</p>}

      <section className="admin-host-checks" aria-label={text.checksHeading}>
        <h2>{text.checksHeading}</h2>
        <div className="admin-host-toolbar">
          <button {...askAnchor("host", "host.check")} type="button" disabled={busy || Boolean(greyedReason)} onClick={onCheck}>
            {text.checkNode}
          </button>
          {hasAutomatedFix && (
            <button {...askAnchor("host", "host.setup")} type="button" disabled={busy || Boolean(greyedReason)} onClick={onFixAll}>
              {text.fixAll}
            </button>
          )}
        </div>
        {checkCommand && (
          <details>
            <summary>{en.command}</summary>
            <code>{checkCommand}</code>
          </details>
        )}

        {snapshot && !greyedReason && (
          <p>
            {problems.length === 0
              ? text.allChecksOk(node.name)
              : text.attentionCount(problems.length, node.name)}
          </p>
        )}

        {problems.length > 0 && (
          <section className="admin-host-problems" aria-label={text.problemsHeading}>
            <h3>{text.problemsHeading}</h3>
            <ul>
              {problems.map(item => (
                <li key={`problem-${item.id}`} data-check-state={item.state}>
                  <strong>{item.title}</strong> ({stateLabel(item.state)}): {item.explanation}{" "}
                  {item.fix && (
                    <button
                      type="button"
                      disabled={busy || Boolean(greyedReason)}
                      onClick={() => onFixCheck(item)}
                    >
                      {item.fix.action === "host.setup" && canSetup ? text.fixButton : text.showManualFix}
                    </button>
                  )}
                </li>
              ))}
            </ul>
          </section>
        )}

        {checks.length > 0 && (
          <table>
            <thead>
              <tr>
                <th>{text.columnCheck}</th>
                <th>{text.columnStatus}</th>
                <th>{text.columnDetails}</th>
                <th>{text.columnAction}</th>
              </tr>
            </thead>
            <tbody>
              {checks.map(item => (
                <tr key={item.id} data-check-id={item.id} data-check-state={item.state}>
                  <td>{item.title}</td>
                  <td>{stateLabel(item.state)}</td>
                  <td>{item.explanation}</td>
                  <td>
                    {item.fix ? (
                      <button
                        type="button"
                        disabled={busy || Boolean(greyedReason)}
                        aria-label={text.fixLabel(
                          item.fix.action === "host.setup" && canSetup ? text.fixButton : text.showManualFix,
                          item.title,
                        )}
                        onClick={() => onFixCheck(item)}
                      >
                        {item.fix.action === "host.setup" && canSetup ? text.fixButton : text.showManualFix}
                      </button>
                    ) : (
                      "—"
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>

      {manualCommand && (
        <section className="admin-host-manual" aria-label={text.manualHeading}>
          <h3>{text.manualHeading}</h3>
          <code>{manualCommand}</code>{" "}
          <button type="button" onClick={() => onCopyManual(manualCommand)}>
            {copied ? en.copied : en.copy}
          </button>
        </section>
      )}

      <section className="admin-host-helper" aria-label={text.rootHelperHeading}>
        <h2>{text.rootHelperHeading}</h2>
        <dl>
          <dt>{text.columnStatus}</dt>
          <dd>{helper?.installed && helper.works ? text.rootHelperReady : text.rootHelperMissing}</dd>
          <dt>{text.rootHelperVerbs}</dt>
          <dd>{helper && helper.verbs.length > 0 ? helper.verbs.join(", ") : text.rootHelperNone}</dd>
        </dl>
        <div className="admin-host-helper-actions">
          {canHelperInstall && (
            <button
              {...askAnchor("host", "host.root-helper.install")}
              type="button"
              disabled={busy || Boolean(greyedReason)}
              onClick={() => onShowManual("host.root-helper.install")}
            >
              {text.showInstallCommand}
            </button>
          )}
          {canHelperRemove && (
            <button
              {...askAnchor("host", "host.root-helper.remove")}
              type="button"
              disabled={busy || Boolean(greyedReason)}
              onClick={() => onShowManual("host.root-helper.remove")}
            >
              {text.showRemoveCommand}
            </button>
          )}
        </div>
      </section>

      {canBundle && (
        <section className="admin-host-bundle" aria-label={text.bundleHeading}>
          <h2>{text.bundleHeading}</h2>
          <p>{text.bundleHint}</p>
          <div className="admin-host-bundle-actions">
            <button
              {...askAnchor("host", "diag.bundle")}
              type="button"
              disabled={busy || bundleJob?.state === "queued" || bundleJob?.state === "running"}
              onClick={onMakeBundle}
            >
              {text.makeBundle}
            </button>
            {bundleJob?.state === "done" && (
              <button type="button" disabled={busy} onClick={onDownloadBundle}>
                {text.downloadBundle}
              </button>
            )}
            {onOpenJobs && (
              <button type="button" onClick={onOpenJobs}>
                {text.openJobs}
              </button>
            )}
          </div>
          {bundleMessage && <p role="status">{bundleMessage}</p>}
        </section>
      )}
    </div>
  );
}

export function HostPage({
  node,
  session,
  transport,
  openJob,
  openArea,
  saveBundle = saveBundleFile,
}: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
  openArea?(area: Area, nodeId?: string): void;
  saveBundle?(name: string, bytes: Uint8Array): void;
}) {
  const [snapshot, setSnapshot] = useState<HostSnapshot | null>(null);
  const [helper, setHelper] = useState<RootHelperStatus | null>(null);
  const [greyedReason, setGreyedReason] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [manualCommand, setManualCommand] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [statusMessage, setStatusMessage] = useState("");
  const [pendingSetup, setPendingSetup] = useState<{ action: Action; request: Request } | null>(null);
  const [stepUpRequired, setStepUpRequired] = useState(false);
  const [bundleJob, setBundleJob] = useState<BundleJobStatus | null>(null);
  const [bundleMessage, setBundleMessage] = useState("");
  const active = useRef(true);

  useEffect(() => {
    active.current = true;
    return () => {
      active.current = false;
    };
  }, []);

  const catalogue = transport.catalogue(node.id);
  const setupAction = catalogue.find(item => item.id === "host.setup") ?? null;
  const checkAction = catalogue.find(item => item.id === "host.check") ?? null;
  const canCheck = Boolean(checkAction);
  const canBundle = catalogue.some(item => item.id === "diag.bundle");
  const canHelperStatus = catalogue.some(item => item.id === "host.root-helper.status");
  const canHelperInstall = catalogue.some(item => item.id === "host.root-helper.install");
  const canHelperRemove = catalogue.some(item => item.id === "host.root-helper.remove");

  const runCheck = useCallback(async () => {
    if (!canCheck) return;
    setBusy(true);
    try {
      const checkReply = await transport.run({ node: node.id, action: "host.check", inputs: {} });
      if (!active.current) return;
      if (needsStepUp(checkReply)) {
        setStatusMessage(en.failed);
        return;
      }
      if (checkReply.greyed) {
        setGreyedReason(checkReply.summary);
        setSnapshot(null);
        setHelper(null);
        return;
      }
      setGreyedReason(null);
      const parsed = parseHostSnapshot(checkReply.fields);
      setSnapshot(parsed);
      if (parsed?.rootHelper) {
        setHelper(parsed.rootHelper);
      } else if (canHelperStatus) {
        const helperReply = await transport
          .run({ node: node.id, action: "host.root-helper.status", inputs: {} })
          .catch(() => null);
        if (active.current && helperReply && !needsStepUp(helperReply) && !helperReply.greyed) {
          setHelper(parseRootHelperStatus(helperReply.fields));
        }
      }
      setStatusMessage(checkReply.summary);
    } catch {
      if (active.current) setStatusMessage(en.failed);
    } finally {
      if (active.current) setBusy(false);
    }
  }, [canCheck, canHelperStatus, node.id, transport]);

  useEffect(() => {
    void runCheck();
  }, [runCheck]);

  useEffect(() => {
    if (!bundleJob || (bundleJob.state !== "queued" && bundleJob.state !== "running")) return;
    if (!transport.jobStatus) return;
    const jobId = bundleJob.id;
    const timer = window.setTimeout(() => {
      void transport
        .jobStatus!(jobId)
        .then(next => {
          if (!active.current || !next || next.node !== node.id) return;
          setBundleJob(next);
          if (next.state === "done") {
            setBundleMessage(
              text.bundleReady(next.fileName ?? `ragon-support-${node.id}-${next.id}.tar.gz`),
            );
          } else if (
            next.state === "failed" ||
            next.state === "cancelled" ||
            next.state === "interrupted"
          ) {
            setBundleMessage(text.bundleFailed);
          }
        })
        .catch(() => {
          if (active.current) setBundleMessage(text.bundleFailed);
        });
    }, BUNDLE_POLL_MS);
    return () => window.clearTimeout(timer);
  }, [bundleJob, node.id, transport]);

  async function executeSetup(request: Request, action: Action, proof?: string) {
    setPendingSetup(null);
    setStepUpRequired(false);
    setBusy(true);
    try {
      const answer = await submit(transport, request, proof);
      if (!active.current) return;
      if (needsStepUp(answer)) {
        if (proof !== undefined) throw new Error(en.failed);
        setStepUpRequired(true);
        setPendingSetup({ action, request });
        return;
      }
      if (answer.greyed) {
        setGreyedReason(answer.summary);
        return;
      }
      setStatusMessage(answer.summary);
      if (answer.job) openJob(answer.job);
      await runCheck();
    } catch {
      if (active.current) setStatusMessage(en.failed);
    } finally {
      if (active.current) setBusy(false);
    }
  }

  function startSetup() {
    if (!setupAction || busy || greyedReason) return;
    const request: Request = { node: node.id, action: "host.setup", inputs: {} };
    const risk = inputRisk(setupAction, request.inputs);
    if (risk === "risky" || risk === "danger") {
      setPendingSetup({ action: setupAction, request });
    } else {
      void executeSetup(request, setupAction);
    }
  }

  async function showHelperManual(actionId: "host.root-helper.install" | "host.root-helper.remove") {
    setBusy(true);
    setCopied(false);
    try {
      const reply = await transport.run({ node: node.id, action: actionId, inputs: {} });
      if (!active.current) return;
      if (needsStepUp(reply)) {
        setStatusMessage(en.failed);
        return;
      }
      if (reply.greyed) {
        setGreyedReason(reply.summary);
        return;
      }
      const cmd =
        typeof reply.fields?.manual === "string"
          ? reply.fields.manual
          : actionId === "host.root-helper.install"
            ? MANUAL_INSTALL_COMMAND
            : MANUAL_REMOVE_COMMAND;
      setManualCommand(cmd);
    } catch {
      if (active.current) setStatusMessage(en.failed);
    } finally {
      if (active.current) setBusy(false);
    }
  }

  function handleFixCheck(item: HostCheckItem) {
    if (!item.fix) return;
    if (item.fix.action === "host.setup" && setupAction) {
      startSetup();
      return;
    }
    if (item.fix.action === "host.root-helper.install" && canHelperInstall) {
      void showHelperManual("host.root-helper.install");
      return;
    }
    setCopied(false);
    setManualCommand(item.fix.commands[0] ?? item.fix.manual);
  }

  async function handleMakeBundle() {
    if (!canBundle || busy) return;
    setBusy(true);
    setBundleMessage("");
    try {
      const reply = await transport.run({
        node: node.id,
        action: "diag.bundle",
        inputs: { node: node.id },
      });
      if (!active.current) return;
      if (needsStepUp(reply)) {
        setBundleMessage(text.bundleFailed);
        return;
      }
      if (reply.greyed) {
        setBundleMessage(reply.summary);
        return;
      }
      if (!reply.job) {
        setBundleMessage(text.bundleFailed);
        return;
      }
      const initial: BundleJobStatus = {
        id: reply.job,
        node: node.id,
        state: "running",
        fileName: null,
        byteSize: null,
        downloadOnly: true,
      };
      setBundleJob(initial);
      setBundleMessage(text.bundleRunning(reply.job));
      if (transport.jobStatus) {
        const immediate = await transport.jobStatus(reply.job).catch(() => null);
        if (active.current && immediate && immediate.node === node.id) {
          setBundleJob(immediate);
          if (immediate.state === "done") {
            setBundleMessage(
              text.bundleReady(immediate.fileName ?? `ragon-support-${node.id}-${immediate.id}.tar.gz`),
            );
          } else if (immediate.state === "failed") {
            setBundleMessage(text.bundleFailed);
          }
        }
      }
    } catch {
      if (active.current) setBundleMessage(text.bundleFailed);
    } finally {
      if (active.current) setBusy(false);
    }
  }

  async function handleDownloadBundle() {
    if (!bundleJob || bundleJob.state !== "done" || !transport.downloadBundle || busy) return;
    setBusy(true);
    try {
      const downloaded = await transport.downloadBundle(node.id, bundleJob.id);
      if (!active.current) return;
      saveBundle(downloaded.fileName, downloaded.bytes);
      setBundleMessage(text.bundleSaved(downloaded.fileName));
    } catch {
      if (active.current) setBundleMessage(text.bundleFailed);
    } finally {
      if (active.current) setBusy(false);
    }
  }

  return (
    <>
      <HostView
        node={node}
        snapshot={snapshot}
        helper={helper}
        greyedReason={greyedReason}
        busy={busy}
        manualCommand={manualCommand}
        copied={copied}
        statusMessage={statusMessage}
        bundleJob={bundleJob}
        bundleMessage={bundleMessage}
        canSetup={Boolean(setupAction)}
        canBundle={canBundle}
        canHelperInstall={canHelperInstall}
        canHelperRemove={canHelperRemove}
        checkCommand={checkAction?.command({})}
        onCheck={() => void runCheck()}
        onFixAll={startSetup}
        onFixCheck={handleFixCheck}
        onShowManual={actionId => void showHelperManual(actionId)}
        onCopyManual={cmd => {
          void copyText(cmd).then(ok => {
            if (active.current) setCopied(ok);
          });
        }}
        onMakeBundle={() => void handleMakeBundle()}
        onDownloadBundle={() => void handleDownloadBundle()}
        onOpenJobs={openArea ? () => openArea("jobs") : undefined}
      />
      {pendingSetup && (
        <Confirmation
          action={pendingSetup.action}
          inputs={pendingSetup.request.inputs}
          node={node}
          accounts={session.accounts}
          stepUp={stepUpRequired}
          close={() => {
            setPendingSetup(null);
            setStepUpRequired(false);
          }}
          confirm={proof =>
            void executeSetup(
              pendingSetup.request,
              pendingSetup.action,
              stepUpRequired || inputRisk(pendingSetup.action, pendingSetup.request.inputs) === "danger"
                ? proof
                : undefined,
            )
          }
        />
      )}
    </>
  );
}
