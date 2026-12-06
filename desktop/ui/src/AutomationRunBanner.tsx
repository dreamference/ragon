// Automation run inspector shown in Work when opening a run from Scheduled or via
// `ragon://automations/<run>` (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §4.6): displays the run's
// final message, unified diff, branch and resolved unattended permissions alongside Apply, Discard
// (with snapshot under `refs/ragon/snapshots/<run>`), Pin and Archive actions.

import { useCallback, useEffect, useState } from "react";

import {
  applyTargetCwd,
  canActOnWorktree,
  isNightAutomation,
  type AutomationRun,
  type AutomationRunDiff,
  type AutomationView,
} from "./automations";
import * as bridge from "./bridge";
import { Icon } from "./icons";
import { renderMarkdown } from "./markdown";

export interface AutomationRunBannerProps {
  run: AutomationRun;
  automation?: AutomationView | null;
  /** Optional pre-loaded diff (used in deterministic static rendering tests). */
  initialDiff?: AutomationRunDiff | null;
  cwd?: string | null;
  notice: (error: unknown) => void;
  onRunUpdated: (run: AutomationRun) => void;
  onOpenScheduled: () => void;
  /** Opens this run's thread in Work when inspected inline from Scheduled (§4.6). */
  onOpenInWork?: (resolvedThreadId?: string | null) => void;
  onDismiss?: () => void;
}

export function AutomationRunBanner(props: AutomationRunBannerProps) {
  const { run, automation, notice, onRunUpdated } = props;
  const isNight = isNightAutomation(automation, run);
  const hasTranscriptTab = isNight && Boolean(run.night_task_id) && bridge.host() === "electron";
  const [tab, setTab] = useState<"message" | "diff" | "transcript">(run.final_message ? "message" : "diff");
  const [diffData, setDiffData] = useState<AutomationRunDiff | null>(props.initialDiff ?? null);
  const [nightDetails, setNightDetails] = useState<{ result: string | null; diff: string | null; transcript: string | null; session: string | null } | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const loadDiff = useCallback(() => {
    if (props.initialDiff !== undefined) return;
    let active = true;
    bridge.automations
      .diff(run.run_id)
      .then((res) => {
        if (active) setDiffData(res);
      })
      .catch(() => {
        if (active) setDiffData({ run_id: run.run_id, branch: run.branch ?? null, diff_stat: run.diff_stat ?? null, diff: null });
      });
    return () => {
      active = false;
    };
  }, [run.run_id, run.branch, run.diff_stat, props.initialDiff]);

  useEffect(loadDiff, [loadDiff]);

  useEffect(() => {
    if (!hasTranscriptTab || !run.night_task_id) return;
    let active = true;
    bridge.night
      .details(run.night_task_id, false)
      .then((ans) => {
        if (active) setNightDetails(ans);
      })
      .catch(() => {
        if (active) setNightDetails({ result: null, diff: null, transcript: null, session: null });
      });
    return () => {
      active = false;
    };
  }, [hasTranscriptTab, run.night_task_id]);

  const nightHeadline = run.night_task?.split(/\r?\n/)[0]?.trim() || "";
  const title = (isNight && nightHeadline) ? nightHeadline : (automation?.file?.name?.trim() || (isNight ? "Night Shift" : run.automation_id));
  const canWorktree = canActOnWorktree(run);
  const effectiveBranch = run.branch ?? diffData?.branch ?? null;
  const effectiveDiffStat = run.diff_stat ?? diffData?.diff_stat ?? null;
  const effectiveMessage = run.final_message ?? nightDetails?.result ?? null;
  const effectiveDiff = diffData?.diff ?? nightDetails?.diff ?? null;
  const effectiveThreadId = run.thread_id ?? nightDetails?.session ?? null;

  const runApply = () => {
    setBusy(true);
    bridge.automations
      .apply(run.run_id, applyTargetCwd(run, automation, props.cwd))
      .then((res) => {
        setFeedback(res.message);
        onRunUpdated(res.run);
      })
      .catch(notice)
      .finally(() => setBusy(false));
  };

  const runDiscard = () => {
    setBusy(true);
    bridge.automations
      .discard(run.run_id)
      .then((res) => {
        const snapMsg = res.snapshot_ref ? ` Snapshot saved at ${res.snapshot_ref}.` : "";
        setFeedback(res.discarded ? `Discarded worktree and branch.${snapMsg}` : "No worktree or branch left to discard.");
        onRunUpdated(res.run);
      })
      .catch(notice)
      .finally(() => setBusy(false));
  };

  const togglePin = () => {
    bridge.automations
      .setPin(run.run_id, !run.pinned)
      .then((res) => onRunUpdated(res.run))
      .catch(notice);
  };

  const toggleArchive = () => {
    bridge.automations
      .setArchive(run.run_id, !run.archived)
      .then((res) => onRunUpdated(res.run))
      .catch(notice);
  };

  return (
    <section className="night-card automation-run-banner" aria-label={`Automation run: ${title}`}>
      <header>
        <Icon name={isNight ? "moon" : "clock"} size={14} />
        <strong>{title}</strong>
        {isNight ? <span className="night-status night-badge">Night Shift</span> : null}
        <span className={`night-status ${run.state}`}>{run.state}</span>
        {run.pinned ? <span className="night-status pinned-badge">Pinned</span> : null}
        {props.onDismiss ? (
          <button className="icon" aria-label="Dismiss run summary" onClick={props.onDismiss}>
            <Icon name="x" size={14} />
          </button>
        ) : null}
      </header>

      <p className="night-card-state">
        Run <code>{run.run_id}</code>
        {effectiveBranch ? (
          <>
            {" "}· branch <code>{effectiveBranch}</code>
          </>
        ) : null}
        {run.worktree ? (
          <>
            {" "}· worktree <code>{run.worktree}</code>
          </>
        ) : null}
        {run.sandbox || run.approval_policy ? (
          <>
            {" "}· permissions: <code>{run.sandbox ?? "default"}</code> / <code>{run.approval_policy ?? "never"}</code>
          </>
        ) : null}
      </p>

      {effectiveDiffStat ? <pre className="planned-note automation-diff-stat">{effectiveDiffStat}</pre> : null}

      <nav className="review-scopes" aria-label="Automation run output">
        <button className={tab === "message" ? "selected" : ""} aria-pressed={tab === "message"} onClick={() => setTab("message")}>
          {isNight ? "Result" : "Final message"}
        </button>
        <button className={tab === "diff" ? "selected" : ""} aria-pressed={tab === "diff"} onClick={() => setTab("diff")}>
          {isNight ? "Changes" : "Diff"}
        </button>
        {hasTranscriptTab ? (
          <button className={tab === "transcript" ? "selected" : ""} aria-pressed={tab === "transcript"} onClick={() => setTab("transcript")}>
            Transcript
          </button>
        ) : null}
      </nav>

      {tab === "message" ? (
        effectiveMessage ? (
          <div className="markdown automation-final-message" dangerouslySetInnerHTML={{ __html: renderMarkdown(effectiveMessage) }} />
        ) : run.error ? (
          <p className="planned-note">{run.error}</p>
        ) : (
          <p className="empty small">The run left no final message.</p>
        )
      ) : tab === "diff" ? (
        diffData === null && !nightDetails ? (
          <p className="empty small">Reading diff…</p>
        ) : effectiveDiff ? (
          <pre className="diff night-diff">
            {effectiveDiff.split("\n").map((line, idx) => (
              <span
                key={idx}
                className={
                  line.startsWith("+") && !line.startsWith("+++")
                    ? "add"
                    : line.startsWith("-") && !line.startsWith("---")
                      ? "del"
                      : line.startsWith("@@")
                        ? "hunk"
                        : ""
                }
              >
                {line}
                {"\n"}
              </span>
            ))}
          </pre>
        ) : (
          <p className="empty small">No diff changes.</p>
        )
      ) : nightDetails === null ? (
        <p className="empty small">Reading the run…</p>
      ) : nightDetails.transcript ? (
        <pre className="night-transcript">{nightDetails.transcript}</pre>
      ) : (
        <p className="empty small">No transcript was kept.</p>
      )}

      {feedback ? <pre className="info-pre night-card-said">{feedback}</pre> : null}

      <div className="buttons">
        {canWorktree ? (
          <button
            className="primary"
            disabled={busy}
            title="Write this run's worktree changes into your project checkout as uncommitted changes"
            onClick={runApply}
          >
            Apply
          </button>
        ) : null}
        {canWorktree ? (
          <button
            disabled={busy || run.pinned}
            title={
              run.pinned
                ? "Pinned runs keep their worktrees; unpin first to discard"
                : "Save a snapshot under refs/ragon/snapshots/ and remove the worktree and branch"
            }
            onClick={runDiscard}
          >
            Discard
          </button>
        ) : null}
        <button onClick={togglePin}>{run.pinned ? "Unpin" : "Pin"}</button>
        <button onClick={toggleArchive}>{run.archived ? "Unarchive" : "Archive"}</button>
        {props.onOpenInWork && (!isNight || effectiveThreadId) ? (
          <button onClick={() => props.onOpenInWork?.(effectiveThreadId)}>{isNight ? "Open as a chat" : "Open in Work"}</button>
        ) : null}
        {!props.onOpenInWork ? <button onClick={props.onOpenScheduled}>Scheduled inbox</button> : null}
      </div>
    </section>
  );
}
