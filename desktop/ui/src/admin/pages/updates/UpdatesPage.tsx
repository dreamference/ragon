import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { Confirmation, OnceValueRow, StepUpRefused, submit } from "../../ActionForm";
import { askAnchor } from "../../ask/anchors";
import { en } from "../../english";
import { AdminAnswerError, needsStepUp, type Action, type AdminTransport, type NodeInfo, type Session } from "../../transport";
import { updatesText as text } from "./english";
import { parseRollbackOffer, rollbackInputs, rollbackView, versionNames, withoutVersions, type KeptVersion, type RollbackOffer } from "./updates";

type Shared = { node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void };
type Refused = StepUpRefused["reason"];

/**
 * The way back on one node. `forms` draws the catalogue form, which stays the way on a node that never set up
 * the kept versions.
 */
export function RollbackSection({ action, forms, node, session, transport, openJob }: Shared & {
  action: Action; forms(actions: Action[]): ReactNode;
}) {
  // undefined: not read yet. null: the node has no kept versions.
  const [offer, setOffer] = useState<RollbackOffer | null | undefined>();
  const [failed, setFailed] = useState(false);
  const active = useRef(true);
  useEffect(() => { active.current = true; return () => { active.current = false; }; }, []);
  const asks = transport.catalogue(node.id).some(item => item.id === "host.check");
  const check = useCallback(async () => {
    setOffer(asks ? undefined : null);
    setFailed(false);
    if (!asks) return;
    try {
      const reply = await transport.run({ node: node.id, action: "host.check", inputs: {} });
      if (needsStepUp(reply) || reply.greyed || !reply.fields) throw Error();
      if (active.current) setOffer(parseRollbackOffer(reply.fields));
    } catch { if (active.current) setFailed(true); }
  }, [asks, node.id, transport]);
  useEffect(() => { void check(); }, [check]);

  if (offer === null) return <>{forms([withoutVersions(action)])}</>;
  if (failed) return <Section><p role="status">{text.unknown}</p><CheckAgain check={check} /></Section>;
  if (offer === undefined) return null;
  const view = rollbackView(offer);
  if (view === "nothing") return null;
  if (view === "offer") return <Section>
    <Offer {...{ action, node, session, transport, openJob, offer, check }}
      installed={offer.installed!} previous={offer.previous!} />
  </Section>;
  return <Section><p role="status">{text[view]}</p>{view !== "noPrevious" && <CheckAgain check={check} />}</Section>;
}

const Section = ({ children }: { children: ReactNode }) => <section className="admin-rollback" aria-label={text.heading}>
  <h2>{text.heading}</h2>
  {children}
</section>;

const CheckAgain = ({ check }: { check(): Promise<void> }) =>
  <button {...askAnchor("updates", "updates.rollback-check")} type="button" onClick={() => void check()}>{text.checkAgain}</button>;

function Offer({ action, node, session, transport, openJob, offer, installed, previous, check }: Shared & {
  action: Action; offer: RollbackOffer; installed: KeptVersion; previous: KeptVersion; check(): Promise<void>;
}) {
  const [confirm, setConfirm] = useState<{ stepUp: boolean; refused?: Refused }>();
  const [busy, setBusy] = useState(false);
  // Sent, or refused because the offer is no longer true: the button waits for a new look at the node.
  const [settled, setSettled] = useState(false);
  const [note, setNote] = useState("");
  const [from, to] = versionNames(installed, previous);
  const inputs = rollbackInputs(node.id, installed, previous);

  async function send(proof: string) {
    if (!confirm || busy) return;
    const asked = confirm.stepUp;
    const given = proof || undefined;
    setConfirm(undefined);
    setBusy(true);
    setNote("");
    try {
      const result = await submit(transport, { action: action.id, node: node.id, inputs }, given);
      if (needsStepUp(result)) {
        // Nothing ran: the same dialog asks for the password, or says that it was not accepted.
        setConfirm({ stepUp: true, refused: given === undefined ? undefined : "proof" });
        return;
      }
      setNote(result.summary || text.failed);
      if (result.ok === false || result.greyed) return;
      setSettled(true);
      if (result.job) openJob(result.job);
    } catch (error) {
      if (error instanceof StepUpRefused) {
        setConfirm({ stepUp: asked, refused: error.reason });
        return;
      }
      const why = error instanceof AdminAnswerError ? error.refused : undefined;
      if (why === "stale_confirmation" || why === "confirmation_required") setNote(text.stale);
      else if (why === "rollback_disabled") setNote(text.disabled);
      else if (why === "conflict") setNote(text.conflict);
      else {
        setNote(text.failed);
        return;
      }
      setSettled(true);
    } finally { setBusy(false); }
  }

  // The button has a name of its own, not the action's: Ask leads here and never proposes the rollback itself,
  // because only this page knows the two versions to confirm.
  return <>
    <p>{text.offer(node.name, from, to)}</p>
    {offer.button
      ? <button {...askAnchor("updates", "updates.rollback")} type="button" disabled={busy || settled}
        onClick={() => setConfirm({ stepUp: false })}>{text.button}</button>
      : <><p>{text.command(node.name)}</p><OnceValueRow label={en.command} value={offer.command} /></>}
    {note && <p role="status">{note}</p>}
    {settled && <CheckAgain check={check} />}
    {confirm && <Confirmation action={{ ...action, effect: () => text.effect(node.name, from, to) }} node={node}
      accounts={session.accounts} inputs={inputs} stepUp={confirm.stepUp} refused={confirm.refused} verb={text.button}
      details={<>
        <p>{offer.stops.length ? text.stops(offer.stops.join(", ")) : text.stopsNothing}</p>
        {offer.modelLoads && <p>{text.modelLoads}</p>}
        <p>{text.dataStays}</p>
      </>}
      close={() => setConfirm(undefined)} confirm={proof => void send(proof)} />}
  </>;
}
