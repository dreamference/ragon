import { useId, useState } from "react";
import { vetAdminInputs } from "../../../../../shared/policy";
import { askAnchor } from "../../ask/anchors";
import { Help } from "../../help/Help";
import { Confirmation, Once, StepUpRefused, submit, type Refusal } from "../../ActionForm";
import { needsStepUp, type Action, type AdminTransport, type NodeInfo, type Request } from "../../transport";
import { keysText as text } from "./english";
import { ADMIN_KEY_SCOPES, type AdminKeyScope } from "./keys";

export function AdminKeyMintForm({ action, node, transport, onMint }: {
  action: Action;
  node: NodeInfo;
  transport: AdminTransport;
  onMint(): Promise<void>;
}) {
  const expiryHint = useId();
  const [name, setName] = useState("");
  const [scope, setScope] = useState<AdminKeyScope>("read");
  const [actions, setActions] = useState<string[]>([]);
  const [expires, setExpires] = useState("");
  const [pending, setPending] = useState<Request>();
  const [required, setRequired] = useState(false);
  const [refused, setRefused] = useState<Refusal>();
  const [secret, setSecret] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [status, setStatus] = useState("");
  const grantable = transport.adminKeyGrants?.(scope) ?? [];

  async function mint(request: Request, password: string) {
    setPending(undefined);
    setRefused(undefined);
    setBusy(true);
    try {
      const result = await submit(transport, request, password);
      if (needsStepUp(result)) {
        setRequired(true);
        setRefused("proof");
        setPending(request);
        return;
      }
      if (!result.once?.key) throw new Error(text.failed);
      setSecret(result.once.key);
      setName("");
      setActions([]);
      setExpires("");
      setStatus(text.mintCreated);
      try {
        await onMint();
      } catch {
        // Inventory refresh cannot change the confirmed result or its one-time value.
      }
    } catch (error) {
      if (error instanceof StepUpRefused) {
        setRefused(error.reason);
        setPending(request);
      } else {
        setError(text.failed);
      }
    } finally {
      setBusy(false);
    }
  }

  return <section className="admin-action" aria-label={action.label}>
    <form onSubmit={event => {
      event.preventDefault();
      if (busy || pending || secret) return;
      setError("");
      setStatus("");
      const inputs = { name, scope, actions, expires };
      try {
        if (!actions.length || actions.some(id => !grantable.includes(id))) throw new Error(text.mintInvalid);
        vetAdminInputs(action.id, inputs);
      } catch {
        setError(text.mintInvalid);
        return;
      }
      setRequired(false);
      setRefused(undefined);
      setPending({ action: action.id, node: node.id, inputs });
    }}>
      <Help action={action} />
      <label>{action.inputs.name.label}
        <input {...askAnchor("keys", "admin.key.mint.name")} required autoComplete="off" value={name} onChange={event => setName(event.currentTarget.value)} />
      </label>
      <Help action={action} field="name" />
      <label>{text.mintScope}
        <select {...askAnchor("keys", "admin.key.mint.scope")} value={scope} onChange={event => {
          const next = ADMIN_KEY_SCOPES.find(scope => scope === event.currentTarget.value);
          if (next) {
            setScope(next);
            setActions([]);
          }
        }}>
          {ADMIN_KEY_SCOPES.map(scope => <option key={scope}>{scope}</option>)}
        </select>
      </label>
      <Help action={action} field="scope" />
      <label>{action.inputs.actions.label}
        <select {...askAnchor("keys", "admin.key.mint.actions")} multiple required value={actions} onChange={event =>
          setActions(Array.from(event.currentTarget.selectedOptions, option => option.value))}>
          {grantable.map(id => <option key={id}>{id}</option>)}
        </select>
      </label>
      <Help action={action} field="actions" />
      <label>{action.inputs.expires.label}
        <input {...askAnchor("keys", "admin.key.mint.expires")} required autoComplete="off" aria-describedby={expiryHint}
          value={expires} onChange={event => setExpires(event.currentTarget.value)} />
      </label>
      <Help action={action} field="expires" />
      <p id={expiryHint}>{text.mintExpiryHint}</p>
      <button {...askAnchor("keys", "admin.key.mint")} disabled={busy || Boolean(secret) || !grantable.length}>{action.label}</button>
    </form>
    {error && <p role="alert">{error}</p>}
    {status && <p role="status">{status}</p>}
    {pending && <Confirmation {...{ action, node }} inputs={pending.inputs} accounts stepUp={required} refused={refused}
      close={() => setPending(undefined)} confirm={password => void mint(pending, password)} />}
    {secret && <Once values={{ key: secret }} close={() => setSecret(undefined)} />}
  </section>;
}
