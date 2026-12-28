import { useEffect, useState } from "react";
import { copyText } from "../../../../clipboard";
import { AUTHORITY_FILE, certificateOnly, fingerprint, PLACEHOLDER, trustLines, type Authority } from "./authority";
import { shortFingerprint } from "../../../../primary";
import { authorityText as text } from "./text";

type State =
  | { phase: "loading" | "none" | "failed" }
  | { phase: "ready"; pem: string; print: string; web: string | null; identity: string | null };

/** The primary's identity as a client shows it, then its certificate: download, fingerprint and one line per tool (FrontDoor OP21). */
export function AuthorityCard({ load, save }: { load(): Promise<Authority>; save(name: string, text: string): void }) {
  const [state, setState] = useState<State>({ phase: "loading" });
  const [attempt, setAttempt] = useState(0);
  const [status, setStatus] = useState("");
  useEffect(() => {
    let live = true;
    setState({ phase: "loading" });
    void load().then(async ({ pem, web, authority }): Promise<State> => pem === null ? { phase: "none" }
      : { phase: "ready", pem: certificateOnly(pem), print: await fingerprint(pem), web, identity: shortFingerprint(authority) })
      .catch((): State => ({ phase: "failed" }))
      .then(next => { if (live) setState(next); });
    return () => { live = false; };
    // The transport hands out a new function on every render; only a retry reads again.
  }, [attempt]); // eslint-disable-line react-hooks/exhaustive-deps

  return <section className="admin-node-card" data-state={state.phase} aria-label={text.title}>
    <h2>{text.title}</h2>
    {state.phase === "loading" && <p role="status">{text.loading}</p>}
    {state.phase === "none" && <p>{text.none}</p>}
    {state.phase === "failed" && <>
      <p role="alert">{text.failed}</p>
      <button type="button" onClick={() => setAttempt(n => n + 1)}>{text.retry}</button>
    </>}
    {state.phase === "ready" && <>
      {state.identity && <>
        <dl><dt>{text.identity}</dt><dd><code className="admin-authority-identity">{state.identity}</code></dd></dl>
        <p>{text.compare}</p>
      </>}
      <p>{text.intro}</p>
      <dl>
        <dt>{text.fingerprint}</dt><dd><code className="admin-authority-print">{state.print}</code></dd>
      </dl>
      <button type="button" data-admin-control="nodes.authority-download"
        onClick={() => save(AUTHORITY_FILE, state.pem)}>{text.download}</button>
      <p>{text.run(AUTHORITY_FILE)}</p>
      {!state.web && <p>{text.replace(PLACEHOLDER)}</p>}
      <dl>{trustLines(state).map(({ id, tool, line }) => <div key={id}>
        <dt>{tool}</dt>
        <dd><code className="admin-authority-line">{line}</code>{" "}
          <button type="button" aria-label={text.copyLine(tool)}
            onClick={() => void copyText(line).then(done => setStatus(done ? text.copied(tool) : ""))}>{text.copy}</button></dd>
      </div>)}</dl>
      <p>{text.python}</p>
      <p role="status">{status}</p>
    </>}
  </section>;
}
