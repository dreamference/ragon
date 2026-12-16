import { ActionForm, Confirmation, submit } from "../../ActionForm";
import type { AdminTransport, NodeInfo, Request, Session } from "../../transport";
import { parseRootHelperStatus } from "../host/host";
import { createElement as h, useEffect, useState } from "react";
import { requestPower, type PowerKind, type PowerState } from "./powerFlow";
import { powerText } from "./text";

/** The Power page body: the three buttons, the force box and the last answer. Behaviour lives in powerFlow. */
export function PowerBody(props: { node: string; allowed?: { reboot: boolean; shutdown: boolean }; state: PowerState | null; force: boolean; onForce: (on: boolean) => void; onReboot: () => void; onShutdown: () => void }) {
  const { state } = props;
  return h("section", { className: "admin-power" },
    h("h2", null, powerText.title),
    h("p", null, powerText.cuts),
    h("label", null, h("input", { type: "checkbox", "data-admin-control": "power.force", checked: props.force, onChange: (e: { target: { checked: boolean } }) => props.onForce(e.target.checked) }), ` ${powerText.force}`),
    props.force ? h("p", null, powerText.forceNote) : null,
    h("button", { "data-admin-control": "power.reboot", disabled: props.allowed && !props.allowed.reboot, onClick: props.onReboot }, powerText.reboot),
    h("button", { "data-admin-control": "power.shutdown", disabled: props.allowed && !props.allowed.shutdown, onClick: props.onShutdown }, powerText.shutdown),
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
  const bind = (request: Request): Request => ({ ...request, inputs: { ...request.inputs, node: node.id } });
  return <>
    {restart && <ActionForm {...props} action={{ ...restart, inputs: { service: restart.inputs.service } }}
      transport={{ ...transport, picks: () => services, run: (r, token) => transport.run(bind(r), token),
        stepUp: (r, proof) => transport.stepUp(bind(r), proof) }} />}
    {actions.some(a => a.id === "node.reboot" || a.id === "node.shutdown") && <MachinePower {...props} />}
  </>;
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
  const send = async (proof: string) => {
    if (!pending || !allowed(pending) || !proof) return;
    setBusy(true);
    setPending(undefined);
    try {
      setState(await requestPower({
        jobs: async target => {
          if (!transport.runningJobs) throw Error();
          return transport.runningJobs(target);
        },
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
    onReboot={() => setPending("reboot")} onShutdown={() => setPending("shutdown")} />
    {helper === false && <p>{powerText.helperRequired}</p>}
    {action && <Confirmation action={action} node={node} accounts={session.accounts}
      inputs={{ name: node.id, force }} close={() => setPending(undefined)} confirm={proof => void send(proof)} />}
  </>;
}
