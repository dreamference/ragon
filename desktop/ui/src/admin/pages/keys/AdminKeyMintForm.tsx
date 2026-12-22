import { useId, useState } from "react";
import { vetAdminInputs } from "../../../../../shared/policy";
import { Confirmation, Once, submit } from "../../ActionForm";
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
  const [secret, setSecret] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [status, setStatus] = useState("");
  const grantable = transport.adminKeyGrants?.(scope) ?? [];

  async function mint(request: Request, password: string) {
    setPending(undefined);
    setBusy(true);
    try {
      const result = await submit(transport, request, password);
      if (needsStepUp(result) || !result.once?.key) throw new Error(text.failed);
      setSecret(result.once.key);
      setName("");
      setActions([]);
      setExpires("");
      setStatus(text.mintCreated);
      await onMint();
    } catch {
      setError(text.failed);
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
      setPending({ action: action.id, node: node.id, inputs });
    }}>
      <label>{action.inputs.name.label}
        <input required autoComplete="off" value={name} onChange={event => setName(event.currentTarget.value)} />
      </label>
      <label>{text.mintScope}
        <select value={scope} onChange={event => {
          const next = ADMIN_KEY_SCOPES.find(scope => scope === event.currentTarget.value);
          if (next) {
            setScope(next);
            setActions([]);
          }
        }}>
          {ADMIN_KEY_SCOPES.map(scope => <option key={scope}>{scope}</option>)}
        </select>
      </label>
      <label>{action.inputs.actions.label}
        <select multiple required value={actions} onChange={event =>
          setActions(Array.from(event.currentTarget.selectedOptions, option => option.value))}>
          {grantable.map(id => <option key={id}>{id}</option>)}
        </select>
      </label>
      <label>{action.inputs.expires.label}
        <input required autoComplete="off" aria-describedby={expiryHint}
          value={expires} onChange={event => setExpires(event.currentTarget.value)} />
      </label>
      <p id={expiryHint}>{text.mintExpiryHint}</p>
      <button disabled={busy || Boolean(secret) || !grantable.length}>{action.label}</button>
    </form>
    {error && <p role="alert">{error}</p>}
    {status && <p role="status">{status}</p>}
    {pending && <Confirmation {...{ action, node }} inputs={pending.inputs} accounts
      close={() => setPending(undefined)} confirm={password => void mint(pending, password)} />}
    {secret && <Once values={{ key: secret }} close={() => setSecret(undefined)} />}
  </section>;
}
