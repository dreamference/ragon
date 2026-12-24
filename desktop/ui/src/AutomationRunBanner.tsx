// What a run of an automation left (`[features] scheduled_view`, specs/DREAMFERENCE_RAGON_AUTOMATIONS.md
// §4.6): its last message, its changes, its branch and the permissions it had, with Apply, Discard
// (which first keeps a snapshot under `refs/ragon/snapshots/<run>`), Pin and Archive. Scheduled shows it
// under the run's row, and Work over the run's thread.

import { useEffect, useState } from "react";

import {
  applyFolder,
  canActOnWorktree,
  isNightAutomation,
  isNightResult,
  runTitle,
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
  /** The changes, when they are known already. */
  initialDiff?: AutomationRunDiff | null;
  cwd?: string | null;
  notice: (error: unknown) => void;
  onRunUpdated: (run: AutomationRun) => void;
  /** Back to Scheduled, where the details are shown in Work. */
  onOpenScheduled?: () => void;
  onDismiss?: () => void;
  /** `[features] night_in_scheduled`: a Night Shift run by its task's words, with its transcript. */
  night?: boolean;
  /** Opens the run's chat in Work, where it is not shown over it. */
  onOpenChat?: (thread: string) => void;
}

export function AutomationRunBanner(props: AutomationRunBannerProps) {
  const { run, automation, notice, onRunUpdated } = props;
  const [tab, setTab] = useState<"message" | "diff" | "transcript">(run.final_message || run.error ? "message" : "diff");
  const [diffData, setDiffData] = useState<AutomationRunDiff | null>(props.initialDiff ?? null);
  const [feedback, setFeedback] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  /** Why the changes could not be read: not the same as no changes. */
  const [unread, setUnread] = useState<string | null>(null);

  useEffect(() => {
    if (props.initialDiff !== undefined) return;
    let shown = true;
    setUnread(null);
    bridge.automations.diff(run.run_id)
      .then((answer) => { if (shown) setDiffData(answer); })
      .catch((error: unknown) => { if (shown) setUnread(error instanceof Error ? error.message : String(error)); });
    return () => { shown = false; };
  }, [run.run_id, run.branch, props.initialDiff]);

  const night = props.night && isNightResult(run);
  const title = night ? runTitle(run, automation) : automation?.file?.name?.trim() || run.automation_id;
  /** The Night Shift task whose kept files the transcript is read from: the queue's, else the archive's. */
  const task = night ? run.night_task_id : null;
  const [kept, setKept] = useState<{ transcript: string | null; session: string | null } | null>(null);
  useEffect(() => {
    if (!task) return;
    let shown = true;
    const none = { transcript: null, session: null };
    bridge.night.details(task).catch(() => none).then((live) => (live.transcript || live.session ? live : bridge.night.details(task, true).catch(() => none)))
      .then((answer) => { if (shown) setKept(answer); });
    return () => { shown = false; };
  }, [task]);
  const chat = run.thread_id ?? kept?.session;
  const isNight = isNightAutomation(automation, run);
  const canWorktree = canActOnWorktree(run);
  const effectiveBranch = run.branch ?? diffData?.branch ?? null;
  const effectiveDiffStat = run.diff_stat ?? diffData?.diff_stat ?? null;

  const runApply = () => {
    setBusy(true);
    bridge.automations
      .apply(run.run_id, applyFolder(automation, run, props.cwd))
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

  const mark = (what: "archive" | "pin", value: boolean) => {
    bridge.automations.mark(run.run_id, what, value).then((answer) => onRunUpdated(answer.run)).catch(notice);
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
          Last message
        </button>
        <button className={tab === "diff" ? "selected" : ""} aria-pressed={tab === "diff"} onClick={() => setTab("diff")}>
          Diff
        </button>
        {task ? <button className={tab === "transcript" ? "selected" : ""} aria-pressed={tab === "transcript"} onClick={() => setTab("transcript")}>Transcript</button> : null}
        {task && chat && props.onOpenChat ? <button className="link-button" onClick={() => props.onOpenChat?.(chat)}>Open as a chat</button> : null}
      </nav>

      {tab === "message" ? (
        run.final_message ? (
          <div className="markdown automation-final-message" dangerouslySetInnerHTML={{ __html: renderMarkdown(run.final_message) }} />
        ) : run.error ? (
          <p className="planned-note">{run.error}</p>
        ) : (
          <p className="empty small">The run left no final message.</p>
        )
      ) : tab === "transcript" ? (
        kept?.transcript ? <pre className="night-transcript">{kept.transcript}</pre> : <p className="empty small">{kept ? "No transcript was kept." : "Reading the run…"}</p>
      ) : unread !== null ? (
        <p className="planned-note" role="alert">The changes could not be read: {unread}</p>
      ) : diffData === null ? (
        <p className="empty small">Reading diff…</p>
      ) : diffData.diff ? (
        <pre className="diff night-diff">
          {diffData.diff.split("\n").map((line, idx) => (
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
        <button onClick={() => mark("pin", !run.pinned)}>{run.pinned ? "Unpin" : "Pin"}</button>
        <button onClick={() => mark("archive", !run.archived)}>{run.archived ? "Unarchive" : "Archive"}</button>
        {props.onOpenScheduled ? <button onClick={props.onOpenScheduled}>Open Scheduled</button> : null}
      </div>
    </section>
  );
}
