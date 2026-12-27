// What a run of an automation left (`[features] scheduled_view`, specs/DREAMFERENCE_RAGON_AUTOMATIONS.md
// §4.6): its last message, its changes, its branch and the permissions it had, with Apply, Discard
// (which first keeps a snapshot under `refs/ragon/snapshots/<run>`), Pin and Archive. Scheduled shows it
// under the run's row, and Work over the run's thread.

import { useEffect, useState } from "react";

import {
  applyFolder,
  canActOnWorktree,
  isNightAutomation,
  isWaitingNote,
  type AutomationRun,
  type AutomationRunDiff,
  type AutomationView,
} from "./automations";
import * as bridge from "./bridge";
import { useDesktopText, withParts } from "./i18n/desktop";
import type { DesktopMessage } from "./i18n/desktopMessages";
import { Icon } from "./icons";
import { renderMarkdown } from "./markdown";

const STATES: Partial<Record<string, DesktopMessage>> = {
  starting: "runStarting",
  running: "runRunning",
  needs_approval: "runApproval",
  done: "runDone",
  failed: "runFailed",
  timed_out: "runTimedOut",
  skipped: "runSkipped",
  missed: "runMissed",
};

/** A run's state in words; one this version does not know stays as it was sent. */
export function runStateWords(state: string, text: (key: DesktopMessage) => string): string {
  const key = STATES[state];
  return key ? text(key) : state.replaceAll("_", " ");
}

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
}

export function AutomationRunBanner(props: AutomationRunBannerProps) {
  const { run, automation, notice, onRunUpdated } = props;
  const { text, line: words } = useDesktopText();
  const [tab, setTab] = useState<"message" | "diff">(run.final_message || run.error ? "message" : "diff");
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

  const title = automation?.file?.name?.trim() || run.automation_id;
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
        setFeedback([
          text(res.discarded ? "runDiscarded" : "runNothingLeft"),
          res.snapshot_ref ? words("runSnapshot", { ref: res.snapshot_ref }) : "",
          res.staged_snapshot_ref ? words("runStaged", { ref: res.staged_snapshot_ref }) : "",
        ].filter(Boolean).join(" "));
        onRunUpdated(res.run);
      })
      .catch(notice)
      .finally(() => setBusy(false));
  };

  const mark = (what: "archive" | "pin", value: boolean) => {
    bridge.automations.mark(run.run_id, what, value).then((answer) => onRunUpdated(answer.run)).catch(notice);
  };

  return (
    <section className="night-card automation-run-banner" aria-label={words("runOf", { name: title })}>
      <header>
        <Icon name={isNight ? "moon" : "clock"} size={14} />
        <strong>{title}</strong>
        {isNight ? <span className="night-status night-badge">Night Shift</span> : null}
        <span className={`night-status ${run.state}`}>{isWaitingNote(run) ? "waiting" : runStateWords(run.state, text)}</span>
        {run.pinned ? <span className="night-status pinned-badge">{text("pinned")}</span> : null}
        {props.onDismiss ? (
          <button className="icon" aria-label={text("runDismiss")} onClick={props.onDismiss}>
            <Icon name="x" size={14} />
          </button>
        ) : null}
      </header>

      <p className="night-card-state">
        {withParts(text("runId"), { id: <code>{run.run_id}</code> })}
        {effectiveBranch ? (
          <>
            {" "}· {withParts(text("runBranch"), { branch: <code>{effectiveBranch}</code> })}
          </>
        ) : null}
        {run.worktree ? (
          <>
            {" "}· {withParts(text("runWorktree"), { folder: <code>{run.worktree}</code> })}
          </>
        ) : null}
        {run.sandbox || run.approval_policy ? (
          <>
            {" "}· {withParts(text("runPermissions"), {
              sandbox: <code>{run.sandbox ?? "default"}</code>,
              approval: <code>{run.approval_policy ?? "never"}</code>,
            })}
          </>
        ) : null}
      </p>

      {effectiveDiffStat ? <pre className="planned-note automation-diff-stat">{effectiveDiffStat}</pre> : null}

      <nav className="review-scopes" aria-label={text("runOutput")}>
        <button className={tab === "message" ? "selected" : ""} aria-pressed={tab === "message"} onClick={() => setTab("message")}>
          {text("runLastMessage")}
        </button>
        <button className={tab === "diff" ? "selected" : ""} aria-pressed={tab === "diff"} onClick={() => setTab("diff")}>
          {text("runDiff")}
        </button>
      </nav>

      {tab === "message" ? (
        run.final_message ? (
          <div className="markdown automation-final-message" dangerouslySetInnerHTML={{ __html: renderMarkdown(run.final_message) }} />
        ) : run.error ? (
          <p className="planned-note">{run.error}</p>
        ) : (
          <p className="empty small">{text("runNoMessage")}</p>
        )
      ) : unread !== null ? (
        <p className="planned-note" role="alert">{words("runUnread", { reason: unread })}</p>
      ) : diffData === null ? (
        <p className="empty small">{text("runReading")}</p>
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
        <p className="empty small">{text("runNoChanges")}</p>
      )}

      {feedback ? <pre className="info-pre night-card-said">{feedback}</pre> : null}

      <div className="buttons">
        {canWorktree ? (
          <button
            className="primary"
            disabled={busy}
            title={text("runApplyNote")}
            onClick={runApply}
          >
            {text("runApply")}
          </button>
        ) : null}
        {canWorktree ? (
          <button
            disabled={busy || run.pinned}
            title={
              run.pinned
                ? text("runPinnedNote")
                : words("runDiscardNote", { folder: "refs/ragon/snapshots/" })
            }
            onClick={runDiscard}
          >
            {text("runDiscard")}
          </button>
        ) : null}
        <button onClick={() => mark("pin", !run.pinned)}>{text(run.pinned ? "unpin" : "pin")}</button>
        <button onClick={() => mark("archive", !run.archived)}>{text(run.archived ? "unarchive" : "runArchive")}</button>
        {props.onOpenScheduled ? <button onClick={props.onOpenScheduled}>{text("runOpenScheduled")}</button> : null}
      </div>
    </section>
  );
}
