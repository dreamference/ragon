import { useRef, useState } from "react";
import { Dialog, Once } from "../ActionForm";
import { en } from "../english";
import type { Action, AdminTransport, AskReview, AskReviewRequest, Inputs } from "../transport";
import {
  askEffectText,
  askReady,
  createAskConfirmFlow,
  validUploadFile,
  type AskConfirmPhase,
  type AskOutcome,
} from "./askActions";
import { askActionsText as t } from "./english";

/** The trusted review card for an action the box asked for: target (including frozen fleet members) and effect come exclusively from the primary's review and the page's own catalogue entry, never from the model or unreviewed proposal. */
export function AskConfirm({ proposal, review, action, accounts, transport, openJob, done }: {
  proposal: AskReviewRequest; review: AskReview; action: Action; accounts: boolean; transport: AdminTransport;
  openJob(id: string): void; done(outcome: AskOutcome): void;
}) {
  const [typed, setTyped] = useState("");
  const [proof, setProof] = useState("");
  const [values, setValues] = useState<Inputs>({});
  const [required, setRequired] = useState(review.stepUp);
  const [phase, setPhase] = useState<AskConfirmPhase>("idle");
  const [note, setNote] = useState("");
  const [once, setOnce] = useState<{ values: Record<string, string>; outcome: AskOutcome }>();
  const flowRef = useRef<ReturnType<typeof createAskConfirmFlow> | null>(null);
  if (!flowRef.current) {
    flowRef.current = createAskConfirmFlow({
      transport,
      proposal,
      review,
      actionLabel: action.label,
      openJob,
      done,
      onStepUp: () => {
        setRequired(true);
        setProof("");
      },
      onOnce: (onceValues, outcome) => setOnce({ values: onceValues, outcome }),
      onNote: setNote,
      onPhase: setPhase,
    });
  }
  const name = review.target.name;
  const members = review.target.members ?? [];
  const locked = phase !== "idle";
  const ready = !locked && askReady(review, typed, values, required ? proof : undefined, action.inputs);
  const nodeProof = review.stepUpKind === "nodeName" || !accounts;

  function requestDismiss() {
    if (flowRef.current?.phase !== "idle") return;
    void flowRef.current.cancel();
  }

  if (once) return <Once values={once.values} close={() => done(once.outcome)} />;
  return <Dialog title={t.title(action.label)} close={requestDismiss}>
    <p>{askEffectText(review, action, transport)}</p>
    {review.target.scope === "primary"
      ? <p>{t.onPrimary(name)}</p>
      : review.target.scope === "fleet"
        ? <>
          <p>{t.onFleet(members.length, members.map(member => member.name).join(", "))}</p>
          {members.length > 0 && <ul data-testid="ask-fleet-members">{members.map(member =>
            <li key={member.id}>{member.name} ({member.id})</li>)}</ul>}
        </>
        : <p>{t.onNode(name)}</p>}
    {review.cuts && <p>{en.disconnect(name)}</p>}
    <form onSubmit={event => {
      event.preventDefault();
      if (ready) void flowRef.current?.confirm(typed, values, required ? proof : undefined);
    }}>
      {review.pageInputs.map(({ field, required: needed }) => {
        const kind = String(action.inputs[field]?.kind ?? "secret");
        const upload = /^upload:([^:]+):(\d+)\??$/.exec(kind);
        const label = t.pageOnly(action.inputs[field]?.label ?? field);
        return <label key={field}>{label}
          {upload
            ? <input type="file" required={needed} accept={upload[1] === "json" ? ".json,application/json" : undefined} onChange={event => {
              const file = event.target.files?.[0];
              const ok = !file || validUploadFile(kind, file);
              event.target.setCustomValidity(!ok ? en.uploadLimit(Number(upload[2])) : "");
              setValues(previous => {
                const next = { ...previous };
                if (file && ok) next[field] = file;
                else delete next[field];
                return next;
              });
            }} />
            : <input type="password" required={needed} autoComplete="off" maxLength={1024} value={String(values[field] ?? "")}
              onChange={event => setValues(previous => ({ ...previous, [field]: event.target.value }))} />}
        </label>;
      })}
      {review.confirm && <label>{review.confirm.kind === "object" ? t.typeObject(review.confirm.phrase) : t.typeNode(review.confirm.phrase)}
        <input type="text" required autoComplete="off" spellCheck={false} disabled={locked} value={typed} onChange={event => setTyped(event.target.value)} /></label>}
      {required && <label>{nodeProof ? en.nameCheck(name) : en.password}
        <input required type={nodeProof ? "text" : "password"} autoComplete="off" disabled={locked} value={proof} onChange={event => setProof(event.target.value)} /></label>}
      <button type="button" disabled={locked} onClick={requestDismiss}>{en.cancel}</button>
      <button disabled={!ready}>{en.page(action.label, name)}</button>
    </form>
    {phase === "cancelling" && <p role="status">{t.cancelling}</p>}
    {note && <p role="status">{note}</p>}
  </Dialog>;
}
