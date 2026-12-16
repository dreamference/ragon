import { useEffect, useRef, useState } from "react";
import { Confirmation, submit } from "../../ActionForm";
import { en } from "../../english";
import { askAnchor } from "../../ask/anchors";
import type { Action, AdminTransport, Inputs, NodeInfo, Request, Session } from "../../transport";
import { sidecarsText as text } from "./english";
import {
  describeSettings,
  formatAuditSummary,
  formatMemoryBytes,
  loadSidecars,
  NETWORK_SIDECAR_ACTIONS,
  SIDECAR_ORDER,
  type AirgapSnapshot,
  type OverrideTier,
  type SidecarCardData,
  type SidecarId,
} from "./sidecars";

interface PendingDialog {
  action: Action;
  request: Request;
  stepUp: boolean;
  afterAction?: Request;
}

function overrideNotice(tier: OverrideTier): string {
  if (tier === "environment") return text.airgapOverrideEnv;
  if (tier === "repository_config") return text.airgapOverrideRepo;
  if (tier === "sealed") return text.airgapOverrideSealed;
  if (tier === "resolver_unavailable") return text.airgapOverrideResolver;
  return "";
}

function runningText(card: SidecarCardData | null, id: SidecarId): string {
  if (!card) return text.unavailable;
  if (id === "code" || id === "docs") return text.stateOnDemand;
  if (id === "desktop") return text.stateNodeDisplay;
  return card.running ? text.stateRunning : text.stateStopped;
}

function enabledText(card: SidecarCardData | null, id: SidecarId): string {
  if (!card) return text.unavailable;
  if (id === "code" || id === "docs") return card.enabled ? text.stateReady : text.stateNotSetUp;
  if (id === "desktop") return card.enabled ? text.stateInstalled : text.stateNotInstalled;
  return card.enabled ? text.stateOn : text.stateOff;
}

export function SidecarsPage({ node, session, transport, openJob, openArea }: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
  openArea?(area: "jobs", nodeId?: string): void;
}) {
  const [snapshot, setSnapshot] = useState<AirgapSnapshot | null>(null);
  const [noSiglip, setNoSiglip] = useState(false);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [airgapMessage, setAirgapMessage] = useState("");
  const [cardMessages, setCardMessages] = useState<Partial<Record<SidecarId, string>>>({});
  const [greyedActions, setGreyedActions] = useState<Record<string, string>>({});
  const [pending, setPending] = useState<PendingDialog | null>(null);
  const mounted = useRef(false);

  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  async function refresh() {
    const next = await loadSidecars(transport, node.id);
    if (mounted.current) setSnapshot(next);
  }

  useEffect(() => {
    setSnapshot(null);
    setAirgapMessage("");
    setCardMessages({});
    setGreyedActions({});
    setPending(null);
    void refresh();
  }, [node.id, transport]);

  const actionsById = new Map(transport.catalogue(node.id).map(action => [action.id, action]));
  const airgapped = snapshot ? snapshot.level === "on" : false;

  function recordCardMessage(cardId: SidecarId | null, message: string) {
    if (cardId === null) setAirgapMessage(message);
    else setCardMessages(prev => ({ ...prev, [cardId]: message }));
  }

  async function executeDialog(dialog: PendingDialog, proof?: string) {
    setPending(null);
    setBusyKey(dialog.request.action);
    const cardId = cardOwnerOf(dialog.request.action);
    try {
      const result = await submit(transport, dialog.request, proof);
      if (!mounted.current) return;
      if ("stepUp" in result) {
        if (proof !== undefined) throw new Error(en.failed);
        setPending({ ...dialog, stepUp: true });
        return;
      }
      if (result.greyed) {
        setGreyedActions(prev => ({ ...prev, [dialog.request.action]: result.summary }));
        recordCardMessage(cardId, result.summary);
        return;
      }
      if (result.ok === false) {
        recordCardMessage(cardId, result.summary || en.failed);
        await refresh();
        return;
      }
      if (dialog.afterAction) {
        const follow = await submit(transport, dialog.afterAction);
        if (!mounted.current) return;
        if ("stepUp" in follow) {
          setPending({
            action: actionsById.get(dialog.afterAction.action) ?? dialog.action,
            request: dialog.afterAction,
            stepUp: true,
          });
          return;
        }
        if (follow.greyed) {
          setGreyedActions(prev => ({ ...prev, [dialog.afterAction!.action]: follow.summary }));
          recordCardMessage(cardId, follow.summary);
          return;
        }
        if (follow.ok === false) {
          recordCardMessage(cardId, follow.summary || en.failed);
          await refresh();
          return;
        }
        recordCardMessage(cardId, follow.summary);
        if (follow.job) openJob(follow.job);
      } else {
        recordCardMessage(cardId, result.summary);
        if (result.job) openJob(result.job);
      }
      await refresh();
    } catch {
      if (mounted.current) recordCardMessage(cardId, en.failed);
    } finally {
      if (mounted.current) setBusyKey(null);
    }
  }

  function triggerAction(
    action: Action,
    inputs: Inputs = {},
    options: { labelOverride?: string; effectOverride?: (node: string, inputs: Inputs) => string; afterAction?: Request } = {},
  ) {
    if (busyKey || greyedActions[action.id]) return;
    if (airgapped && NETWORK_SIDECAR_ACTIONS.has(action.id)) {
      recordCardMessage(cardOwnerOf(action.id), text.airgappedDisabled);
      return;
    }
    const effectiveAction: Action = {
      ...action,
      ...(options.labelOverride ? { label: options.labelOverride } : {}),
      ...(options.effectOverride ? { effect: options.effectOverride } : {}),
    };
    const request: Request = { node: node.id, action: action.id, inputs };
    const resolvedRisk = effectiveAction.when?.(inputs) ?? effectiveAction.risk;
    const dialog: PendingDialog = {
      action: effectiveAction,
      request,
      stepUp: false,
      afterAction: options.afterAction,
    };
    if (resolvedRisk === "risky" || resolvedRisk === "danger") {
      setPending(dialog);
    } else {
      void executeDialog(dialog);
    }
  }

  const airgapSet = actionsById.get("airgap.set");
  const nextAirgapLevel: "on" | "off" = airgapped ? "off" : "on";
  const overrideText = snapshot ? overrideNotice(snapshot.overrideTier) : "";
  const cardsById = new Map<SidecarId, SidecarCardData>(
    (snapshot?.items ?? []).map(item => [item.id, item]),
  );

  return <>
    <section className="admin-airgap" aria-label={text.airgapTitle}>
      <h2>{text.airgapHeading(node.name)}</h2>
      <p>{text.airgapExplanation}</p>
      <p>{text.airgapStaysLocal}</p>
      <dl>
        <dt>{text.airgapState}</dt>
        <dd {...askAnchor("sidecars", "fact.sidecars.mode")}>{snapshot ? (airgapped ? text.airgapOn : text.airgapOff) : text.unavailable}</dd>
        <dt>{text.airgapConfigured}</dt>
        <dd {...askAnchor("sidecars", "fact.sidecars.configured-mode")}>{snapshot ? (snapshot.configured === "on" ? text.airgapOn : text.airgapOff) : text.unavailable}</dd>
        <dt>{text.lastAuditLabel}</dt>
        <dd>{snapshot ? formatAuditSummary(snapshot.lastAudit) : text.unavailable}</dd>
      </dl>
      {overrideText && <p role="status">{overrideText}</p>}
      {snapshot && !snapshot.configWritable && <p role="status">{text.airgapUnwritable}</p>}
      {airgapSet ? <>
        <button
          {...askAnchor("sidecars", "airgap.set")}
          type="button"
          disabled={Boolean(busyKey) || Boolean(snapshot && !snapshot.configWritable)}
          onClick={() =>
            triggerAction(airgapSet, { level: nextAirgapLevel }, {
              labelOverride: airgapped ? text.airgapTurnOff : text.airgapTurnOn,
            })
          }
        >
          {airgapped ? text.airgapTurnOff : text.airgapTurnOn}
        </button>
        <details>
          <summary>{en.command}</summary>
          <code>{airgapSet.command({ level: nextAirgapLevel })}</code>
        </details>
      </> : <button type="button" disabled>{text.airgapTurnOn}</button>}
      {airgapMessage && <p role="status">{airgapMessage}</p>}
    </section>

    <div className="admin-sidecars-grid">
      {SIDECAR_ORDER.map(id => {
        const card = cardsById.get(id) ?? null;
        return renderSidecarCard({
          id,
          card,
          node,
          airgapped,
          noSiglip,
          setNoSiglip,
          busyKey,
          greyedActions,
          actionsById,
          message: cardMessages[id] ?? "",
          triggerAction,
        });
      })}
    </div>

    {openArea && (
      <p>
        <button type="button" onClick={() => openArea("jobs", node.id)}>{text.openJobs}</button>
      </p>
    )}

    {pending && (
      <Confirmation
        action={pending.action}
        inputs={pending.request.inputs}
        node={node}
        accounts={session.accounts}
        stepUp={pending.stepUp}
        close={() => setPending(null)}
        confirm={proof =>
          void executeDialog(
            pending,
            pending.stepUp || (pending.action.when?.(pending.request.inputs) ?? pending.action.risk) === "danger"
              ? proof
              : undefined,
          )
        }
      />
    )}
  </>;
}

function cardOwnerOf(actionId: string): SidecarId | null {
  if (actionId.startsWith("airgap.")) return null;
  const prefix = actionId.split(".")[0] as SidecarId;
  return SIDECAR_ORDER.includes(prefix) ? prefix : null;
}

function renderSidecarCard({
  id,
  card,
  node,
  airgapped,
  noSiglip,
  setNoSiglip,
  busyKey,
  greyedActions,
  actionsById,
  message,
  triggerAction,
}: {
  id: SidecarId;
  card: SidecarCardData | null;
  node: NodeInfo;
  airgapped: boolean;
  noSiglip: boolean;
  setNoSiglip(next: boolean): void;
  busyKey: string | null;
  greyedActions: Record<string, string>;
  actionsById: Map<string, Action>;
  message: string;
  triggerAction(
    action: Action,
    inputs?: Inputs,
    options?: {
      labelOverride?: string;
      effectOverride?: (node: string, inputs: Inputs) => string;
      afterAction?: Request;
    },
  ): void;
}) {
  const meta = text.cards[id];
  const isDisabled = (actionId: string) =>
    Boolean(busyKey) ||
    Boolean(greyedActions[actionId]) ||
    (airgapped && NETWORK_SIDECAR_ACTIONS.has(actionId));

  const controls = (() => {
    switch (id) {
      case "searxng": {
        const start = actionsById.get("searxng.start");
        const c = text.cards.searxng;
        const netBlocked = airgapped;
        return <>
          {start && <>
            <button {...askAnchor("sidecars", "searxng.start")} type="button" disabled={isDisabled(start.id)} onClick={() => triggerAction(start)}>
              {c.startLabel}
            </button>
            <button
              type="button"
              disabled={isDisabled(start.id)}
              onClick={() => triggerAction(start, {}, { labelOverride: c.restartLabel })}
            >
              {c.restartLabel}
            </button>
            <details><summary>{en.command}</summary><code>{start.command({})}</code></details>
          </>}
          {netBlocked && <p role="status">{text.airgappedDisabled}</p>}
        </>;
      }
      case "google": {
        const start = actionsById.get("google.start");
        const stop = actionsById.get("google.stop");
        const c = text.cards.google;
        const netBlocked = airgapped;
        return <>
          {start && (
            <button {...askAnchor("sidecars", "google.start")} type="button" disabled={isDisabled(start.id)} onClick={() => triggerAction(start)}>
              {c.startLabel}
            </button>
          )}
          {stop && (
            <button {...askAnchor("sidecars", "google.stop")} type="button" disabled={isDisabled(stop.id)} onClick={() => triggerAction(stop)}>
              {c.stopLabel}
            </button>
          )}
          {start && stop && (
            <button
              type="button"
              disabled={isDisabled(stop.id) || isDisabled(start.id)}
              onClick={() =>
                card?.running
                  ? triggerAction(stop, {}, {
                      labelOverride: c.restartLabel,
                      effectOverride: c.restartEffect,
                      afterAction: { node: node.id, action: start.id, inputs: {} },
                    })
                  : triggerAction(start, {}, { labelOverride: c.restartLabel })
              }
            >
              {c.restartLabel}
            </button>
          )}
          {start && <details><summary>{en.command}</summary><code>{start.command({})}</code></details>}
          {netBlocked && <p role="status">{text.airgappedDisabled}</p>}
        </>;
      }
      case "images": {
        const start = actionsById.get("images.start");
        const stop = actionsById.get("images.stop");
        const c = text.cards.images;
        const startInputs: Inputs = { noSiglip };
        return <>
          {start && (
            <label>
              <input
                {...askAnchor("sidecars", "images.start.noSiglip")}
                type="checkbox"
                checked={noSiglip}
                onChange={event => setNoSiglip(event.target.checked)}
              />
              {text.noSiglipField}
            </label>
          )}
          {start && (
            <button
              {...askAnchor("sidecars", "images.start")}
              type="button"
              disabled={isDisabled(start.id)}
              onClick={() => triggerAction(start, startInputs)}
            >
              {c.startLabel}
            </button>
          )}
          {stop && (
            <button {...askAnchor("sidecars", "images.stop")} type="button" disabled={isDisabled(stop.id)} onClick={() => triggerAction(stop)}>
              {c.stopLabel}
            </button>
          )}
          {start && (
            <button
              type="button"
              disabled={isDisabled(start.id)}
              onClick={() =>
                triggerAction(start, startInputs, {
                  labelOverride: c.restartLabel,
                  effectOverride: c.restartEffect,
                })
              }
            >
              {c.restartLabel}
            </button>
          )}
          {start && (
            <details><summary>{en.command}</summary><code>{start.command(startInputs)}</code></details>
          )}
        </>;
      }
      case "voice": {
        const start = actionsById.get("voice.start");
        const stop = actionsById.get("voice.stop");
        const c = text.cards.voice;
        return <>
          {start && (
            <button {...askAnchor("sidecars", "voice.start")} type="button" disabled={isDisabled(start.id)} onClick={() => triggerAction(start)}>
              {c.startLabel}
            </button>
          )}
          {stop && (
            <button {...askAnchor("sidecars", "voice.stop")} type="button" disabled={isDisabled(stop.id)} onClick={() => triggerAction(stop)}>
              {c.stopLabel}
            </button>
          )}
          {start && stop && (
            <button
              type="button"
              disabled={isDisabled(stop.id) || isDisabled(start.id)}
              onClick={() =>
                card?.running
                  ? triggerAction(stop, {}, {
                      labelOverride: c.restartLabel,
                      effectOverride: c.restartEffect,
                      afterAction: { node: node.id, action: start.id, inputs: {} },
                    })
                  : triggerAction(start, {}, { labelOverride: c.restartLabel })
              }
            >
              {c.restartLabel}
            </button>
          )}
          {start && <details><summary>{en.command}</summary><code>{start.command({})}</code></details>}
        </>;
      }
      case "codex": {
        const start = actionsById.get("codex.start");
        const stop = actionsById.get("codex.stop");
        const c = text.cards.codex;
        return <>
          {start && (
            <button {...askAnchor("sidecars", "codex.start")} type="button" disabled={isDisabled(start.id)} onClick={() => triggerAction(start)}>
              {c.startLabel}
            </button>
          )}
          {stop && (
            <button {...askAnchor("sidecars", "codex.stop")} type="button" disabled={isDisabled(stop.id)} onClick={() => triggerAction(stop)}>
              {c.stopLabel}
            </button>
          )}
          {start && stop && (
            <button
              type="button"
              disabled={isDisabled(stop.id) || isDisabled(start.id)}
              onClick={() =>
                card?.running
                  ? triggerAction(stop, {}, {
                      labelOverride: c.restartLabel,
                      effectOverride: c.restartEffect,
                      afterAction: { node: node.id, action: start.id, inputs: {} },
                    })
                  : triggerAction(start, {}, { labelOverride: c.restartLabel })
              }
            >
              {c.restartLabel}
            </button>
          )}
          {start && <details><summary>{en.command}</summary><code>{start.command({})}</code></details>}
        </>;
      }
      case "code": {
        const setup = actionsById.get("code.setup");
        const c = text.cards.code;
        return <>
          {setup && <>
            <button {...askAnchor("sidecars", "code.setup")} type="button" disabled={isDisabled(setup.id)} onClick={() => triggerAction(setup)}>
              {c.setupLabel}
            </button>
            <button
              type="button"
              disabled={isDisabled(setup.id)}
              onClick={() => triggerAction(setup, {}, { labelOverride: c.restartLabel })}
            >
              {c.restartLabel}
            </button>
            <details><summary>{en.command}</summary><code>{setup.command({})}</code></details>
          </>}
          {airgapped && <p role="status">{text.airgappedDisabled}</p>}
        </>;
      }
      case "docs": {
        const setup = actionsById.get("docs.setup");
        const c = text.cards.docs;
        return <>
          {setup && <>
            <button {...askAnchor("sidecars", "docs.setup")} type="button" disabled={isDisabled(setup.id)} onClick={() => triggerAction(setup)}>
              {c.setupLabel}
            </button>
            <button
              type="button"
              disabled={isDisabled(setup.id)}
              onClick={() => triggerAction(setup, {}, { labelOverride: c.restartLabel })}
            >
              {c.restartLabel}
            </button>
            <details><summary>{en.command}</summary><code>{setup.command({})}</code></details>
          </>}
          {airgapped && <p role="status">{text.airgappedDisabled}</p>}
        </>;
      }
      case "desktop": {
        const install = actionsById.get("desktop.install");
        const c = text.cards.desktop;
        return <>
          {install && <>
            <button {...askAnchor("sidecars", "desktop.install")} type="button" disabled={isDisabled(install.id)} onClick={() => triggerAction(install)}>
              {c.installLabel}
            </button>
            <button
              type="button"
              disabled={isDisabled(install.id)}
              onClick={() => triggerAction(install, {}, { labelOverride: c.restartLabel })}
            >
              {c.restartLabel}
            </button>
            <details><summary>{en.command}</summary><code>{install.command({})}</code></details>
          </>}
          {airgapped && <p role="status">{text.airgappedDisabled}</p>}
        </>;
      }
    }
  })();

  return (
    <section key={id} className="admin-sidecar-card" aria-label={meta.title}>
      <h3>{meta.title} · {node.name}</h3>
      <p>{meta.description}</p>
      <dl>
        <dt>{text.runningLabel}</dt><dd>{runningText(card, id)}</dd>
        <dt>{text.enabledLabel}</dt><dd>{enabledText(card, id)}</dd>
        <dt>{text.memoryLabel}</dt>
        <dd>{card ? formatMemoryBytes(card.memoryBytes, id, card.running) : text.unavailable}</dd>
        <dt>{text.settingsLabel}</dt>
        <dd>{card ? describeSettings(card) : text.unavailable}</dd>
      </dl>
      {controls}
      {message && <p role="status">{message}</p>}
    </section>
  );
}
