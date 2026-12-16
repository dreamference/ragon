import { askRow } from "../../ask/anchors";
import { useEffect, useRef, useState } from "react";
import { Confirmation, submit } from "../../ActionForm";
import { Help } from "../../help/Help";
import { needsStepUp, type Action, type AdminTransport, type NodeInfo, type Request, type Session } from "../../transport";
import { keysText as text } from "./english";
import {
  buildAdminKeyRevokeRequest,
  buildRegularKeyRevokeRequest,
  classifyCertificateExpiry,
  formatEpochUtc,
  formatIsoUtc,
  loadKeysInventory,
  type AdminKeyEntry,
  type CertificateEntry,
  type KeysInventorySnapshot,
  type KeysRegularEntry,
} from "./keys";

interface PendingRevoke {
  action: Action;
  request: Request;
  stepUp: boolean;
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

export function KeysPage({
  node,
  session,
  transport,
  openJob,
  nowMs,
}: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
  nowMs?: number;
}) {
  const [snapshot, setSnapshot] = useState<KeysInventorySnapshot | null>(null);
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
        setProblem(answer.summary || text.failed);
        await refresh();
        return;
      }
      const fallbackSummary =
        item.request.action === "admin.key.revoke"
          ? text.adminKeyRevokedSummary(String(item.request.inputs.key ?? ""))
          : "";
      setMessage(answer.summary || fallbackSummary);
      setProblem("");
      if (answer.job) openJob(answer.job);
      await refresh();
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
            <h3>{text.regularKeysSubheading}</h3>
            {snapshot.regularKeysUnavailable ? (
              <p role="alert">{text.regularKeysUnavailable}</p>
            ) : snapshot.regularKeys.length === 0 ? (
              <p>{text.noRegularKeys}</p>
            ) : (
              <ul>
                {snapshot.regularKeys.map(entry => {
                  const rowKey = entry.selector ?? `${entry.accountId}:${entry.keyId}:${entry.status}`;
                  const isActive = entry.status === "active" && entry.revocable && entry.selector !== null;
                  return (
                    <li key={rowKey}>
                      <strong>{entry.username}</strong>
                      {" · "}
                      <span>{entry.name}</span>
                      {" · "}
                      <span>{isActive ? text.statusActive : text.statusRevoked}</span>
                      {entry.created !== null
                        ? ` · ${text.labelValue(text.createdLabel, formatEpochUtc(entry.created, text.neverUsed))}`
                        : ""}
                      {` · ${text.labelValue(text.lastUseLabel, formatEpochUtc(entry.lastUse, text.neverUsed))}`}
                      {!isActive && entry.revokedAt !== null
                        ? ` · ${text.labelValue(text.revokedAtLabel, formatEpochUtc(entry.revokedAt, text.neverUsed))}`
                        : ""}
                      {isActive && stopAction && (
                        <button className="danger-button"
                          type="button"
                          disabled={busy}
                          aria-label={text.revokeRegularAria(entry.name, entry.username)}
                          {...askRow("keys", "node.user.stop", entry.selector ?? rowKey)}
                          onClick={() => promptRegularKeyRevoke(entry)}
                        >
                          {text.revokeRegularButton}
                        </button>
                      )}
                    </li>
                  );
                })}
              </ul>
            )}

            <h3>{text.adminKeysSubheading}</h3>
            {snapshot.adminKeysUnavailable ? (
              <p>{text.adminKeysUnavailable}</p>
            ) : snapshot.adminKeys.length === 0 ? (
              <p>{text.noAdminKeys}</p>
            ) : (
              <ul>
                {snapshot.adminKeys.map(entry => (
                  <li key={entry.id}>
                    <strong>{entry.username || primaryDisplayName}</strong>
                    {" · "}
                    <span>{entry.name}</span>
                    {entry.actions.length > 0 ? ` · (${entry.actions.join(", ")})` : ""}
                    {entry.created !== null
                      ? ` · ${text.labelValue(text.createdLabel, formatEpochUtc(entry.created, text.neverUsed))}`
                      : ""}
                    {entry.expires !== null
                      ? ` · ${text.labelValue(text.expiresKeyLabel, formatEpochUtc(entry.expires, text.neverUsed))}`
                      : ""}
                    {` · ${text.labelValue(text.lastUseLabel, formatEpochUtc(entry.lastUse, text.neverUsed))}`}
                    {entry.revocable && adminRevokeAction && (
                      <button className="danger-button"
                        type="button"
                        disabled={busy}
                        aria-label={text.revokeAdminAria(entry.name, entry.username || primaryDisplayName)}
                        {...askRow("keys", "admin.key.revoke", entry.id)}
                        onClick={() => promptAdminKeyRevoke(entry)}
                      >
                        {text.revokeAdminButton}
                      </button>
                    )}
                  </li>
                ))}
              </ul>
            )}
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
