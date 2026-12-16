// The trusted confirmation surface. Every word on the card comes from this installation's catalogue
// (Action.label, Action.effect, field labels), its node list and the primary's review; the model's
// text is never shown here. A change runs only after the page's own Confirmation, with the phrase the
// primary named typed by the administrator, through the action port, once.
import { useMemo, useRef, useState } from "react";
import { Confirmation, Once } from "../ActionForm";
import { en } from "../english";
import { needsStepUp, type Action, type AdminTransport, type Request, type Session } from "../transport";
import type { AskActionPort, AskProposal, AskTicket } from "./port";
import { resolveProposal, reviewRows } from "./resolve";
import { screenText, type ProposalState } from "./session";
import { isolate, mark, type AskT } from "./text";

const rank: Record<Action["risk"], number> = { read: 0, change: 1, risky: 2, danger: 3 };

export function AskReview({ proposal, state, outcome, words, transport, session, actions, t, onState, openArea, openJob }: {
  proposal: AskProposal; state: ProposalState; outcome?: string; words: string; transport: AdminTransport; session: Session;
  actions?: AskActionPort; t: AskT; onState(next: "discarded" | "done", outcome?: string): void;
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
  const running = useRef(false);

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
  if (state === "stale") return <p className="ask-note" data-testid="ask-review-stale">{t("admin.ask.review.stale")}</p>;
  if (state === "discarded") return <p className="ask-note" data-testid="ask-review-discarded">{t("admin.ask.review.discarded")}</p>;
  if (!resolved.ok || refused) {
    const area = resolved.action?.area;
    const nodeId = resolved.node?.id;
    return <div className="ask-note" data-testid="ask-unavailable">
      <p>{t(!resolved.ok && resolved.reason === "secret" ? "admin.ask.review.secretField" : "admin.ask.review.blocked")}</p>
      {area && nodeId && <button type="button" onClick={() => openArea(area, nodeId)}>{t("admin.ask.review.onPage")}</button>}
    </div>;
  }
  const { action, node, inputs } = resolved;
  const request: Request = { action: action.id, node: node.id, inputs };
  // The primary's resolved risk decides; the card never shows less than the page would.
  const risk = ticket && rank[ticket.risk] > rank[resolved.risk] ? ticket.risk : resolved.risk;
  const target = ticket ? { ...node, id: ticket.target.id, name: ticket.target.name } : node;

  function dropTicket() {
    if (ticket) void actions?.cancel?.(ticket).catch(() => {});
    setTicket(undefined);
    setStepUp(false);
  }

  async function review() {
    if (!actions || checking || running.current) return;
    setChecking(true);
    try {
      const answer = await actions.review(proposal, words);
      if ("refused" in answer) setRefused(true);
      else setTicket(answer);
    } catch {
      setRefused(true);
    } finally { setChecking(false); }
  }

  async function run(current: AskTicket, proof: string, typed?: string) {
    // One submission per confirmation: a second click or a retry never sends again.
    if (running.current || !actions) return;
    running.current = true;
    const needsProof = stepUp || current.stepUp === true || risk === "danger";
    try {
      // Revalidate at submission: the node, the action and the inputs must still resolve.
      const again = resolveProposal(transport, proposal);
      if (!again.ok || again.action.id !== action.id || again.node.id !== node.id) {
        dropTicket();
        onState("discarded");
        return;
      }
      const answer = await actions.execute(request, current, typed, needsProof ? proof : undefined);
      if (needsStepUp(answer)) {
        // Nothing ran: ask for the password in the same dialog; a refusal after a proof is a failure.
        if (needsProof) throw new Error("refused");
        running.current = false;
        setStepUp(true);
        return;
      }
      const summary = screenText(answer.summary).text || en.failed;
      setTicket(undefined);
      setResult({ summary, node: target.name, job: answer.job, undo: current.undo });
      if (answer.once) setOnce(answer.once);
      onState("done", t("admin.ask.review.result", { node: target.name, summary }));
    } catch {
      setTicket(undefined);
      setResult({ summary: en.failed, node: target.name, failed: true });
      onState("done", t("admin.ask.review.result", { node: target.name, summary: en.failed }));
    }
  }

  const riskText = risk === "danger" ? t("admin.ask.review.danger")
    : risk === "risky" ? t("admin.ask.review.risky") : t("admin.ask.review.change");
  const phrase = ticket?.confirm?.phrase ?? (risk === "risky" || risk === "danger" ? target.name : undefined);
  const titleId = `ask-review-${action.id.replace(/[^a-z0-9]/gi, "-")}`;
  return <section className="ask-review" data-risk={risk} aria-labelledby={titleId} data-testid="ask-review"
    data-action={action.id} data-node={node.id} data-inputs={JSON.stringify(inputs)} aria-busy={checking || undefined}>
    <h3 id={titleId}>{t("admin.ask.review.title")}</h3>
    <p className="ask-review-action"><b>{action.label}</b></p>
    <p>{isolate(t("admin.ask.review.target", { node: mark }), target.name)}</p>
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
      <button type="button" data-testid="ask-review-cancel" onClick={() => { dropTicket(); onState("discarded"); }}>
        {t("admin.ask.review.discard")}</button>
    </div>
    <p className="ask-note">{t("admin.ask.review.noChatConfirm")}</p>
    {ticket && <Confirmation action={action} inputs={inputs} node={target} accounts={session.accounts}
      stepUp={stepUp || ticket.stepUp === true}
      typed={phrase === undefined ? undefined : { label: t("admin.ask.review.typeNode", { node: phrase }), phrase }}
      close={dropTicket}
      confirm={(proof, typed) => void run(ticket, proof, typed)} />}
  </section>;
}
