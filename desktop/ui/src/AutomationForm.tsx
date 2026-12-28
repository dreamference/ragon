// The form that makes or edits an automation in Scheduled (`[features] scheduled_view`,
// specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §3.3, §5, §9): the schedule with its next five runs, the
// projects, where it runs, its limits, and the permissions an unattended run gets.

import { useEffect, useMemo, useState } from "react";

import {
  effectiveRunIn,
  folderName,
  type AutomationView,
  type CatchUpPolicy,
  type NotifyPolicy,
  type ResolvedAutomationPermissions,
  type RunMode,
} from "./automations";
import * as bridge from "./bridge";
import { useDesktopText } from "./i18n/desktop";
import { Icon } from "./icons";
import { buildPresetRrule, previewRrule, WEEKDAY_CODES, WEEKDAY_LABELS, type SchedulePreset, type WeekdayCode } from "./rrule";

function localTimezone(): string {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";
  } catch {
    return "UTC";
  }
}

export interface AutomationFormProps {
  editing: AutomationView | null;
  machine: string | null;
  projects: string[];
  defaultProject: string | null;
  permissions: ResolvedAutomationPermissions;
  /** Null when the owning scheduler does not supply its time zone. */
  timezone?: string | null;
  nowMs?: number;
  onProjectFocus?: (cwd: string | null) => void;
  onCancel: () => void;
  onSaved: (saved: AutomationView) => void;
  notice: (error: unknown) => void;
}

export function AutomationForm(props: AutomationFormProps) {
  const { editing, permissions, notice } = props;
  const { text, line } = useDesktopText();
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
  const [catchUp, setCatchUp] = useState<CatchUpPolicy>(editing?.sidecar.catch_up ?? "once");
  const [catchUpHours, setCatchUpHours] = useState(String(editing?.sidecar.catch_up_hours ?? 12));
  const [maxMinutes, setMaxMinutes] = useState(String(editing?.sidecar.max_minutes ?? 30));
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

  const zoneKnown = props.timezone !== null;
  // Validate the rule even when the owner cannot supply a zone for its preview.
  const tz = props.timezone ?? (zoneKnown ? localTimezone() : "UTC");

  // The time is read with the rule, not on every render: the next runs of an old heartbeat take a while.
  const schedulePreview = useMemo(() => {
    try {
      const now = props.nowMs ?? Date.now();
      const floor = file?.kind === "heartbeat" ? 5 : null;
      const result = previewRrule({
        rrule: effectiveRrule,
        timezone: tz,
        createdAtMs: file?.created_at ?? now,
        afterMs: now,
        limit: 5,
        floorMinutes: floor,
      });
      return { ok: true as const, ...result };
    } catch (err) {
      return { ok: false as const, error: (err as Error).message };
    }
  }, [effectiveRrule, tz, file?.created_at, props.nowMs, file?.kind]);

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

  const canSave = Boolean(name.trim() && prompt.trim() && schedulePreview.ok && !saving);

  const submit = () => {
    if (!canSave) return;
    const parsedMaxMin = Math.max(1, Math.min(90, Number(maxMinutes) || 30));
    const parsedCatchHours = Math.max(1, Math.min(168, Number(catchUpHours) || 12));
    const targetOwner = editing?.owner ?? props.machine ?? undefined;
    const sidecar: Record<string, unknown> = {
      run_in: runIn,
      notify: notifyPolicy,
      catch_up: catchUp,
      catch_up_hours: parsedCatchHours,
      max_minutes: parsedMaxMin,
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
            // Emptied is sent as null: what is not sent stays as it was.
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
            ...(model.trim() ? { model: model.trim() } : {}),
            ...(effort ? { reasoning_effort: effort } : {}),
            extra: { execution_environment: runIn },
            sidecar,
          },
          { machine: props.machine, owner: targetOwner ?? null },
        );

    req
      .then((res) => {
        // A scheduler from before null cleared these two drops it and answers with what it kept.
        const saved = res.automation.file;
        if (editing && ((!model.trim() && saved?.model) || (!effort && saved?.reasoning_effort))) notice(line("autoOldScheduler", { device: editing.owner }));
        else props.onSaved(res.automation);
      })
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
          {schedulePreview.ok ? zoneKnown ? (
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
            <p className="planned-note">The scheduler’s time zone is unavailable.</p>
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
                <span>{folderName(folder)}</span>
              </label>
            ))}
            {cwds
              .filter((folder) => !props.projects.includes(folder))
              .map((folder) => (
                <label key={folder} className="automation-project-chip" title={folder}>
                  <input type="checkbox" checked onChange={() => toggleProject(folder)} />
                  <span>{folderName(folder)}</span>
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
          {(file?.model && !model.trim()) || (file?.reasoning_effort && !effort) ? (
            <p className="planned-note">{text("autoEmptyModel")}</p>
          ) : null}
          <label className="schedule-row">
            <span>Notify</span>
            <select value={notifyPolicy} aria-label="Notify" onChange={(e) => setNotifyPolicy(e.target.value as NotifyPolicy)}>
              <option value="findings">Runs with findings only</option>
              <option value="always">Every run</option>
              <option value="never">Never</option>
            </select>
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
