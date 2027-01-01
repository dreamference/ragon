// Live status and diff view for a cloud task started from Desktop new chat › run location › cloud
// environment (specs/DREAMFERENCE_RAGON_REMOTE_SESSIONS.md §7.5; tracker #896).

import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import * as bridge from "./bridge";
import { parseDiff } from "./diff";
import { Icon } from "./icons";
import { renderMarkdown } from "./markdown";

const POLL_INTERVAL_MS = 2_000;

export function cloudStatusLabel(status: bridge.CloudTaskStatus): string {
  switch (status) {
    case "pending":
      return "Pending";
    case "in_progress":
      return "Running";
    case "completed":
      return "Completed";
    case "failed":
      return "Failed";
  }
}

export function diffCounts(diffText: string): { files: number; added: number; removed: number; paths: string[] } {
  const parsed = parseDiff(diffText);
  return {
    files: parsed.length,
    added: parsed.reduce((sum, file) => sum + file.added, 0),
    removed: parsed.reduce((sum, file) => sum + file.removed, 0),
    paths: parsed.map((file) => file.path),
  };
}

export function CloudTaskView(props: {
  task: bridge.CloudTaskSnapshot;
  onUpdate: (snapshot: bridge.CloudTaskSnapshot) => void;
  onNewChat: () => void;
  notice: (error: unknown) => void;
}) {
  const { task, onUpdate, onNewChat, notice } = props;
  const [refreshing, setRefreshing] = useState(false);
  /** Why the last read failed; null once one worked. What is shown is older than it looks until then. */
  const [stale, setStale] = useState<string | null>(null);
  const shown = useRef(true);
  const inFlight = useRef(false);
  const latestRef = useRef(task);
  latestRef.current = task;

  const pull = useCallback(
    async (reportError: boolean) => {
      if (inFlight.current) return;
      inFlight.current = true;
      if (reportError) setRefreshing(true);
      try {
        const current = latestRef.current;
        const updated = await bridge.cloud.task({
          id: current.id,
          environmentId: current.environmentId,
          environmentLabel: current.environmentLabel,
          branch: current.branch,
          prompt: current.prompt,
        });
        // An answer that comes after the user left the view must not bring the task back.
        if (!shown.current || latestRef.current.id !== updated.id) return;
        setStale(null);
        onUpdate(updated);
      } catch (error) {
        if (!shown.current) return;
        setStale(error instanceof Error ? error.message : String(error));
        if (reportError) notice(error);
      } finally {
        inFlight.current = false;
        if (reportError) setRefreshing(false);
      }
    },
    [notice, onUpdate],
  );

  useEffect(() => {
    shown.current = true;
    return () => {
      shown.current = false;
    };
  }, []);

  useEffect(() => {
    let active = true;
    // The task was read, or started, just before it is shown: the next read is one interval away.
    if (task.status === "completed" || task.status === "failed") {
      return () => {
        active = false;
      };
    }
    const timer = setInterval(() => {
      if (active) void pull(false);
    }, POLL_INTERVAL_MS);
    return () => {
      active = false;
      clearInterval(timer);
    };
  }, [task.id, task.status, pull]);

  const running = task.status === "pending" || task.status === "in_progress";
  const counts = useMemo(() => diffCounts(task.diff), [task.diff]);

  return (
    <section className="cloud-task-view" aria-label="Cloud task">
      <header className="cloud-task-header">
        <div className="cloud-task-badges">
          <span className="chip location cloud" data-environment-id={task.environmentId}>
            <Icon name="globe" size={12} /> Cloud: {task.environmentLabel}
          </span>
          {task.branch ? (
            <span className="chip cloud-branch" aria-label="Cloud branch">
              <Icon name="gitFork" size={12} /> {task.branch}
            </span>
          ) : null}
          <span
            className={`chip cloud-status cloud-status-${task.status}`}
            role="status"
            aria-label="Cloud task status"
          >
            {cloudStatusLabel(task.status)}
          </span>
          <code className="cloud-task-id">{task.id}</code>
        </div>
        <div className="cloud-task-actions">
          <button
            className="link-button"
            disabled={refreshing}
            aria-label="Refresh cloud task"
            onClick={() => void pull(true)}
          >
            <Icon name="refresh" size={12} /> Refresh
          </button>
          <button className="link-button" onClick={onNewChat}>
            <Icon name="plus" size={12} /> New chat
          </button>
        </div>
      </header>

      {stale !== null ? (
        <div className="notice cloud-stale" role="status" aria-label="Cloud task refresh">
          Could not refresh this task: {stale} {running ? "It may have moved on since. Trying again…" : "Use Refresh to try again."}
        </div>
      ) : null}

      <div className="item user cloud-prompt">
        <div className="user-bubble">{task.prompt}</div>
      </div>

      {task.error ? (
        <div className="notice cloud-error" role="alert">
          {task.error}
        </div>
      ) : null}

      <div className="item agent cloud-assistant">
        {task.assistantMessages.length > 0 ? (
          task.assistantMessages.map((message, index) => (
            <div
              key={index}
              className="markdown"
              dangerouslySetInnerHTML={{ __html: renderMarkdown(message) }}
            />
          ))
        ) : running ? (
          <p className="empty small">
            Running remotely in {task.environmentLabel}{task.branch ? ` on branch ${task.branch}` : ""}…
          </p>
        ) : (
          <p className="empty small">The remote task left no message.</p>
        )}
      </div>

      <section className="cloud-diff-panel" aria-label="Resulting diff">
        <header className="cloud-diff-header">
          <strong>Resulting diff</strong>
          {task.diff ? (
            <span className="cloud-diff-stats">
              {counts.files} {counts.files === 1 ? "file" : "files"} · +{counts.added} −{counts.removed}
            </span>
          ) : null}
        </header>
        {counts.paths.length > 0 ? (
          <ul className="cloud-diff-files" aria-label="Changed files">
            {counts.paths.map((filePath) => (
              <li key={filePath}>
                <code>{filePath}</code>
              </li>
            ))}
          </ul>
        ) : null}
        {task.diff ? (
          <pre className="diff night-diff cloud-diff">
            {task.diff.split("\n").map((line, index) => (
              <span
                key={index}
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
        ) : running ? (
          <p className="empty small">Waiting for remote changes…</p>
        ) : (
          <p className="empty small">No changes.</p>
        )}
      </section>
    </section>
  );
}
