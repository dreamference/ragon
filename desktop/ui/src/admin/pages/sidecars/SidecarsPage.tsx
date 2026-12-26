import { useEffect, useRef, useState, type ReactNode } from "react";
import { Confirmation, NodeCommand, submit } from "../../ActionForm";
import { nodeCommand } from "../../nodeCommands";
import { en } from "../../english";
import { askAnchor } from "../../ask/anchors";
import { typedNodeName, type Action, type AdminTransport, type Inputs, type NodeInfo, type Request, type Session } from "../../transport";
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

  async function executeDialog(dialog: PendingDialog, proof?: string, nodeName?: string) {
    setPending(null);
    setBusyKey(dialog.request.action);
    const cardId = cardOwnerOf(dialog.request.action);
    // The node's name typed on the confirmation of a protection switched off rides with the request.
    const request = nodeName !== undefined && typedNodeName(dialog.request.action, dialog.request.inputs)
      ? { ...dialog.request, nodeName }
      : dialog.request;
    try {
      const result = await submit(transport, request, proof);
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
      {snapshot?.unconfirmed && <p role="status">{snapshot.unconfirmed}</p>}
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
        {/* Set to on but not confirmed: the setting can also be taken back. */}
        {snapshot?.level === "off" && snapshot.configured === "on" && <button
          type="button"
          disabled={Boolean(busyKey) || !snapshot.configWritable}
          onClick={() => triggerAction(airgapSet, { level: "off" }, { labelOverride: text.airgapTurnOff })}
        >
          {text.airgapTurnOff}
        </button>}
        <details>
          <summary>{en.command}</summary>
          <code>{airgapSet.command({ level: nextAirgapLevel })}</code>
        </details>
      </> : <button type="button" disabled>{text.airgapTurnOn}</button>}
      {airgapMessage && <p role="status">{airgapMessage}</p>}
    </section>

    <h2>{text.servicesHeading}</h2>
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
        confirm={(proof, typed) =>
          void executeDialog(
            pending,
            pending.stepUp || (pending.action.when?.(pending.request.inputs) ?? pending.action.risk) === "danger"
              ? proof
              : undefined,
            typed,
          )
        }
      />
    )}
  </>;
}

/** The one action a service row shows up front: Stop (or Restart) while it runs, Start, Set up or Install while it does not. */
export function sidecarPrimarySlot(slots: readonly string[], running: boolean): string | undefined {
  const order = running ? ["stop", "restart"] : ["start", "setup", "install"];
  return order.find(slot => slots.includes(slot)) ?? (running ? undefined : slots.find(slot => slot === "restart"));
}

function cardOwnerOf(actionId: string): SidecarId | null {
  if (actionId.startsWith("airgap.")) return null;
  const prefix = actionId.split(".")[0] as SidecarId;
  return SIDECAR_ORDER.includes(prefix) ? prefix : null;
}

export function renderSidecarCard({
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

  type Slot = "start" | "stop" | "restart" | "setup" | "install";
  // `net`: air-gap disables this button, so the air-gap note belongs next to it.
  const buttons: { slot: Slot; element: ReactNode; net: boolean }[] = [];
  const settings: ReactNode[] = [];
  const notes: ReactNode[] = [];
  const add = (slot: Slot, element: ReactNode, ...actionIds: string[]) =>
    buttons.push({ slot, element, net: airgapped && actionIds.some(actionId => NETWORK_SIDECAR_ACTIONS.has(actionId)) });
  const commandOf = (action: Action, inputs: Inputs = {}) =>
    settings.push(<details key={`command-${action.id}`}><summary>{en.command}</summary><code>{action.command(inputs)}</code></details>);
  const blocked = (key: string) => notes.push(<p key={key} role="status">{text.airgappedDisabled}</p>);
  // The Ask anchor of each card's own buttons; the generator reads these literals.
  const anchors: Record<string, ReturnType<typeof askAnchor>> = {
    "searxng.start": askAnchor("sidecars", "searxng.start"),
    "google.start": askAnchor("sidecars", "google.start"),
    "google.stop": askAnchor("sidecars", "google.stop"),
    "images.start": askAnchor("sidecars", "images.start"),
    "images.stop": askAnchor("sidecars", "images.stop"),
    "voice.start": askAnchor("sidecars", "voice.start"),
    "voice.stop": askAnchor("sidecars", "voice.stop"),
    "codex.start": askAnchor("sidecars", "codex.start"),
    "codex.stop": askAnchor("sidecars", "codex.stop"),
    "code.setup": askAnchor("sidecars", "code.setup"),
    "docs.setup": askAnchor("sidecars", "docs.setup"),
    "desktop.install": askAnchor("sidecars", "desktop.install"),
  };
  const plain = (slot: Slot, action: Action, label: string, inputs: Inputs = {}) => add(slot,
    <button key={slot} {...anchors[action.id]} type="button" data-admin-control={`sidecar-${id}-${slot}`} disabled={isDisabled(action.id)}
      onClick={() => triggerAction(action, inputs)}>{label}</button>, action.id);
  const relabelled = (action: Action, label: string, inputs: Inputs = {}, effectOverride?: (node: string, inputs: Inputs) => string) => add("restart",
    <button key="restart" type="button" data-admin-control={`sidecar-${id}-restart`} disabled={isDisabled(action.id)}
      onClick={() => triggerAction(action, inputs, { labelOverride: label, ...(effectOverride ? { effectOverride } : {}) })}>{label}</button>, action.id);
  const stopThenStart = (start: Action, stop: Action, c: { restartLabel: string; restartEffect: (node: string, inputs: Inputs) => string }) => add("restart",
    <button key="restart" type="button" data-admin-control={`sidecar-${id}-restart`}
      disabled={isDisabled(stop.id) || isDisabled(start.id)}
      onClick={() =>
        card?.running
          ? triggerAction(stop, {}, {
              labelOverride: c.restartLabel,
              effectOverride: c.restartEffect,
              afterAction: { node: node.id, action: start.id, inputs: {} },
            })
          : triggerAction(start, {}, { labelOverride: c.restartLabel })
      }>{c.restartLabel}</button>, stop.id, start.id);

  switch (id) {
    case "searxng": {
      const start = actionsById.get("searxng.start");
      const c = text.cards.searxng;
      if (start) { plain("start", start, c.startLabel); relabelled(start, c.restartLabel); commandOf(start); }
      if (airgapped) blocked("net");
      break;
    }
    case "google": case "voice": case "codex": {
      const start = actionsById.get(`${id}.start`);
      const stop = actionsById.get(`${id}.stop`);
      const c = text.cards[id];
      if (start) plain("start", start, c.startLabel);
      if (stop) plain("stop", stop, c.stopLabel);
      if (start && stop) stopThenStart(start, stop, c);
      if (start) commandOf(start);
      if (id !== "codex" && airgapped) blocked("net");
      break;
    }
    case "images": {
      const start = actionsById.get("images.start");
      const stop = actionsById.get("images.stop");
      const c = text.cards.images;
      const startInputs: Inputs = { noSiglip };
      if (start) settings.push(<label key="siglip">
        <input {...askAnchor("sidecars", "images.start.noSiglip")} type="checkbox" checked={noSiglip} onChange={event => setNoSiglip(event.target.checked)} />
        {text.noSiglipField}
      </label>);
      if (start) plain("start", start, c.startLabel, startInputs);
      if (stop) plain("stop", stop, c.stopLabel);
      if (start) relabelled(start, c.restartLabel, startInputs, c.restartEffect);
      if (start) commandOf(start, startInputs);
      if (airgapped) blocked("net");
      break;
    }
    case "code": case "docs": {
      const setup = actionsById.get(`${id}.setup`);
      const c = text.cards[id];
      if (setup) { plain("setup", setup, c.setupLabel); relabelled(setup, c.restartLabel); commandOf(setup); }
      if (airgapped) blocked("net");
      break;
    }
    case "desktop": {
      const install = actionsById.get("desktop.install");
      const c = text.cards.desktop;
      const typed = install && nodeCommand(install);
      if (install && typed) {
        add("install", <NodeCommand key="install" action={install} label={c.installLabel} node={node} command={typed} />, install.id);
      } else if (install) { plain("install", install, c.installLabel); relabelled(install, c.restartLabel); commandOf(install); }
      if (airgapped) blocked("net");
      break;
    }
  }
  const lead = sidecarPrimarySlot(buttons.map(entry => entry.slot), Boolean(card?.running));
  const primary = buttons.find(entry => entry.slot === lead);
  const others = buttons.filter(entry => entry !== primary);

  return (
    <section key={id} className="admin-sidecar-card" aria-label={meta.title} data-sidecar={id}>
      <h3>{meta.title}</h3>
      <dl>
        <dt>{text.runningLabel}</dt><dd>{runningText(card, id)}</dd>
        <dt>{text.memoryLabel}</dt>
        <dd>{card ? formatMemoryBytes(card.memoryBytes, id, card.running) : text.unavailable}</dd>
      </dl>
      {primary?.element}
      {primary?.net && notes}
      {message && <p role="status">{message}</p>}
      <details className="admin-sidecar-more">
        <summary>{text.moreLabel(meta.title)}</summary>
        <p>{meta.description}</p>
        <dl>
          <dt>{text.enabledLabel}</dt><dd>{enabledText(card, id)}</dd>
          <dt>{text.settingsLabel}</dt>
          <dd>{card ? describeSettings(card) : text.unavailable}</dd>
        </dl>
        {others.map(entry => entry.element)}
        {!primary?.net && notes}
        {settings}
      </details>
    </section>
  );
}
