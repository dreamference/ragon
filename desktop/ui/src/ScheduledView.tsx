// Scheduled (`specs/DREAMFERENCE_RAGON_AUTOMATIONS.md` §§3.3, 4.1, 4.5, 4.6, 5, 8, 9; builds on
// `specs/DREAMFERENCE_RAGON_DESKTOP_PARITY.md` §2.12): scheduled automations and Night Shift in one
// place. Backed by `/api/automations` for automations (`active`, `paused`, `invalid`, `foreign`),
// the create/edit form (with live RFC 5545 next-5-runs preview and resolved unattended permissions
// + upstream advice), the Inbox of runs with findings (plus 3-consecutive-skips alerts and
// `needs_approval`) and the All runs history, with Open in Work, Apply, Discard (with snapshot),
// Pin, Archive, Mark read, and Archive all read — alongside Night Shift's tonight queue and archive.

import { Fragment, useCallback, useEffect, useMemo, useState } from "react";

import { AutomationRunBanner } from "./AutomationRunBanner";
import {
  applyTargetCwd,
  archivableReadRuns,
  automationBadgeState,
  canActOnWorktree,
  effectiveRunIn,
  filterInboxRuns,
  isConsecutiveSkipAlert,
  isNightAutomation,
  mergeNightTasksIntoRuns,
  resolveAutomationPermissions,
  runSummaryLine,
  sortAllRuns,
  unreadInboxCount,
  type AutomationRun,
  type AutomationView,
  type CatchUpPolicy,
  type NotifyPolicy,
  type ResolvedAutomationPermissions,
  type RunMode,
} from "./automations";
import * as bridge from "./bridge";
import { type Cadence, cadenceWords, toggleDay, WEEKDAYS } from "./cadence";
import { Icon } from "./icons";
import { renderMarkdown } from "./markdown";
import { NightArchive } from "./NightArchive";
import { INBOX_STATUSES, unreadRuns } from "./nightinbox";
import { NIGHT_TEMPLATES, type NightTemplate } from "./nighttemplates";
import {
  buildPresetRrule,
  describeRrule,
  previewRrule,
  WEEKDAY_CODES,
  WEEKDAY_LABELS,
  type SchedulePreset,
  type WeekdayCode,
} from "./rrule";
import { withThreadContext } from "./tonight";

/** Statuses of a task that has run (the runner's words, ragon-rs/src/night.rs), as the inbox lists them (nightinbox.ts). */
export const FINISHED = INBOX_STATUSES;

/** Finished tasks newer than `seen` (an ISO time) and not opened since (`read`), for the unread mark. */
export function unseen(tasks: bridge.NightTask[], seen: string | null, read: readonly string[] = []): number {
  return unreadRuns(tasks, seen, read);
}

/** The attempt counts the Queue form offers (`--best-of`); the launcher takes any count of 1 or more. */
export const BEST_OF = [1, 2, 3, 4, 5];

/** Whether Night Shift runs by itself, in words, for the top of Scheduled. */
export function timerWords(status: { timer: "on" | "off" | "unsupported"; window: string | null }): string {
  if (status.timer === "on") return status.window ? `Night Shift is on: it works through the queue every night, ${status.window}.` : "Night Shift is on: it works through the queue every night.";
  if (status.timer === "off") return "Night Shift is off: queued tasks wait until Run now, or until it is turned on with ragon-admin night enable.";
  return "Night Shift has no timer on this computer: queued tasks run on Run now, or on the node that takes them.";
}

const folderBaseName = (folder: string) => folder.split(/[\\/]/).filter(Boolean).pop() ?? folder;

function localTimezone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

function formatTimestamp(ms: number | null | undefined): string {
  if (ms === null || ms === undefined || !Number.isFinite(ms)) return "";
  try {
    return new Date(ms).toISOString().replace("T", " ").replace(/\.\d{3}Z$/, " UTC");
  } catch {
    return "";
  }
}

export interface AutomationFormProps {
  editing: AutomationView | null;
  machine: string | null;
  projects: string[];
  defaultProject: string | null;
  permissions: ResolvedAutomationPermissions;
  timezone?: string;
  nowMs?: number;
  onProjectFocus?: (cwd: string | null) => void;
  onCancel: () => void;
  onSaved: (saved: AutomationView) => void;
  notice: (error: unknown) => void;
}

export function AutomationForm(props: AutomationFormProps) {
  const { editing, permissions, notice } = props;
  const file = editing?.file ?? null;
  const [name, setName] = useState(file?.name ?? "");
  const [prompt, setPrompt] = useState(file?.prompt ?? "");
  const [preset, setPreset] = useState<SchedulePreset>(editing ? "custom" : "daily");
  const [hour, setHour] = useState(9);
  const [minute, setMinute] = useState(0);
  const [hourlyInterval, setHourlyInterval] = useState(2);
  const [rruleDays, setRruleDays] = useState<WeekdayCode[]>(["MO", "WE", "FR"]);
  const [monthDay, setMonthDay] = useState(1);
  const [rawRrule, setRawRrule] = useState(file?.rrule ?? buildPresetRrule({ preset: "daily", hour: 9, minute: 0 }));
  const [cwds, setCwds] = useState<string[]>(
    file?.cwds?.length ? file.cwds : props.defaultProject ? [props.defaultProject] : props.projects[0] ? [props.projects[0]] : [],
  );
  const [extraCwd, setExtraCwd] = useState("");
  const [runIn, setRunIn] = useState<RunMode>(editing ? effectiveRunIn(editing) : "worktree");
  const [status, setStatus] = useState<"ACTIVE" | "PAUSED">(file?.status ?? "ACTIVE");
  const [model, setModel] = useState(file?.model ?? "");
  const [effort, setEffort] = useState(file?.reasoning_effort ?? "");
  const [notifyPolicy, setNotifyPolicy] = useState<NotifyPolicy>(editing?.sidecar.notify ?? "findings");
  const [bridgeOn, setBridgeOn] = useState(editing?.sidecar.bridge === true);
  const [catchUp, setCatchUp] = useState<CatchUpPolicy>(editing?.sidecar.catch_up ?? "once");
  const [catchUpHours, setCatchUpHours] = useState(String(editing?.sidecar.catch_up_hours ?? 12));
  const [maxMinutes, setMaxMinutes] = useState(String(editing?.sidecar.max_minutes ?? 30));
  // AU-1: the question has no default; a new automation cannot be saved until it is answered.
  const [placement, setPlacement] = useState<"" | "node" | "computer">(editing?.sidecar.placement ?? "");
  const [ownerNode, setOwnerNode] = useState(editing?.owner ?? props.machine ?? "");
  const [saving, setSaving] = useState(false);

  const effectiveRrule = preset === "custom"
    ? rawRrule
    : buildPresetRrule({ preset, hour, minute, hourlyInterval, weekdays: rruleDays, monthDay });

  useEffect(() => {
    if (preset !== "custom") setRawRrule(effectiveRrule);
  }, [preset, effectiveRrule]);

  useEffect(() => {
    props.onProjectFocus?.(cwds[0] ?? null);
  }, [cwds[0]]);

  const tz = props.timezone ?? localTimezone();
  const baseNow = props.nowMs ?? Date.now();
  const createdMs = file?.created_at ?? baseNow;

  const schedulePreview = useMemo(() => {
    try {
      const floor = file?.kind === "heartbeat" ? 5 : null;
      const result = previewRrule({
        rrule: effectiveRrule,
        timezone: tz,
        createdAtMs: createdMs,
        afterMs: baseNow,
        limit: 5,
        floorMinutes: floor,
      });
      return { ok: true as const, ...result };
    } catch (err) {
      return { ok: false as const, error: (err as Error).message };
    }
  }, [effectiveRrule, tz, createdMs, baseNow, file?.kind]);

  const toggleProject = (folder: string) => {
    setCwds((prev) => (prev.includes(folder) ? prev.filter((item) => item !== folder) : prev.length < 10 ? [...prev, folder] : prev));
  };

  const addCustomProject = () => {
    const trimmed = extraCwd.trim();
    if (!trimmed || cwds.includes(trimmed) || cwds.length >= 10) return;
    setCwds((prev) => [...prev, trimmed]);
    setExtraCwd("");
  };

  const toggleRruleDay = (day: WeekdayCode) => {
    setRruleDays((prev) => (prev.includes(day) ? prev.filter((d) => d !== day) : [...prev, day]));
  };

  const canSave = Boolean(
    name.trim() && prompt.trim() && schedulePreview.ok && !saving && (Boolean(editing) || placement !== ""),
  );

  const submit = () => {
    if (!canSave) return;
    const parsedMaxMin = Math.max(1, Math.min(90, Number(maxMinutes) || 30));
    const parsedCatchHours = Math.max(1, Math.min(168, Number(catchUpHours) || 12));
    const targetOwner = ownerNode.trim() || props.machine || undefined;
    const sidecar: Record<string, unknown> = {
      run_in: runIn,
      notify: notifyPolicy,
      bridge: bridgeOn,
      catch_up: catchUp,
      catch_up_hours: parsedCatchHours,
      max_minutes: parsedMaxMin,
      ...(placement ? { placement } : {}),
      ...(targetOwner ? { node: targetOwner } : {}),
    };

    setSaving(true);
    const req = editing
      ? bridge.automations.patch(
          editing.id,
          {
            name: name.trim(),
            prompt,
            status,
            rrule: effectiveRrule.trim(),
            cwds,
            model: model.trim() || null,
            reasoning_effort: effort || null,
            extra: { execution_environment: runIn },
            sidecar,
          },
          { machine: props.machine, owner: editing.owner },
        )
      : bridge.automations.create(
          {
            kind: "cron",
            name: name.trim(),
            prompt,
            status,
            rrule: effectiveRrule.trim(),
            cwds,
            model: model.trim() || null,
            reasoning_effort: effort || null,
            extra: { execution_environment: runIn },
            sidecar,
          },
          { machine: props.machine, owner: targetOwner ?? null },
        );

    req
      .then((res) => props.onSaved(res.automation))
      .catch(notice)
      .finally(() => setSaving(false));
  };

  return (
    <section
      className="automation-form-card"
      role="region"
      aria-label={editing ? "Edit automation" : "New automation"}
    >
      <header className="automation-form-head">
        <h3>{editing ? `Edit automation: ${file?.name || editing.id}` : "New automation"}</h3>
        <button className="icon" aria-label="Close automation form" onClick={props.onCancel}>
          <Icon name="x" size={16} />
        </button>
      </header>

      <div className="schedule-group">
        <label className="schedule-row">
          <span>Name</span>
          <input value={name} placeholder="Daily dependency check" aria-label="Automation name" onChange={(e) => setName(e.target.value)} />
        </label>
        <label className="schedule-row">
          <span>Status</span>
          <select value={status} aria-label="Automation status" onChange={(e) => setStatus(e.target.value as "ACTIVE" | "PAUSED")}>
            <option value="ACTIVE">Active</option>
            <option value="PAUSED">Paused</option>
          </select>
        </label>
      </div>

      <div className="schedule-group">
        <label className="schedule-row">
          <span>Runs on</span>
          <select
            value={placement}
            disabled={Boolean(editing)}
            aria-label="Where it runs"
            onChange={(e) => setPlacement(e.target.value as "" | "node" | "computer")}
          >
            <option value="" disabled>Choose where it runs</option>
            <option value="node">A node (placed by the primary; runs while you are away)</option>
            <option value="computer">This computer (only while it is awake)</option>
          </select>
        </label>
      </div>

      <textarea
        className="schedule-instructions"
        rows={4}
        value={prompt}
        placeholder="Instructions for unattended runs… (end with NO_FINDINGS when there is nothing to report)"
        aria-label="Automation prompt"
        onChange={(e) => setPrompt(e.target.value)}
      />

      <div className="schedule-group">
        <label className="schedule-row">
          <span>Schedule</span>
          <select value={preset} aria-label="Schedule preset" onChange={(e) => setPreset(e.target.value as SchedulePreset)}>
            <option value="hourly">Every N hours</option>
            <option value="daily">Every day</option>
            <option value="weekdays">Weekdays (Mon–Fri)</option>
            <option value="weekly">Weekly on chosen days</option>
            <option value="monthly">Monthly on a day</option>
            <option value="custom">Custom RRULE</option>
          </select>
        </label>

        {preset !== "custom" && preset !== "hourly" ? (
          <div className="schedule-row">
            <span>Time ({tz})</span>
            <span className="automation-time-inputs">
              <input
                className="night-number"
                type="number"
                min={0}
                max={23}
                value={hour}
                aria-label="Hour"
                onChange={(e) => setHour(Number(e.target.value))}
              />
              <span>:</span>
              <input
                className="night-number"
                type="number"
                min={0}
                max={59}
                value={minute}
                aria-label="Minute"
                onChange={(e) => setMinute(Number(e.target.value))}
              />
            </span>
          </div>
        ) : null}

        {preset === "hourly" ? (
          <div className="schedule-row">
            <span>Hours / minute</span>
            <span className="automation-time-inputs">
              <input
                className="night-number"
                type="number"
                min={1}
                max={24}
                value={hourlyInterval}
                aria-label="Hours between runs"
                onChange={(e) => setHourlyInterval(Number(e.target.value))}
              />
              <span>h at :</span>
              <input
                className="night-number"
                type="number"
                min={0}
                max={59}
                value={minute}
                aria-label="Minute of hour"
                onChange={(e) => setMinute(Number(e.target.value))}
              />
            </span>
          </div>
        ) : null}

        {preset === "weekly" ? (
          <div className="schedule-row">
            <span>Weekdays</span>
            <span className="night-days" role="group" aria-label="Automation weekdays">
              {WEEKDAY_CODES.map((code) => (
                <label key={code} title={WEEKDAY_LABELS[code]}>
                  <input type="checkbox" checked={rruleDays.includes(code)} onChange={() => toggleRruleDay(code)} />
                  {WEEKDAY_LABELS[code].slice(0, 3)}
                </label>
              ))}
            </span>
          </div>
        ) : null}

        {preset === "monthly" ? (
          <label className="schedule-row">
            <span>Day of month</span>
            <input
              className="night-number"
              type="number"
              min={1}
              max={31}
              value={monthDay}
              aria-label="Automation day of month"
              onChange={(e) => setMonthDay(Number(e.target.value))}
            />
          </label>
        ) : null}

        <label className="schedule-row">
          <span>RRULE</span>
          <input
            value={effectiveRrule}
            aria-label="RRULE"
            onChange={(e) => {
              setPreset("custom");
              setRawRrule(e.target.value);
            }}
          />
        </label>

        <div className="automation-rrule-preview" aria-live="polite">
          {schedulePreview.ok ? (
            <>
              <div className="planned-note">
                <strong>Next {schedulePreview.occurrencesUtc.length} runs (UTC):</strong>{" "}
                {schedulePreview.occurrencesUtc.length > 0 ? schedulePreview.occurrencesUtc.join(", ") : "none remaining"}
              </div>
              {schedulePreview.floorApplied ? (
                <p className="planned-note">Ragon applies a 5-minute minimum interval to heartbeats; the file keeps your rule unchanged.</p>
              ) : null}
              {schedulePreview.secondRounded ? (
                <p className="planned-note">Non-zero BYSECOND is truncated to :00 of that minute.</p>
              ) : null}
            </>
          ) : (
            <p className="automation-error" role="alert">Invalid RRULE: {schedulePreview.error}</p>
          )}
        </div>
      </div>

      <div className="schedule-group">
        <div className="schedule-row">
          <span>Projects ({cwds.length}/10)</span>
          <div className="automation-projects">
            {props.projects.map((folder) => (
              <label key={folder} className="automation-project-chip" title={folder}>
                <input type="checkbox" checked={cwds.includes(folder)} onChange={() => toggleProject(folder)} />
                <span>{folderBaseName(folder)}</span>
              </label>
            ))}
            {cwds
              .filter((folder) => !props.projects.includes(folder))
              .map((folder) => (
                <label key={folder} className="automation-project-chip" title={folder}>
                  <input type="checkbox" checked onChange={() => toggleProject(folder)} />
                  <span>{folderBaseName(folder)}</span>
                </label>
              ))}
            <span className="automation-add-cwd">
              <input
                value={extraCwd}
                placeholder="/path/to/project"
                aria-label="Add project folder"
                onChange={(e) => setExtraCwd(e.target.value)}
              />
              <button type="button" className="link-button" onClick={addCustomProject}>Add</button>
            </span>
          </div>
        </div>

        <label className="schedule-row">
          <span>Run in</span>
          <select value={runIn} aria-label="Run in" onChange={(e) => setRunIn(e.target.value as RunMode)}>
            <option value="worktree">Dedicated background worktree</option>
            <option value="local">Local project directory</option>
          </select>
        </label>
      </div>

      <details className="schedule-advanced">
        <summary>Model, limits and notifications</summary>
        <div className="schedule-group">
          <label className="schedule-row">
            <span>Model</span>
            <input value={model} placeholder="Node default" aria-label="Model" onChange={(e) => setModel(e.target.value)} />
          </label>
          <label className="schedule-row">
            <span>Reasoning effort</span>
            <select value={effort} aria-label="Reasoning effort" onChange={(e) => setEffort(e.target.value)}>
              <option value="">Default</option>
              <option value="none">None</option>
              <option value="low">Low</option>
              <option value="medium">Medium</option>
              <option value="high">High</option>
              <option value="xhigh">Extra high</option>
            </select>
          </label>
          <label className="schedule-row">
            <span>Notify</span>
            <select value={notifyPolicy} aria-label="Notify" onChange={(e) => setNotifyPolicy(e.target.value as NotifyPolicy)}>
              <option value="findings">Runs with findings only</option>
              <option value="always">Every run</option>
              <option value="never">Never</option>
            </select>
          </label>
          <label className="schedule-row">
            <span>Results to my phone</span>
            <input type="checkbox" checked={bridgeOn} aria-label="Send results to my paired phone" onChange={(e) => setBridgeOn(e.target.checked)} />
          </label>
          <label className="schedule-row">
            <span>Missed runs</span>
            <select value={catchUp} aria-label="Missed runs" onChange={(e) => setCatchUp(e.target.value as CatchUpPolicy)}>
              <option value="once">Catch up once within grace window</option>
              <option value="skip">Skip missed runs</option>
            </select>
          </label>
          {catchUp === "once" ? (
            <label className="schedule-row">
              <span>Catch-up window (hours)</span>
              <input
                className="night-number"
                type="number"
                min={1}
                max={168}
                value={catchUpHours}
                aria-label="Catch-up hours"
                onChange={(e) => setCatchUpHours(e.target.value)}
              />
            </label>
          ) : null}
          <label className="schedule-row">
            <span>Time limit (minutes)</span>
            <input
              className="night-number"
              type="number"
              min={1}
              max={90}
              value={maxMinutes}
              aria-label="Time limit minutes"
              onChange={(e) => setMaxMinutes(e.target.value)}
            />
          </label>
          <label className="schedule-row">
            <span>Owning machine</span>
            <input
              value={ownerNode}
              placeholder={props.machine ?? "local"}
              disabled={Boolean(editing)}
              aria-label="Owning machine"
              onChange={(e) => setOwnerNode(e.target.value)}
            />
          </label>
        </div>
      </details>

      <div
        className={`automation-permissions${permissions.elevatedRisk ? " elevated-risk" : ""}`}
        role="note"
        aria-label="Unattended permissions"
      >
        <div>
          <strong>Unattended permissions:</strong> sandbox <code>{permissions.sandbox}</code> · approvals <code>{permissions.approvalPolicy}</code>
        </div>
        {permissions.automationsDisabledByRequirements ? (
          <p className="automation-error">Admin requirements set <code>in_app_local_automation = false</code>: scheduled runs will not fire.</p>
        ) : null}
        {permissions.airgappedBlocked ? (
          <p className="automation-error">At <code>/airgapped on</code>, full access is refused: runs with this default will be skipped.</p>
        ) : null}
        <p className="planned-note">{permissions.advice}</p>
        <p className="planned-note">{permissions.presetHint}</p>
      </div>

      <footer className="schedule-actions">
        <button type="button" className="pill" onClick={props.onCancel}>Cancel</button>
        <button type="button" className="pill primary" disabled={!canSave} onClick={submit}>
          {editing ? "Save automation" : "Create automation"}
        </button>
      </footer>
    </section>
  );
}

export interface AutomationsListSectionProps {
  automations: readonly AutomationView[];
  machine: string | null;
  onEdit: (item: AutomationView) => void;
  onRunNow: (item: AutomationView) => void;
  onToggleStatus: (item: AutomationView) => void;
  onDelete: (item: AutomationView) => void;
}

export function AutomationsListSection(props: AutomationsListSectionProps) {
  if (props.automations.length === 0) return null;
  return (
    <section className="automations-list-section" aria-label="Automations">
      <h3>Automations</h3>
      <table className="shortcut-table automations-table">
        <tbody>
          {props.automations.map((item) => {
            const badge = automationBadgeState(item);
            const isNight = isNightAutomation(item, null);
            const title = item.file?.name?.trim() || item.id;
            const projectsLabel = (item.file?.cwds ?? []).map(folderBaseName).join(", ");
            const scheduleLabel = item.file ? describeRrule(item.file.rrule) : "Invalid TOML";
            const nextDue = formatTimestamp(item.next_due_ms);
            return (
              <tr key={item.id} className={`automation-row state-${badge}`}>
                <td>
                  <strong>{title}</strong>
                  {isNight ? <span className="night-status night-badge">Night Shift</span> : null}
                  {item.foreign ? <span className="planned-note"> · owned by <code>{item.owner}</code></span> : null}
                  {!item.valid && item.validation_error ? (
                    <div className="automation-error">Invalid: {item.validation_error}</div>
                  ) : null}
                </td>
                <td className="planned-note">
                  {projectsLabel ? `${projectsLabel} · ` : ""}
                  {scheduleLabel}
                  {item.valid ? ` · ${effectiveRunIn(item)}` : ""}
                  {nextDue ? ` · next ${nextDue}` : ""}
                </td>
                <td>
                  <span className={`night-status automation-badge ${badge}`}>{badge}</span>
                </td>
                <td className="shortcut-actions">
                  {item.valid && item.file ? (
                    <>
                      <button className="link-button" onClick={() => props.onRunNow(item)}>Run now</button>
                      <button className="link-button" onClick={() => props.onToggleStatus(item)}>
                        {item.file.status === "ACTIVE" ? "Pause" : "Resume"}
                      </button>
                      <button className="link-button" onClick={() => props.onEdit(item)}>Edit</button>
                    </>
                  ) : null}
                  <button className="link-button" onClick={() => props.onDelete(item)}>Delete</button>
                </td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </section>
  );
}

export interface AutomationRunsSectionProps {
  runs: readonly AutomationRun[];
  automations: readonly AutomationView[];
  tab: "inbox" | "all";
  onTabChange: (tab: "inbox" | "all") => void;
  expandedRunId: string | null;
  onToggleExpand: (runId: string | null) => void;
  defaultCwd: string | null;
  onOpenInWork: (run: AutomationRun, automation: AutomationView | null) => void;
  onMarkRead: (run: AutomationRun, read: boolean) => void;
  onMarkAllRead: () => void;
  onArchiveAllRead: () => void;
  onToggleArchive: (run: AutomationRun) => void;
  onTogglePin: (run: AutomationRun) => void;
  onApply: (run: AutomationRun, automation: AutomationView | null) => void;
  onDiscard: (run: AutomationRun) => void;
  onRunUpdated: (run: AutomationRun) => void;
  notice: (error: unknown) => void;
}

export function AutomationRunsSection(props: AutomationRunsSectionProps) {
  const byId = useMemo(() => new Map(props.automations.map((a) => [a.id, a])), [props.automations]);
  const inbox = useMemo(() => filterInboxRuns(props.runs), [props.runs]);
  const all = useMemo(() => sortAllRuns(props.runs), [props.runs]);
  const unread = useMemo(() => unreadInboxCount(props.runs), [props.runs]);
  const archivable = useMemo(() => archivableReadRuns(props.runs), [props.runs]);

  if (props.runs.length === 0 && props.automations.length === 0) return null;

  const shown = props.tab === "inbox" ? inbox : all;

  return (
    <section className="automation-runs-section" aria-label="Automation runs">
      <div className="night-inbox-head automation-runs-head">
        <div className="review-scopes" role="tablist" aria-label="Run views">
          <button
            role="tab"
            aria-selected={props.tab === "inbox"}
            className={props.tab === "inbox" ? "selected" : ""}
            onClick={() => props.onTabChange("inbox")}
          >
            Inbox
            {unread > 0 ? <span className="count unread-dot" aria-label={`${unread} unread`}>{unread}</span> : null}
          </button>
          <button
            role="tab"
            aria-selected={props.tab === "all"}
            className={props.tab === "all" ? "selected" : ""}
            onClick={() => props.onTabChange("all")}
          >
            All runs ({all.length})
          </button>
        </div>

        {props.tab === "inbox" ? (
          <div className="automation-bulk-actions">
            {unread > 0 ? (
              <button className="link-button" onClick={props.onMarkAllRead}>Mark all as read</button>
            ) : null}
            {archivable.length > 0 ? (
              <button className="link-button" onClick={props.onArchiveAllRead}>Archive all read</button>
            ) : null}
          </div>
        ) : null}
      </div>

      {shown.length === 0 ? (
        <p className="empty small">
          {props.tab === "inbox" ? "No unarchived findings in the inbox." : "No automation runs recorded yet."}
        </p>
      ) : (
        <table className="shortcut-table automation-runs-table">
          <tbody>
            {shown.map((run) => {
              const auto = byId.get(run.automation_id) ?? null;
              const isNight = isNightAutomation(auto, run);
              const skipAlert = isConsecutiveSkipAlert(run);
              const nightTaskTitle = isNight ? (run.night_task?.split(/\r?\n/)[0]?.trim() || "") : "";
              const title = auto?.file?.name?.trim() || (isNight ? "Night Shift" : run.automation_id);
              const summary = runSummaryLine(run);
              const projectsLabel = run.night_repo
                ? folderBaseName(run.night_repo)
                : (auto?.file?.cwds ?? []).map(folderBaseName).join(", ");
              const canWorktree = canActOnWorktree(run);
              const isExpanded = props.expandedRunId === run.run_id;
              const rowUnread = !run.read && !run.archived;

              const handlePrimaryClick = () => {
                if (isNight || !run.thread_id) {
                  if (isExpanded) {
                    props.onToggleExpand(null);
                    return;
                  }
                  props.onToggleExpand(run.run_id);
                  if (!run.read) props.onMarkRead(run, true);
                  return;
                }
                props.onOpenInWork(run, auto);
              };

              return (
                <Fragment key={run.run_id}>
                  <tr className={`automation-run-row${isNight ? " night-run" : ""}${rowUnread ? " unseen" : ""}${isExpanded ? " open" : ""}${skipAlert ? " skip-alert" : ""}`}>
                    <td>
                      {rowUnread ? <span className="unread-dot" aria-label="Unread" /> : null}
                      {nightTaskTitle ? (
                        <>
                          <button
                            className="link-button"
                            aria-expanded={isExpanded}
                            onClick={handlePrimaryClick}
                          >
                            <strong>{nightTaskTitle}</strong>
                          </button>
                          <span className="night-status night-badge">Night Shift</span>
                          {summary && summary !== nightTaskTitle && summary !== `${nightTaskTitle} (${run.state})` ? (
                            <span className="planned-note"> — {summary}</span>
                          ) : null}
                        </>
                      ) : (
                        <>
                          <button
                            className="link-button"
                            onClick={handlePrimaryClick}
                            title="Open this run's thread, final message, diff and branch in Work"
                          >
                            <strong>{title}</strong>: {summary}
                          </button>
                          {isNight ? <span className="night-status night-badge">Night Shift</span> : null}
                        </>
                      )}
                      {run.pinned ? <span className="night-status pinned-badge">Pinned</span> : null}
                      {skipAlert ? <span className="night-status skip-streak-badge">Skipped 3× in a row</span> : null}
                    </td>
                    <td className="planned-note">
                      {projectsLabel ? `${projectsLabel} · ` : ""}
                      {run.branch ? <code>{run.branch}</code> : <span>{formatTimestamp(run.ended_at_ms ?? run.scheduled_at_ms)}</span>}
                      {run.sandbox ? <> · <code>{run.sandbox}</code></> : null}
                    </td>
                    <td>
                      <span className={`night-status ${run.state}`}>{run.state}</span>
                    </td>
                    <td className="shortcut-actions">
                      <button
                        className="link-button"
                        onClick={() => props.onOpenInWork(run, auto)}
                        title="Open this run's thread, final message, diff and branch in Work"
                      >
                        Open in Work
                      </button>
                      <button
                        className="link-button"
                        aria-expanded={isExpanded}
                        onClick={() => {
                          if (!isExpanded && !run.read) props.onMarkRead(run, true);
                          props.onToggleExpand(isExpanded ? null : run.run_id);
                        }}
                      >
                        {isExpanded ? "Hide" : "Details"}
                      </button>
                      {canWorktree ? (
                        <button className="link-button" onClick={() => props.onApply(run, auto)}>Apply</button>
                      ) : null}
                      {canWorktree ? (
                        <button
                          className="link-button"
                          disabled={run.pinned}
                          title={run.pinned ? "Unpin before discarding worktree" : "Snapshot and remove worktree & branch"}
                          onClick={() => props.onDiscard(run)}
                        >
                          Discard
                        </button>
                      ) : null}
                      <button className="link-button" onClick={() => props.onTogglePin(run)}>
                        {run.pinned ? "Unpin" : "Pin"}
                      </button>
                      <button className="link-button" onClick={() => props.onToggleArchive(run)}>
                        {run.archived ? "Unarchive" : "Archive"}
                      </button>
                      <button className="link-button" onClick={() => props.onMarkRead(run, !run.read)}>
                        {run.read ? "Mark unread" : "Mark read"}
                      </button>
                    </td>
                  </tr>
                  {isExpanded ? (
                    <tr className="night-details">
                      <td colSpan={4}>
                        <AutomationRunBanner
                          run={run}
                          automation={auto}
                          cwd={props.defaultCwd}
                          notice={props.notice}
                          onRunUpdated={props.onRunUpdated}
                          onOpenInWork={(resolvedThreadId) =>
                            props.onOpenInWork(
                              resolvedThreadId && !run.thread_id ? { ...run, thread_id: resolvedThreadId } : run,
                              auto,
                            )
                          }
                          onOpenScheduled={() => props.onToggleExpand(null)}
                        />
                      </td>
                    </tr>
                  ) : null}
                </Fragment>
              );
            })}
          </tbody>
        </table>
      )}
    </section>
  );
}

export function ScheduledView(props: {
  /** `seen`: when everything was last marked read; `onSeen` is Mark all as read (DESKTOP §16 B41). */
  projects: string[];
  defaultProject: string | null;
  seen: string | null;
  onSeen: (at: string) => void;
  onClose: () => void;
  notice: (error: unknown) => void;
  /** DESKTOP §16 B41: the runs opened since (`nightRead`), and one more opened. */
  read?: readonly string[];
  onRead?: (id: string) => void;
  /** The thread shown when Scheduled opened: its title and latest messages, offered as the task's context. */
  fromThread?: { title: string; context: string[] } | null;
  /** Opens a finished run's session as a thread in Work. */
  onOpenThread?: (threadId: string) => void;
  /** Opens an automation run in Work showing its thread, final message, diff and branch (§4.6). */
  onOpenAutomationRun?: (run: AutomationRun, automation: AutomationView | null) => void;
  /** Called whenever automation runs change so the sidebar unread dot updates immediately. */
  onAutomationRunsChanged?: (runs: AutomationRun[]) => void;
  /** `ragon://automations` (§1.1 row 21, §3.3): opens Scheduled with the automation create form open. */
  openCreate?: boolean;
  /** Resolved unattended permissions lookup for a project folder (`config/read` + `configRequirements/read`). */
  resolvePermissionsForCwd?: (cwd: string | null) => Promise<ResolvedAutomationPermissions>;
  /** DESKTOP §16 B40: the finished run to open on (a thread's card, Open the result). */
  openRun?: string | null;
  /** DESKTOP §16 B40: a task queued for tonight with the thread's context, and what `ragon night add` said: the thread keeps it as a card. */
  onQueued?: (said: string) => void;
}) {
  const { notice } = props;
  const [data, setData] = useState<{ tasks: bridge.NightTask[]; reports: { name: string; modified: number }[] } | null>(null);
  const [report, setReport] = useState<string | null>(null);
  const [repo, setRepo] = useState(props.defaultProject ?? props.projects[0] ?? "");
  const [task, setTask] = useState("");
  const [test, setTest] = useState("");
  const [said, setSaid] = useState<string | null>(null);
  const [repeat, setRepeat] = useState<"once" | Cadence>("once");
  const [weekday, setWeekday] = useState<string>("mon");
  const [days, setDays] = useState<string[]>(["mon", "wed", "fri"]);
  const [every, setEvery] = useState("2");
  const [monthly, setMonthly] = useState("1");
  const [withContext, setWithContext] = useState(Boolean(props.fromThread?.context.length));
  const [repeating, setRepeating] = useState<bridge.RepeatingTask[] | null>(null);
  const [node, setNode] = useState("");
  const [bestOf, setBestOf] = useState<number | null>(null);
  const [composing, setComposing] = useState(false);
  const [status, setStatus] = useState<Awaited<ReturnType<typeof bridge.night.status>> | null>(null);

  // Automations state (`/api/automations`).
  const [machine, setMachine] = useState<string | null>(null);
  const [automations, setAutomations] = useState<AutomationView[]>([]);
  const [autoRuns, setAutoRuns] = useState<AutomationRun[]>([]);
  const [autoFormOpen, setAutoFormOpen] = useState(Boolean(props.openCreate));
  const [editingAuto, setEditingAuto] = useState<AutomationView | null>(null);
  const [runsTab, setRunsTab] = useState<"inbox" | "all">("inbox");
  const [expandedAutoRun, setExpandedAutoRun] = useState<string | null>(() => {
    if (!props.openRun) return null;
    return props.openRun.startsWith("night-") || props.openRun.startsWith("run-") ? props.openRun : `night-${props.openRun}`;
  });
  const [permissions, setPermissions] = useState<ResolvedAutomationPermissions>(() => resolveAutomationPermissions({}));

  useEffect(() => {
    if (props.openCreate) {
      setEditingAuto(null);
      setAutoFormOpen(true);
    }
  }, [props.openCreate]);

  const loadPermissions = useCallback(
    (cwd: string | null) => {
      if (!props.resolvePermissionsForCwd) return;
      props.resolvePermissionsForCwd(cwd).then(setPermissions).catch(() => {});
    },
    [props.resolvePermissionsForCwd],
  );

  useEffect(() => {
    if (autoFormOpen) loadPermissions(props.defaultProject ?? props.projects[0] ?? null);
  }, [autoFormOpen, loadPermissions, props.defaultProject, props.projects]);

  const loadAutomations = useCallback(() => {
    if (!bridge.automations.available()) return;
    bridge.automations
      .list()
      .then((res) => {
        setMachine(res.machine);
        setAutomations(res.automations);
      })
      .catch(() => {});
    bridge.automations
      .runs()
      .then((res) => {
        setAutoRuns(res.runs);
        props.onAutomationRunsChanged?.(res.runs);
      })
      .catch(() => {});
  }, [props.onAutomationRunsChanged]);

  const load = useCallback(() => {
    loadAutomations();
    bridge.night.status().then(setStatus).catch(() => setStatus(null));
    bridge.night.repeating().then(setRepeating).catch(() => setRepeating([]));
    bridge.night.list().then((answer) => {
      setData(answer);
      if (answer.reports[0]) bridge.night.report(answer.reports[0].name).then(setReport).catch(() => setReport(null));
    }).catch(() => {
      setData({ tasks: [], reports: [] });
    });
  }, [loadAutomations]);

  useEffect(load, [load]);

  const unifiedRuns = useMemo(
    () => mergeNightTasksIntoRuns(autoRuns, data?.tasks ?? [], props.seen, props.read ?? []),
    [autoRuns, data?.tasks, props.seen, props.read],
  );

  useEffect(() => {
    props.onAutomationRunsChanged?.(unifiedRuns);
  }, [unifiedRuns, props.onAutomationRunsChanged]);

  // A run opened from a thread's card (B40) counts as opened here (B41) and expands in the unified inbox.
  useEffect(() => {
    if (!props.openRun) return;
    props.onRead?.(props.openRun);
    const target = unifiedRuns.find(
      (r) => r.night_task_id === props.openRun || r.run_id === props.openRun || r.run_id === `night-${props.openRun}`,
    );
    if (target) {
      setExpandedAutoRun(target.run_id);
      if (target.archived) setRunsTab("all");
      if (!target.read && bridge.automations.available()) {
        bridge.automations.setRead(target.run_id, true).catch(() => {});
      }
    }
  }, [props.openRun, unifiedRuns.length]);

  const updateOneRun = (updated: AutomationRun) => {
    setAutoRuns((prev) => {
      const exists = prev.some((r) => r.run_id === updated.run_id);
      return exists ? prev.map((r) => (r.run_id === updated.run_id ? updated : r)) : [updated, ...prev];
    });
  };

  const markSingleRunRead = (run: AutomationRun, nextRead: boolean) => {
    if (nextRead && run.night_task_id) props.onRead?.(run.night_task_id);
    if (!bridge.automations.available()) return;
    bridge.automations.setRead(run.run_id, nextRead).then((res) => updateOneRun(res.run)).catch(notice);
  };

  const handleOpenInWork = (run: AutomationRun, auto: AutomationView | null) => {
    if (!run.read) {
      if (run.night_task_id) props.onRead?.(run.night_task_id);
      if (bridge.automations.available()) {
        bridge.automations.setRead(run.run_id, true).then((res) => updateOneRun(res.run)).catch(() => {});
      }
    }
    if (props.onOpenAutomationRun) {
      props.onClose();
      props.onOpenAutomationRun(run.read ? run : { ...run, read: true }, auto);
    } else if (run.thread_id && props.onOpenThread) {
      props.onClose();
      props.onOpenThread(run.thread_id);
    } else {
      setExpandedAutoRun(run.run_id);
    }
  };

  const handleMarkAllAutoRead = () => {
    const nowIso = new Date().toISOString();
    props.onSeen(nowIso);
    if (!bridge.automations.available()) return;
    const unreadItems = filterInboxRuns(unifiedRuns).filter((r) => !r.read);
    Promise.all(unreadItems.map((r) => bridge.automations.setRead(r.run_id, true)))
      .then(loadAutomations)
      .catch(notice);
  };

  const handleArchiveAllRead = () => {
    const readItems = archivableReadRuns(unifiedRuns);
    Promise.all(readItems.map((r) => bridge.automations.setArchive(r.run_id, true)))
      .then(loadAutomations)
      .catch(notice);
  };

  const waiting = data?.tasks.filter((entry) => !FINISHED.includes(entry.status)) ?? [];
  const autoIds = useMemo(() => new Set(automations.map((a) => a.id)), [automations]);
  const unmigratedRepeating = useMemo(
    () => (repeating ?? []).filter((entry) => !autoIds.has(entry.id)),
    [repeating, autoIds],
  );
  const openThread = props.onOpenThread ? (threadId: string) => { props.onClose(); props.onOpenThread?.(threadId); } : undefined;

  const create = () => {
    const words = withContext && props.fromThread ? withThreadContext(task, props.fromThread.title, props.fromThread.context) : task;
    const queued = repeat === "once"
      ? bridge.night.add(repo, words, test || null, node.trim() ? { on: node.trim() } : { bestOf })
      : bridge.night.every(repo, words, test || null, repeat, repeat === "weekly" ? { weekday } : repeat === "days" ? { days } : repeat === "every" ? { every: Number(every) } : repeat === "monthly" ? { day: Number(monthly) } : {});
    queued.then((text) => { if (repeat === "once" && withContext && props.fromThread?.context.length) props.onQueued?.(text); setSaid(text); setTask(""); setTest(""); setNode(""); setBestOf(null); setComposing(false); load(); }).catch(notice);
  };
  /** Opens "Schedule a task", empty or from a template's words (nothing is queued until Create). */
  const compose = (from?: NightTemplate) => {
    setTask(from?.task ?? "");
    setRepeat(from?.repeat ?? "once");
    setComposing(true);
  };
  const canCreate = Boolean(repo && task.trim() && !(repeat === "days" && !days.length));

  const dialog = (
    <div className="dialog-backdrop" onClick={() => setComposing(false)}>
      <section className="dialog schedule-task" role="dialog" aria-label="Schedule a task" onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => { if (event.key === "Escape") setComposing(false); }}>
        <header><h2>Schedule a task</h2><button className="icon" aria-label="Close" onClick={() => setComposing(false)}><Icon name="x" size={16} /></button></header>
        <textarea className="schedule-instructions" value={task} rows={4} autoFocus placeholder="Instructions…" aria-label="Task" onChange={(event) => setTask(event.target.value)} />
        <div className="schedule-group">
          <label className="schedule-row"><span>Repeat</span>
            <select value={repeat} aria-label="Repeat" onChange={(event) => setRepeat(event.target.value as typeof repeat)}>
              <option value="once">Tonight</option>
              <option value="daily">Every night</option>
              <option value="weekly">Every week</option>
              <option value="days">On chosen days</option>
              <option value="every">Every N nights</option>
              <option value="monthly">Every month</option>
            </select>
          </label>
          <div className="schedule-row"><span>Time</span><span className="schedule-time">{status?.window ? `At night, ${status.window}` : "At night"}</span></div>
          {repeat === "weekly" ? (
            <label className="schedule-row"><span>Day</span>
              <select value={weekday} aria-label="Day" onChange={(event) => setWeekday(event.target.value)}>
                {WEEKDAYS.map(([value, label]) => <option key={value} value={value}>{label}</option>)}
              </select>
            </label>
          ) : null}
          {repeat === "days" ? (
            <div className="schedule-row"><span>Days</span>
              <span className="night-days" role="group" aria-label="Days">
                {WEEKDAYS.map(([value, label]) => <label key={value} title={label}><input type="checkbox" checked={days.includes(value)} onChange={() => setDays(toggleDay(days, value))} />{label.slice(0, 3)}</label>)}
              </span>
            </div>
          ) : null}
          {repeat === "every" ? (
            <label className="schedule-row"><span>Nights between runs</span>
              <input className="night-number" type="number" min={1} max={365} value={every} aria-label="Nights between runs" title="Every this many nights, the first tonight (1 to 365)" onChange={(event) => setEvery(event.target.value)} />
            </label>
          ) : null}
          {repeat === "monthly" ? (
            <label className="schedule-row"><span>Day of the month</span>
              <input className="night-number" type="number" min={1} max={31} value={monthly} aria-label="Day of the month" title="This day of each month (1 to 31); in a shorter month, its last day" onChange={(event) => setMonthly(event.target.value)} />
            </label>
          ) : null}
        </div>
        <details className="schedule-advanced">
          <summary>Advanced</summary>
          <div className="schedule-group">
            <label className="schedule-row"><span>Project</span>
              <select value={repo} aria-label="Project" onChange={(event) => setRepo(event.target.value)}>
                {props.projects.map((folder) => <option key={folder} value={folder}>{folderBaseName(folder)}</option>)}
              </select>
            </label>
            <label className="schedule-row"><span>Test command</span>
              <input value={test} placeholder="optional" aria-label="Test command" onChange={(event) => setTest(event.target.value)} />
            </label>
            {repeat === "once" ? (
              <>
                <label className="schedule-row"><span>On a node</span>
                  <input value={node} placeholder="optional" aria-label="Node" title="Hand the task to another node, by the name ragon node list shows; it works it once" onChange={(event) => setNode(event.target.value)} />
                </label>
                <label className="schedule-row"><span>Attempts</span>
                  <select value={bestOf ?? ""} aria-label="Attempts" disabled={!!node.trim()} title={node.trim() ? "A node works a task sent to it once" : "How many attempts Night Shift makes; it keeps the best"} onChange={(event) => setBestOf(event.target.value ? Number(event.target.value) : null)}>
                    <option value="">As set</option>
                    {BEST_OF.map((count) => <option key={count} value={count}>{count === 1 ? "1 attempt" : `Best of ${count}`}</option>)}
                  </select>
                </label>
              </>
            ) : null}
          </div>
          {props.fromThread?.context.length ? (
            <label className="night-context"><input type="checkbox" checked={withContext} onChange={(event) => setWithContext(event.target.checked)} /> With what was said in <strong>{props.fromThread.title}</strong> (its latest {props.fromThread.context.length} messages)</label>
          ) : null}
        </details>
        <footer className="schedule-actions">
          <button className="pill" onClick={() => setComposing(false)}>Cancel</button>
          <button className="pill primary" disabled={!canCreate} onClick={create}>Create</button>
        </footer>
      </section>
    </div>
  );

  return (
    <>
      <section className="page scheduled-page" aria-label="Scheduled">
        <button className="icon page-close" aria-label="Close" onClick={props.onClose}><Icon name="x" size={16} /></button>
        <div className="page-hero">
          <span className="page-hero-icon" aria-hidden="true"><Icon name="clock" size={36} strokeWidth={1.5} /></span>
          <h2>Schedule a task</h2>
          <p>Automations run on your schedule in their own worktrees or in place; Night Shift works through queued tasks overnight. Nothing is merged or pushed.</p>
          <div className="page-hero-actions">
            {bridge.automations.available() ? (
              <button
                className="pill primary"
                onClick={() => {
                  setEditingAuto(null);
                  setAutoFormOpen(true);
                }}
              >
                New automation
              </button>
            ) : null}
            <button className={bridge.automations.available() ? "pill" : "pill primary"} onClick={() => compose()}>New task</button>
            <button className="pill" title="Starts the queue at once, if the machine is free" onClick={() => bridge.night.runNow().then(() => setSaid("Night Shift started; it gives way if the machine is busy.")).catch(notice)}>Run now</button>
          </div>
          {status ? <p className={`night-timer ${status.timer}`} role="status">{timerWords(status)}</p> : null}
        </div>

        {autoFormOpen ? (
          <AutomationForm
            key={editingAuto?.id ?? "new-automation"}
            editing={editingAuto}
            machine={machine}
            projects={props.projects}
            defaultProject={props.defaultProject}
            permissions={permissions}
            onProjectFocus={loadPermissions}
            onCancel={() => {
              setAutoFormOpen(false);
              setEditingAuto(null);
            }}
            onSaved={(saved) => {
              setAutoFormOpen(false);
              setEditingAuto(null);
              setSaid(`Saved automation ${saved.file?.name || saved.id}.`);
              loadAutomations();
            }}
            notice={notice}
          />
        ) : null}

        {said ? <div className="notice">{said}</div> : null}

        <AutomationsListSection
          automations={automations}
          machine={machine}
          onEdit={(item) => {
            setEditingAuto(item);
            setAutoFormOpen(true);
          }}
          onRunNow={(item) => {
            bridge.automations
              .runNow(item.id, { machine, owner: item.owner })
              .then((res) => {
                setSaid(`Queued run ${res.run_id} for ${item.file?.name || item.id}.`);
                loadAutomations();
              })
              .catch(notice);
          }}
          onToggleStatus={(item) => {
            if (!item.file) return;
            const nextStatus = item.file.status === "ACTIVE" ? "PAUSED" : "ACTIVE";
            bridge.automations
              .patch(item.id, { status: nextStatus }, { machine, owner: item.owner })
              .then(() => loadAutomations())
              .catch(notice);
          }}
          onDelete={(item) => {
            bridge.automations
              .remove(item.id, { machine, owner: item.owner })
              .then(() => {
                setSaid(`Moved automation ${item.file?.name || item.id} to trash.`);
                loadAutomations();
              })
              .catch(notice);
          }}
        />

        <AutomationRunsSection
          runs={unifiedRuns}
          automations={automations}
          tab={runsTab}
          onTabChange={setRunsTab}
          expandedRunId={expandedAutoRun}
          onToggleExpand={setExpandedAutoRun}
          defaultCwd={props.defaultProject}
          onOpenInWork={handleOpenInWork}
          onMarkRead={markSingleRunRead}
          onMarkAllRead={handleMarkAllAutoRead}
          onArchiveAllRead={handleArchiveAllRead}
          onToggleArchive={(run) => {
            bridge.automations.setArchive(run.run_id, !run.archived).then((res) => updateOneRun(res.run)).catch(notice);
          }}
          onTogglePin={(run) => {
            bridge.automations.setPin(run.run_id, !run.pinned).then((res) => updateOneRun(res.run)).catch(notice);
          }}
          onApply={(run, auto) => {
            bridge.automations
              .apply(run.run_id, applyTargetCwd(run, auto, props.defaultProject))
              .then((res) => {
                setSaid(res.message);
                updateOneRun(res.run);
              })
              .catch(notice);
          }}
          onDiscard={(run) => {
            bridge.automations
              .discard(run.run_id)
              .then((res) => {
                const snapMsg = res.snapshot_ref ? ` (snapshot saved at ${res.snapshot_ref})` : "";
                setSaid(res.discarded ? `Discarded worktree and branch for ${run.run_id}${snapMsg}.` : "No worktree or branch left to discard.");
                updateOneRun(res.run);
              })
              .catch(notice);
          }}
          onRunUpdated={updateOneRun}
          notice={notice}
        />

        <div className="template-grid" role="list" aria-label="Templates">
          {NIGHT_TEMPLATES.map((entry) => (
            <button key={entry.id} role="listitem" className="template-card" onClick={() => compose(entry)}>
              <span className="template-icon" aria-hidden="true"><Icon name={entry.icon} size={20} /></span>
              <span className="template-title">{entry.title}</span>
              <span className="template-text">{entry.description}</span>
            </button>
          ))}
        </div>
        {repeating === null || unmigratedRepeating.length === 0 ? null : <h3>Repeating</h3>}
        {repeating === null || unmigratedRepeating.length === 0 ? null : (
          <table className="shortcut-table">
            <tbody>
              {unmigratedRepeating.map((entry) => (
                <tr key={entry.id}>
                  <td>{entry.task.split("\n")[0]}{entry.test ? <span className="planned-note"> · test: {entry.test}</span> : null}</td>
                  <td className="planned-note">{folderBaseName(entry.repo)} · {cadenceWords(entry)}{entry.lastQueued ? ` · last queued ${entry.lastQueued}` : ""}{entry.lastError ? ` · not queued: ${entry.lastError}` : ""}</td>
                  <td className="shortcut-actions"><button className="link-button" onClick={() => bridge.night.dropRepeating(entry.id).then(load).catch(notice)}>Stop</button></td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {data === null || waiting.length === 0 ? null : <h3>Queued</h3>}
        {data === null || waiting.length === 0 ? null : (
          <table className="shortcut-table">
            <tbody>
              {waiting.map((entry) => (
                <tr key={entry.id}>
                  <td>{entry.task}{entry.test ? <span className="planned-note"> · test: {entry.test}</span> : null}</td>
                  <td className="planned-note">{folderBaseName(entry.repo)}{entry.on ? ` · on ${entry.on}` : ""}</td>
                  <td><span className={`night-status ${entry.status}`}>{entry.status}</span></td>
                  <td className="shortcut-actions">{entry.status === "queued" ? <button className="link-button" onClick={() => bridge.night.drop(entry.repo, entry.id).then(load).catch(notice)}>Drop</button> : null}</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
        {report ? (
          <>
            <h3>The latest report{data?.reports[0] ? ` (${data.reports[0].name.replace(/\.md$/, "")})` : ""}</h3>
            <div className="markdown night-report" dangerouslySetInnerHTML={{ __html: renderMarkdown(report) }} />
          </>
        ) : null}
        <NightArchive notice={notice} onOpenThread={openThread} />
      </section>
      {composing ? dialog : null}
    </>
  );
}
