// Confirmation card shown before `codex_app.automation_update` writes a new automation in a
// desktop or web thread (specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §5): shows the name, schedule,
// projects, prompt and resolved unattended permissions with upstream's `workspace-write` + `rules/`
// advice before any file is written. Where nothing would run it, the card says so and offers no save.

import { useEffect, useState } from "react";

import * as bridge from "./bridge";
import { mutationRequest, parseAutomationCall, resolvedAutomationPermissions, toolReply } from "./automationtool";

export interface AutomationCreateCardProps {
  params: Record<string, unknown>;
  defaultCwd: string | null;
  airgappedOn: boolean;
  /** Null until `config/read` has answered. */
  userConfig: Record<string, unknown> | null;
  /** Undefined until `configRequirements/read` has answered; null says that there are none. */
  requirements: { allowedApprovalPolicies?: readonly string[] | null; allowedSandboxModes?: readonly string[] | null } | null | undefined;
  onAnswer: (result: unknown) => void;
}

export function AutomationCreateCard(props: AutomationCreateCardProps) {
  const { params, defaultCwd, airgappedOn, userConfig, requirements, onAnswer } = props;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notRun, setNotRun] = useState<string | null>(null);
  useEffect(() => {
    let shown = true;
    void bridge.automations.notRunHere().then((why) => { if (shown) setNotRun(why); });
    return () => { shown = false; };
  }, []);

  const threadId = typeof params.threadId === "string" ? params.threadId : null;
  const parsed = parseAutomationCall(params.arguments, threadId, defaultCwd, null);
  if (!parsed.ok || parsed.op.mode !== "create") {
    const message = parsed.ok ? "unexpected automation operation" : parsed.error;
    return (
      <div className="approval">
        <strong>Invalid automation request</strong>
        <p className="warn">{message}</p>
        <div className="buttons">
          <button onClick={() => onAnswer(toolReply(false, message))}>Dismiss</button>
        </div>
      </div>
    );
  }

  const { op } = parsed;
  const { summary } = op;
  const permissions = userConfig === null || requirements === undefined ? null : resolvedAutomationPermissions(userConfig, requirements, airgappedOn);

  const confirm = async () => {
    const req = mutationRequest(op);
    if (!req || busy) return;
    setBusy(true);
    setError(null);
    try {
      const created = await bridge.automations.request(req.method, req.path, req.body);
      onAnswer(toolReply(true, JSON.stringify(created, null, 2)));
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setError(message);
      setBusy(false);
    }
  };

  return (
    <div className="approval automation-confirm">
      <strong>Create scheduled automation?</strong>
      <p>
        <strong>{summary.name}</strong> · <code>{summary.rrule}</code> · {summary.status}
        {summary.kind === "heartbeat" ? " · in this chat (heartbeat)" : ""}
        {summary.runIn ? ` · ${summary.runIn}` : ""}
      </p>
      {summary.cwds.length > 0 ? <p>Projects: {summary.cwds.join(", ")}</p> : null}
      <pre>{summary.prompt}</pre>
      {permissions ? (
        <p className={permissions.elevatedRisk || permissions.skippedAirgapped ? "warn" : "planned-note"}>
          Permissions: <code>{permissions.sandbox}</code> · approval <code>{permissions.approval}</code>. {permissions.advice}
          {permissions.skippedAirgapped ? " Airgapped is on: full-access runs are skipped while /airgapped is on." : ""}
        </p>
      ) : (
        <p className="planned-note">Permissions: not known yet</p>
      )}
      {notRun ? <p className="warn" role="alert">This automation cannot be created here. {notRun}</p> : null}
      {error ? (
        <p className="warn" role="alert">
          {error}
        </p>
      ) : null}
      <div className="buttons">
        {notRun ? <button onClick={() => onAnswer(toolReply(false, `The automation was not saved. ${notRun}`))}>Dismiss</button> : (
          <>
            <button className="primary" disabled={busy} onClick={() => void confirm()}>
              {busy ? "Creating…" : "Create automation"}
            </button>
            <button disabled={busy} onClick={() => onAnswer(toolReply(false, "The user declined to create the scheduled automation."))}>
              Decline
            </button>
          </>
        )}
      </div>
    </div>
  );
}
