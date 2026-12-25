// The trusted confirmation surface. Every word on the card comes from this installation's catalogue
// (Action.label, Action.effect, field labels), its node list and the primary's review; the model's
// text is never shown here. A change runs only after the page's own Confirmation, with the phrase the
// primary named typed by the administrator, through the action port, once.
import { useEffect, useMemo, useRef, useState } from "react";
import { Confirmation, Once } from "../ActionForm";
import { en } from "../english";
import { AskModeUnknownError, needsStepUp, type Action, type AdminTransport, type Inputs, type NodeInfo, type Request, type Session } from "../transport";
import type { AskActionPort, AskProposal, AskTicket } from "./port";
import { pageFields, resolveProposal, reviewRows } from "./resolve";
import { screenText, type ProposalState } from "./session";
import { isolate, mark, type AskT } from "./text";

const rank: Record<Action["risk"], number> = { read: 0, change: 1, risky: 2, danger: 3 };

/** A cancel the node refused because the ticket was already spent or its run is in flight. */
const submittedAlready = (error: unknown) => {
  const state = error && typeof error === "object" ? (error as { state?: unknown }).state : undefined;
  return state === "used" || state === "running";
};

/**
 * Where the change runs, from the primary's review once there is one: a fleet change lists its frozen
 * members; an account change names the primary even when another node is selected.
 */
export function TargetLine({ ticket, node, selected = node.id, t }: { ticket?: AskTicket; node: NodeInfo; selected?: string; t: AskT }) {
  const members = ticket?.target.scope === "fleet" ? ticket.target.members ?? [] : [];
  if (ticket?.target.scope === "fleet") {
    return <div className="ask-target" data-testid="ask-review-target" data-scope="fleet">
      <p>{t("admin.ask.review.fleet", { count: members.length })}</p>
      <ul>{members.map(member => <li key={member.id}><bdi>{member.name}</bdi></li>)}</ul>
    </div>;
  }
  const name = ticket ? ticket.target.name : node.name;
  return <div className="ask-target" data-testid="ask-review-target" data-scope={ticket?.target.scope ?? "node"}
    data-target={ticket ? ticket.target.id : node.id}>
    <p>{isolate(t("admin.ask.review.target", { node: mark }), name)}</p>
    {ticket?.target.scope === "primary" && ticket.target.id !== selected
      && <p className="ask-note">{isolate(t("admin.ask.review.primary", { node: mark }), name)}</p>}
  </div>;
}

export function AskReview({ proposal, state, outcome, words, transport, session, actions, t, onState, onSubmitting, openArea, openJob }: {
  proposal: AskProposal; state: ProposalState; outcome?: string; words: string; transport: AdminTransport; session: Session;
  actions?: AskActionPort; t: AskT; onState(next: "discarded" | "done", outcome?: string): void;
  onSubmitting?(submitting: boolean): void;
  openArea(area: string, node: string): void; openJob(id: string): void;
}) {
  const resolved = useMemo(() => resolveProposal(transport, proposal), [transport, proposal]);
  const [ticket, setTicket] = useState<AskTicket>();
  const [checking, setChecking] = useState(false);
  const [refused, setRefused] = useState(false);
  const [stepUp, setStepUp] = useState(false);
  const [result, setResult] = useState<{ summary: string; node: string; job?: string; undo?: AskProposal; failed?: boolean }>();
  const [once, setOnce] = useState<Record<string, string>>();
  const [undo, setUndo] = useState<AskProposal>();
  const [submitting, noteSubmitting] = useState(false);
  const setSubmitting = (now: boolean) => { noteSubmitting(now); onSubmitting?.(now); };
  const [cancelling, setCancelling] = useState<"pending" | "failed">();
  // The node's mode could not be read before a review or a run: nothing was sent; the card stays to try again.
  const [unreached, setUnreached] = useState(false);
  const running = useRef(false);

  // A newer question, page or node ended this proposal: give its open ticket back to the primary.
  const open = useRef<AskTicket>(undefined);
  open.current = ticket;
  const issued = useRef(false);
  if (ticket) issued.current = true;
  // The cancel is awaited: a ticket already spent or running is reported as submitted, any other refusal
  // stays visible as "not confirmed"; it is never taken as cancelled.
  const [released, setReleased] = useState<"failed">();
  const release = useRef<(held: AskTicket) => Promise<void>>(undefined);
  release.current = async (held: AskTicket) => {
    if (!actions?.cancel) return;
    try {
      await actions.cancel(held);
    } catch (error) {
      if (submittedAlready(error)) onState("done", t("admin.ask.review.alreadySubmitted"));
      else setReleased("failed");
    }
  };
  useEffect(() => {
    if ((state === "discarded" || state === "stale") && open.current && !running.current) {
      const held = open.current;
      setTicket(undefined);
      void release.current?.(held);
    } else if ((state === "discarded" || state === "stale") && !issued.current && proposal.review && actions?.discard) {
      // A card ended before its ticket ends the conversation's review too: its id never issues one later.
      void end.current?.();
    }
  }, [state, actions, proposal]);
  // The review is taken as ended only once the primary acknowledged it (x2-secrev-1473 round 5): a failure
  // keeps a retry on the card, never a card that reads discarded while its review is still open.
  const ending = useRef(false);
  const end = useRef<(intent?: boolean) => Promise<boolean>>(undefined);
  end.current = async (intent) => {
    const id = proposal.review?.id;
    if (!id || !actions?.discard || issued.current) return true;
    if (ending.current) return false;
    ending.current = true;
    try {
      if (intent) await actions.discard(id, true);
      else await actions.discard(id);
      issued.current = true;
      setReleased(undefined);
      return true;
    } catch {
      setReleased("failed");
      return false;
    } finally { ending.current = false; }
  };

  if (undo) {
    return <AskReview proposal={undo} state="open" words={words} {...{ transport, session, actions, t, openArea, openJob }}
      onState={next => { if (next === "discarded") setUndo(undefined); }} />;
  }
  if (result) {
    const undoProposal = result.undo;
    return <div className="ask-result" role="status" data-testid="ask-result" data-failed={result.failed || undefined}>
      <p>{t("admin.ask.review.result", { node: result.node, summary: result.summary })}</p>
      {result.job && <button type="button" onClick={() => openJob(result.job!)}>{t("admin.ask.review.openJob")}</button>}
      {undoProposal && <button type="button" data-testid="ask-undo" onClick={() => setUndo(undoProposal)}>
        {t("admin.ask.review.undo")}</button>}
      {once && <Once values={once} close={() => setOnce(undefined)} />}
    </div>;
  }
  if (state === "done") return <p className="ask-result" data-testid="ask-result">{outcome}</p>;
  const unconfirmed = released && <p className="ask-note" role="status" data-testid="ask-review-cancelling">
    {t("admin.ask.review.cancelFailed")}
    {!issued.current && proposal.review && <button type="button" data-testid="ask-review-retry-discard"
      onClick={() => void end.current?.()}>{t("admin.ask.review.discard")}</button>}</p>;
  if (state === "stale") return <><p className="ask-note" data-testid="ask-review-stale">{t("admin.ask.review.stale")}</p>{unconfirmed}</>;
  if (state === "discarded") return <><p className="ask-note" data-testid="ask-review-discarded">{t("admin.ask.review.discarded")}</p>
    {unconfirmed}</>;
  if (!resolved.ok || refused) {
    const area = resolved.action?.area;
    const nodeId = resolved.node?.id;
    return <div className="ask-note" data-testid="ask-unavailable">
      <p>{t(!resolved.ok && resolved.reason === "secret" ? "admin.ask.review.secretField"
        : !resolved.ok && resolved.reason === "inputs" ? "admin.ask.review.noMatch" : "admin.ask.review.blocked")}</p>
      {area && nodeId && <button type="button" onClick={() => openArea(area, nodeId)}>{t("admin.ask.review.onPage")}</button>}
    </div>;
  }
  const { action, node, inputs } = resolved;
  // The primary's resolved risk decides; the card never shows less than the page would.
  const risk = ticket && rank[ticket.risk] > rank[resolved.risk] ? ticket.risk : resolved.risk;
  // The change runs where the primary's review put it (the primary for account changes), never elsewhere.
  const target = ticket ? { ...node, id: ticket.target.id, name: ticket.target.name } : node;
  const fields = [...new Set([...pageFields(action), ...(ticket?.pageInputs ?? [])])].filter(name => Object.hasOwn(action.inputs, name));

  /** Cancel stays pending until the node acknowledges it; a ticket already spent or running is reported, not hidden. */
  async function discard() {
    if (running.current || cancelling === "pending") return;
    const held = ticket;
    if (!held && proposal.review && actions?.discard && !issued.current) {
      // Before its ticket: the card reads discarded only after the primary ended its review; a failure
      // leaves the card open with the Discard button live (x2-secrev-1473 round 5).
      setCancelling("pending");
      const ended = await end.current?.(true);
      setReleased(undefined);
      if (!ended) {
        setCancelling("failed");
        return;
      }
      setCancelling(undefined);
    }
    if (!held || !actions?.cancel) {
      setTicket(undefined);
      setStepUp(false);
      onState("discarded");
      return;
    }
    setCancelling("pending");
    try {
      await actions.cancel(held, proposal.review?.id);
      setCancelling(undefined);
      setTicket(undefined);
      setStepUp(false);
      onState("discarded");
    } catch (error) {
      if (submittedAlready(error)) {
        setCancelling(undefined);
        setTicket(undefined);
        const summary = t("admin.ask.review.alreadySubmitted");
        setResult({ summary, node: target.name });
        onState("done", summary);
      } else {
        setCancelling("failed");
      }
    }
  }

  async function review() {
    if (!actions || checking || running.current) return;
    setChecking(true);
    try {
      setUnreached(false);
      const answer = await actions.review(proposal, words);
      if ("refused" in answer) setRefused(true);
      else setTicket(answer);
    } catch (error) {
      if (error instanceof AskModeUnknownError) setUnreached(true);
      else setRefused(true);
    } finally { setChecking(false); }
  }

  async function run(current: AskTicket, proof: string, typed?: string, collected?: Inputs) {
    // One submission per confirmation: a second click or a retry never sends again.
    if (running.current || !actions) return;
    running.current = true;
    setSubmitting(true);
    const needsProof = stepUp || current.stepUp === true || risk === "danger";
    try {
      // Revalidate at submission: the node, the action and the inputs must still resolve.
      const again = resolveProposal(transport, proposal);
      if (!again.ok || again.action.id !== action.id || again.node.id !== node.id) {
        running.current = false;
        setSubmitting(false);
        setTicket(undefined);
        onState("discarded");
        void release.current?.(current);
        return;
      }
      // Page-collected secrets and files join the reviewed inputs; the request goes to the reviewed target.
      const request: Request = { action: action.id, node: current.target.id, inputs: { ...inputs, ...pickFields(collected, fields) } };
      const answer = await actions.execute(request, current, typed, needsProof ? proof : undefined);
      if (needsStepUp(answer)) {
        // Nothing ran: ask for the password in the same dialog; a refusal after a proof is a failure.
        if (needsProof) throw new Error("refused");
        running.current = false;
        setSubmitting(false);
        setStepUp(true);
        return;
      }
      const summary = screenText(answer.summary).text || en.failed;
      setTicket(undefined);
      setResult({ summary, node: target.name, job: answer.job, undo: current.undo });
      if (answer.once) setOnce(answer.once);
      onState("done", t("admin.ask.review.result", { node: target.name, summary }));
      setSubmitting(false);
    } catch (error) {
      if (error instanceof AskModeUnknownError) {
        // Nothing went out: the ticket stays and the same confirmation can be tried again.
        running.current = false;
        setSubmitting(false);
        setUnreached(true);
        return;
      }
      setSubmitting(false);
      setTicket(undefined);
      setResult({ summary: en.failed, node: target.name, failed: true });
      onState("done", t("admin.ask.review.result", { node: target.name, summary: en.failed }));
    }
  }

  const riskText = risk === "danger" ? t("admin.ask.review.danger")
    : risk === "risky" ? t("admin.ask.review.risky") : t("admin.ask.review.change");
  // Only the primary names a phrase to type; the box never invents one.
  const phrase = ticket?.confirm?.phrase;
  const titleId = `ask-review-${action.id.replace(/[^a-z0-9]/gi, "-")}`;
  return <section className="ask-review" data-risk={risk} aria-labelledby={titleId} data-testid="ask-review"
    data-action={action.id} data-node={node.id} data-inputs={JSON.stringify(inputs)} aria-busy={checking || undefined}>
    <h3 id={titleId}>{t("admin.ask.review.title")}</h3>
    <p className="ask-review-action"><b>{action.label}</b></p>
    <TargetLine ticket={ticket} node={node} selected={proposal.node} t={t} />
    <p>{action.effect(target.name, inputs)}</p>
    {reviewRows(action, inputs).length > 0 && <dl>{reviewRows(action, inputs).map(([label, value]) =>
      <div key={label}><dt>{label}</dt><dd><bdi>{value}</bdi></dd></div>)}</dl>}
    <p className="ask-risk">{riskText}</p>
    <div className="ask-review-buttons">
      {actions
        ? <button type="button" className="primary" data-testid="ask-review-open" disabled={checking} onClick={() => void review()}>
            {t("admin.ask.review.confirm")}</button>
        : <button type="button" data-testid="ask-review-page" onClick={() => openArea(action.area, node.id)}>
            {t("admin.ask.review.onPage")}</button>}
      <button type="button" data-testid="ask-review-cancel" disabled={submitting || cancelling === "pending"} onClick={() => void discard()}>
        {t("admin.ask.review.discard")}</button>
    </div>
    {cancelling && <p className="ask-note" role="status" data-testid="ask-review-cancelling">
      {t(cancelling === "pending" ? "admin.ask.review.cancelling" : "admin.ask.review.cancelFailed")}</p>}
    {unreached && <p className="ask-note" role="status" data-testid="ask-review-unreached">{t("admin.ask.review.modeUnknown")}</p>}
    <p className="ask-note">{t("admin.ask.review.noChatConfirm")}</p>
    {ticket && <Confirmation action={action} inputs={inputs} node={target} accounts={session.accounts}
      stepUp={stepUp || ticket.stepUp === true} box busy={submitting || cancelling === "pending"} fields={fields}
      typed={phrase === undefined ? undefined : { label: t("admin.ask.review.typeNode", { node: phrase }), phrase }}
      close={() => void discard()}
      confirm={(proof, typed, collected) => void run(ticket, proof, typed, collected)} />}
  </section>;
}

/** Only the page-collected fields, and only when they were filled. */
function pickFields(collected: Inputs | undefined, fields: readonly string[]): Inputs {
  const picked: Inputs = {};
  for (const name of fields) if (collected?.[name] !== undefined) picked[name] = collected[name];
  return picked;
}
