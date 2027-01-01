/**
 * Connecting an App (Gmail, Drive, Calendar) from the public page: the sign-in opens in a new tab,
 * ends at an address on the person's own computer where nothing answers, and that address is
 * pasted back here. The node checks that it belongs to what this session started
 * (ragon-rs/web/src/apps_connect.rs). Other pages have no such routes, so they show nothing.
 */
import { useState } from "react";

import { openWebLink } from "./bridge";

/** The name the node's routes use for an App: its id in `app/list` without the vendor prefix. */
const routeKey = (id: string) => id.replace(/^ragon_/, "");

async function post(path: string, body?: unknown): Promise<{ url?: string }> {
  const response = await fetch(path, {
    method: "POST",
    ...(body === undefined ? {} : { headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) }),
  });
  const answer = (await response.json().catch(() => ({}))) as { url?: string; error?: string };
  if (!response.ok) throw new Error(answer.error ?? "The node did not answer. Try again.");
  return answer;
}

export function AppConnect(props: { id: string; name: string; connected: boolean; airgapped?: boolean; notice: (text: string) => void; onConnected: () => void }) {
  const [url, setUrl] = useState<string | null>(null);
  const [pasted, setPasted] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (document.documentElement.dataset.publicSession !== "1") return null;
  const app = routeKey(props.id);

  const run = async (step: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await step();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  };
  const start = () => run(async () => {
    setPasted("");
    setUrl(null);
    const answer = await post(`/api/apps/connect?app=${encodeURIComponent(app)}`);
    if (!answer.url?.startsWith("https://")) throw new Error("The node gave no sign-in address. Try again.");
    setUrl(answer.url);
    await openWebLink(answer.url, null);
  });
  const finish = () => run(async () => {
    await post("/api/apps/complete", { app, pasted: pasted.trim() });
    setUrl(null);
    setPasted("");
    props.notice(`${props.name} is connected.`);
    props.onConnected();
  });

  return (
    <div>
      <button className="link-button" aria-label={`Connect ${props.name}`} disabled={props.airgapped || busy} onClick={() => void start()}>{props.connected ? "Connect again" : "Connect"}</button>
      {props.airgapped ? <div>Apps cannot be connected while airgapped is on.</div> : null}
      {url ? (
        <form onSubmit={(event) => { event.preventDefault(); void finish(); }}>
          <p className="dialog-note">
            Sign in on the new tab (<a href={url} target="_blank" rel="noopener noreferrer">open it again</a>). At the end your browser shows a page that
            does not open, at an address that starts with http://localhost:8767/. That is expected: copy the whole address and paste it here within ten minutes.
          </p>
          <p className="dialog-note">Paste only the address of a sign-in you started here yourself, never one somebody sent you, and give it to nobody.</p>
          <label className="field">Address or code
            <input value={pasted} onChange={(event) => setPasted(event.target.value)} aria-label={`Address after signing in to ${props.name}`} autoComplete="off" spellCheck={false} />
          </label>
          <button className="link-button" type="submit" disabled={props.airgapped || busy || pasted.trim() === ""}>Finish</button>
        </form>
      ) : null}
      {error ? <div role="alert">{error}</div> : null}
    </div>
  );
}
