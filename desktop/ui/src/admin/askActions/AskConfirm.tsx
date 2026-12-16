import { useState } from "react";
import { Dialog, Once } from "../ActionForm";
import { en } from "../english";
import type { Action, AdminTransport, AskReview, AskReviewRequest, Inputs } from "../transport";
import { askReady, confirmAsked, type AskOutcome } from "./askActions";
import { askActionsText as t } from "./english";

/** The trusted review card for an action the box asked for: target and effect from the primary's review and the page's own catalogue entry, never from the model. */
export function AskConfirm({ proposal, review, action, accounts, transport, openJob, done }: {
  proposal: AskReviewRequest; review: AskReview; action: Action; accounts: boolean; transport: AdminTransport;
  openJob(id: string): void; done(outcome: AskOutcome): void;
}) {
  const [typed, setTyped] = useState("");
  const [proof, setProof] = useState("");
  const [values, setValues] = useState<Inputs>({});
  const [required, setRequired] = useState(review.stepUp);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const [once, setOnce] = useState<{ values: Record<string, string>; outcome: AskOutcome }>();
  const name = review.target.name;
  const ready = !busy && askReady(review, typed, values, required ? proof : undefined);
  const nodeProof = review.stepUpKind === "nodeName" || !accounts;
  function cancel() {
    void transport.askCancel?.(review.ticket).catch(() => {});
    done({ ok: false, summary: t.cancelled });
  }
  async function confirm() {
    setBusy(true);
    try {
      const answer = await confirmAsked(transport, proposal, review, typed, values, required ? proof : undefined, t.undoWords(action.label));
      if ("stepUp" in answer) {
        // Nothing ran: the primary asks for the proof in this same card.
        setRequired(true);
        setProof("");
        return;
      }
      if (answer.outcome.refused === "ask_confirm") {
        setNote(answer.outcome.summary);
        return;
      }
      if (answer.outcome.job) openJob(answer.outcome.job);
      if (answer.once) setOnce({ values: answer.once, outcome: answer.outcome });
      else done(answer.outcome);
    } catch {
      setNote(en.failed);
    } finally {
      setBusy(false);
    }
  }
  if (once) return <Once values={once.values} close={() => done(once.outcome)} />;
  return <Dialog title={t.title(action.label)} close={cancel}>
    <p>{action.effect(name, proposal.inputs)}</p>
    <p>{review.target.scope === "primary" ? t.onPrimary(name) : t.onNode(name)}</p>
    {review.cuts && <p>{en.disconnect(name)}</p>}
    <form onSubmit={event => { event.preventDefault(); if (ready) void confirm(); }}>
      {review.pageInputs.map(({ field, required: needed }) => {
        const kind = String(action.inputs[field]?.kind ?? "secret");
        const label = t.pageOnly(action.inputs[field]?.label ?? field);
        return <label key={field}>{label}
          {kind.startsWith("upload:")
            ? <input type="file" required={needed} onChange={event => {
              const file = event.target.files?.[0];
              setValues(previous => ({ ...previous, ...(file ? { [field]: file } : {}) }));
            }} />
            : <input type="password" required={needed} autoComplete="off" maxLength={1024} value={String(values[field] ?? "")}
              onChange={event => setValues(previous => ({ ...previous, [field]: event.target.value }))} />}
        </label>;
      })}
      {review.confirm && <label>{review.confirm.kind === "object" ? t.typeObject(review.confirm.phrase) : t.typeNode(review.confirm.phrase)}
        <input type="text" required autoComplete="off" spellCheck={false} value={typed} onChange={event => setTyped(event.target.value)} /></label>}
      {required && <label>{nodeProof ? en.nameCheck(name) : en.password}
        <input required type={nodeProof ? "text" : "password"} autoComplete="off" value={proof} onChange={event => setProof(event.target.value)} /></label>}
      <button type="button" onClick={cancel}>{en.cancel}</button>
      <button disabled={!ready}>{en.page(action.label, name)}</button>
    </form>
    {note && <p role="status">{note}</p>}
  </Dialog>;
}
