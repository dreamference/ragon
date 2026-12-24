import { askAnchor } from "../../ask/anchors";
import { Confirmation, OnceValueRow, submit } from "../../ActionForm";
import type { Action, AdminTransport, NodeInfo, Session } from "../../transport";
import { parseRootHelperStatus } from "../host/host";
import { createElement as h, useEffect, useState } from "react";
import { POWER_COMMANDS, powerRefusal, requestPower, type PowerKind, type PowerState } from "./powerFlow";
import { powerText } from "./text";

/** The Power page body: the three buttons, the force box and the last answer. Behaviour lives in powerFlow. */
export function PowerBody(props: { node: string; allowed?: { reboot: boolean; shutdown: boolean }; state: PowerState | null; force: boolean; onForce: (on: boolean) => void; onReboot: () => void; onShutdown: () => void }) {
  const { state } = props;
  return h("section", { className: "admin-power" },
    h("h2", null, powerText.title),
    h("p", null, powerText.cuts),
    h("label", null, h("input", { type: "checkbox", ...askAnchor("services", "services.power-force"), "data-admin-control": "power.force", checked: props.force, onChange: (e: { target: { checked: boolean } }) => props.onForce(e.target.checked) }), ` ${powerText.force}`),
    props.force ? h("p", null, powerText.forceNote) : null,
    h("button", { ...askAnchor("services", "node.reboot"), "data-admin-control": "power.reboot", disabled: props.allowed && !props.allowed.reboot, onClick: props.onReboot }, powerText.reboot),
    h("button", { ...askAnchor("services", "node.shutdown"), "data-admin-control": "power.shutdown", disabled: props.allowed && !props.allowed.shutdown, onClick: props.onShutdown }, powerText.shutdown),
    state && "line" in state ? h("p", { role: "status" }, state.line) : null);
}

type PowerProps = { node: NodeInfo; session: Session; transport: AdminTransport; openJob(id: string): void };

export function PowerPage(props: PowerProps) {
  const { node, transport } = props;
  const actions = transport.catalogue(node.id);
  const restart = actions.find(a => a.id === "services.restart");
  const [services, setServices] = useState<string[]>([]);
  useEffect(() => {
    let active = true;
    if (restart) {
      const read = transport.fetchPicks?.(node.id, "node.services") ?? Promise.resolve(transport.picks(node.id, "node.services"));
      void read.then(list => { if (active) setServices(list); }).catch(() => { if (active) setServices([]); });
    }
    return () => { active = false; };
  }, [node.id, transport, restart?.id]);
  return <>
    {restart && <ServiceRestart {...props} action={restart} services={services} />}
    {actions.some(a => a.id === "node.reboot" || a.id === "node.shutdown")
      ? <MachinePower {...props} /> : <PowerCommands node={node.name} />}
  </>;
}

/** The two commands to type on the node, where the web server does not run them itself. */
export const PowerCommands = ({ node }: { node: string }) => <section className="admin-power">
  <h2>{powerText.title}</h2>
  <p>{powerText.cuts} {powerText.onTheNode(node)}</p>
  <OnceValueRow label={powerText.reboot} value={POWER_COMMANDS.reboot} />
  <OnceValueRow label={powerText.shutdown} value={POWER_COMMANDS.shutdown} />
</section>;

function ServiceRestart({ action, services, node, session, transport, openJob }: PowerProps & { action: Action; services: string[] }) {
  const [service, setService] = useState("");
  const [confirm, setConfirm] = useState<"review" | "proof">();
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const inputs = { node: node.id, service };
  async function send(proof: string) {
    if (!confirm || busy || !services.includes(service)) return;
    const needsProof = confirm === "proof";
    setConfirm(undefined);
    setBusy(true);
    try {
      const result = await submit(transport, { action: action.id, node: node.id, inputs }, needsProof ? proof : undefined);
      if ("stepUp" in result) {
        if (needsProof) throw Error();
        setConfirm("proof");
      } else {
        setNote(result.summary);
        if (result.ok !== false && !result.greyed && result.job) openJob(result.job);
      }
    } catch { setNote(powerText.failed); }
    finally { setBusy(false); }
  }
  return <section>
    <label>{powerText.service}<select {...askAnchor("services", "services.restart.service")} data-admin-control="power.service" value={service} onChange={event => setService(event.target.value)}>
      <option value="">{powerText.chooseService}</option>
      {services.map(name => <option key={name}>{name}</option>)}
    </select></label>
    <button {...askAnchor("services", "services.restart")} data-admin-control="power.restart" disabled={busy || !services.includes(service)} onClick={() => setConfirm("review")}>{powerText.restart}</button>
    {note && <p role="status">{note}</p>}
    {confirm && <Confirmation {...{ action, node, inputs }} accounts={session.accounts} stepUp={confirm === "proof"}
      close={() => setConfirm(undefined)} confirm={proof => void send(proof)} />}
  </section>;
}

function MachinePower({ node, session, transport, openJob }: PowerProps) {
  const [helper, setHelper] = useState<boolean>();
  const [force, setForce] = useState(false);
  const [pending, setPending] = useState<PowerKind>();
  const [busy, setBusy] = useState(false);
  const [state, setState] = useState<PowerState | null>(null);
  const actions = transport.catalogue(node.id);
  useEffect(() => {
    let active = true;
    async function probe() {
      if (!transport.catalogue(node.id).some(a => a.id === "host.root-helper.status")) return false;
      const result = parseRootHelperStatus(await transport.read(node.id, "host.root-helper.status", {}));
      return !!result?.works && result.installed && result.safe && result.current && result.verbs.includes("power");
    }
    void probe().catch(() => false).then(ready => { if (active) setHelper(ready); });
    return () => { active = false; };
  }, [node.id, transport]);
  const action = actions.find(a => pending && a.id === `node.${pending}`);
  const allowed = (kind: PowerKind) => !!helper && !busy && actions.some(a => a.id === `node.${kind}` && a.risk === "danger");
  const jobs = (target: string) => transport.runningJobs ? transport.runningJobs(target) : Promise.reject(Error());
  const review = async (kind: PowerKind) => {
    if (!allowed(kind)) return;
    setBusy(true);
    try {
      const blocked = await powerRefusal(jobs, node.id, force);
      setState(blocked);
      if (!blocked) setPending(kind);
    } finally { setBusy(false); }
  };
  const send = async (proof: string) => {
    if (!pending || !allowed(pending) || !proof) return;
    setBusy(true);
    setPending(undefined);
    try {
      setState(await requestPower({
        jobs,
        services: async () => [],
        call: async request => {
          const result = await submit(transport, request, proof);
          if ("stepUp" in result || result.ok === false || result.greyed) throw Error();
          if (result.job) openJob(result.job);
          return result;
        },
      }, node.id, pending, force));
    } finally { setBusy(false); }
  };
  return <><PowerBody node={node.name} state={state} force={force} onForce={setForce}
    allowed={{ reboot: allowed("reboot"), shutdown: allowed("shutdown") }}
    onReboot={() => void review("reboot")} onShutdown={() => void review("shutdown")} />
    {helper === false && <p>{powerText.helperRequired}</p>}
    {action && <Confirmation action={action} node={node} accounts={session.accounts}
      inputs={{ name: node.id, force }} close={() => setPending(undefined)} confirm={proof => void send(proof)} />}
  </>;
}
