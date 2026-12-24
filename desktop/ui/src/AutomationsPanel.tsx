// Automations in Scheduled (`[features] scheduled_view`, off by default;
// specs/DREAMFERENCE_RAGON_AUTOMATIONS.md §4.5, §4.6): the automations of this machine and of the
// machines paired with it, the form that makes one, the inbox of runs worth a look, and every run.
// The automations come from `ragon web` or this computer's store; the runs from `ragon web` alone
// (desktop/electron/src/automations.ts).

import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";

import { AutomationForm } from "./AutomationForm";
import { AutomationRunBanner } from "./AutomationRunBanner";
import {
  archivableReadRuns,
  automationBadgeState,
  effectiveRunIn,
  filterInboxRuns,
  folderName,
  isConsecutiveSkipAlert,
  isNightAutomation,
  isNightResult,
  resolveAutomationPermissions,
  runSummaryLine,
  runTitle,
  sortAllRuns,
  stampWords,
  unreadInboxRuns,
  type AutomationRun,
  type AutomationView,
  type ResolvedAutomationPermissions,
} from "./automations";
import * as bridge from "./bridge";
import { describeRrule } from "./rrule";

const said = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/**
 * Off Linux nothing runs the automations saved on this computer: with `[features] scheduled_view` off,
 * Scheduled names them and says so. Shows nothing while there are none.
 */
export function SavedAutomationsNote() {
  const [listed, setListed] = useState<{ why: string; names: string[] } | null>(null);
  useEffect(() => {
    let shown = true;
    bridge.automations.list().then(({ automations, not_run_here: why }) => {
      if (shown && why && automations.length) setListed({ why, names: automations.map((item) => item.file?.name?.trim() || item.id) });
    }).catch(() => {}); // No answer: nothing is known to be saved here.
    return () => { shown = false; };
  }, []);
  return listed ? <p className="planned-note" role="status">{listed.why} Saved here: {listed.names.join(", ")}.</p> : null;
}

interface ListProps {
  /** Nothing on this computer runs its automations. */
  notRun: boolean;
  automations: readonly AutomationView[];
  onEdit: (item: AutomationView) => void;
  onRunNow: (item: AutomationView) => void;
  onToggleStatus: (item: AutomationView) => void;
  onDelete: (item: AutomationView) => void;
}

function AutomationsList(props: ListProps) {
  if (props.automations.length === 0) return null;
  return (
    <section aria-label="The list of automations">
      <table className="shortcut-table">
        <tbody>
          {props.automations.map((item) => {
            const badge = automationBadgeState(item);
            const isNight = isNightAutomation(item, null);
            const title = item.file?.name?.trim() || item.id;
            const projectsLabel = (item.file?.cwds ?? []).map(folderName).join(", ");
            const scheduleLabel = item.file ? describeRrule(item.file.rrule) : "Invalid TOML";
            const nextDue = stampWords(item.next_due_ms);
            return (
              <tr key={item.id} className={`automation-row state-${badge}`}>
                <td>
                  <strong>{title}</strong>
                  {isNight ? <span className="night-status automation-tag">Night Shift</span> : null}
                  {props.notRun && !item.foreign ? <span className="planned-note"> · does not run here</span> : null}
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
                      {props.notRun ? null : <button className="link-button" onClick={() => props.onRunNow(item)}>Run now</button>}
                      {props.notRun && item.file.status !== "ACTIVE" ? null : (
                        <button className="link-button" onClick={() => props.onToggleStatus(item)}>
                          {item.file.status === "ACTIVE" ? "Pause" : "Resume"}
                        </button>
                      )}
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

interface RunsProps {
  runs: readonly AutomationRun[];
  automations: readonly AutomationView[];
  shownFolder: string | null;
  /** The run whose details are open at first. */
  openRun: string | null;
  onOpen: (run: AutomationRun, automation: AutomationView | null) => void;
  onMark: (runs: readonly AutomationRun[], what: "read" | "archive", value: boolean) => void;
  onRunUpdated: (run: AutomationRun) => void;
  notice: (error: unknown) => void;
  night: boolean;
  openTask: string | null;
}

function AutomationRuns(props: RunsProps) {
  const [tab, setTab] = useState<"inbox" | "all">(props.openRun ? "all" : "inbox");
  const [opened, setOpened] = useState<string | null>(props.openRun);
  const byId = useMemo(() => new Map(props.automations.map((entry) => [entry.id, entry])), [props.automations]);
  const inbox = useMemo(() => filterInboxRuns(props.runs), [props.runs]);
  const all = useMemo(() => sortAllRuns(props.runs), [props.runs]);
  const unread = unreadInboxRuns(props.runs).length;
  const done = archivableReadRuns(props.runs);
  const shown = tab === "inbox" ? inbox : all;
  // A chat's Night Shift card opens on its task's run, once the runs are read.
  const wanted = useRef(props.openTask);
  useEffect(() => {
    const run = wanted.current ? props.runs.find((entry) => isNightResult(entry) && entry.night_task_id === wanted.current) : undefined;
    if (!run) return;
    wanted.current = null;
    setTab("all");
    setOpened(run.run_id);
    if (!run.read) props.onMark([run], "read", true);
  }, [props.runs]);
  return (
    <section className="automation-runs" aria-label="Automation runs">
      <div className="night-inbox-head">
        <nav className="review-scopes" aria-label="Which runs">
          <button className={tab === "inbox" ? "selected" : ""} aria-pressed={tab === "inbox"} onClick={() => setTab("inbox")}>
            Runs to look at{unread ? <span className="count" aria-label={`${unread} unread`}>{unread}</span> : null}
          </button>
          <button className={tab === "all" ? "selected" : ""} aria-pressed={tab === "all"} onClick={() => setTab("all")}>All runs ({all.length})</button>
        </nav>
        {tab === "inbox" ? (
          <span className="automation-bulk">
            {unread ? <button className="link-button" onClick={() => props.onMark(inbox.filter((run) => !run.read), "read", true)}>Mark these as read</button> : null}
            {done.length ? <button className="link-button" onClick={() => props.onMark(done, "archive", true)}>Archive what is read</button> : null}
          </span>
        ) : null}
      </div>
      {shown.length === 0 ? <p className="empty small">{tab === "inbox" ? "Nothing to look at." : "No automation has run yet."}</p> : (
        <table className="shortcut-table">
          <tbody>
            {shown.map((run) => {
              const automation = byId.get(run.automation_id) ?? null;
              const fresh = !run.read && !run.archived;
              const open = opened === run.run_id;
              const night = props.night && isNightResult(run);
              return (
                <Fragment key={run.run_id}>
                  <tr className={`night-run${fresh ? " unseen" : ""}${open ? " open" : ""}`}>
                    <td>
                      <button className="link-button" title={night ? "Show what the run left" : "Open the run's chat in Work, with what it left"} onClick={() => {
                        // A run that never started has no thread: what it left is all there is.
                        if (run.thread_id && !night) return props.onOpen(run, automation);
                        setOpened(night && open ? null : run.run_id);
                        if (fresh) props.onMark([run], "read", true);
                      }}>
                        {night ? runTitle(run, automation) : automation?.file?.name?.trim() || run.automation_id}: {runSummaryLine(run)}
                      </button>
                      {isNightAutomation(automation, run) ? <span className="night-status automation-tag">Night Shift</span> : null}
                      {run.pinned ? <span className="night-status automation-tag">Pinned</span> : null}
                      {isConsecutiveSkipAlert(run) ? <span className="night-status failed automation-tag">Skipped 3 times in a row</span> : null}
                    </td>
                    <td className="planned-note">{[night && run.night_repo ? folderName(run.night_repo) : (automation?.file?.cwds ?? []).map(folderName).join(", "), stampWords(run.ended_at_ms ?? run.scheduled_at_ms)].filter(Boolean).join(" · ")}</td>
                    <td><span className={`night-status ${run.state}`}>{run.state.replace("_", " ")}</span></td>
                    <td className="shortcut-actions">
                      <button className="link-button" aria-expanded={open} onClick={() => setOpened(open ? null : run.run_id)}>{open ? "Hide" : "Details"}</button>
                      <button className="link-button" onClick={() => props.onMark([run], "read", !run.read)}>{run.read ? "Mark unread" : "Mark read"}</button>
                    </td>
                  </tr>
                  {open ? (
                    <tr className="night-details"><td colSpan={4}>
                      <AutomationRunBanner run={run} automation={automation} cwd={props.shownFolder} notice={props.notice} onRunUpdated={props.onRunUpdated}
                        night={night} onOpenChat={(thread) => props.onOpen({ ...run, thread_id: thread }, automation)} />
                    </td></tr>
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

export interface AutomationsPanelProps {
  projects: string[];
  defaultProject: string | null;
  /** Opens on the form of a new automation (`ragon://automations`). */
  openCreate?: boolean;
  /** Opens on this run's details (`ragon://automations/<run>`). */
  openRun?: string | null;
  /** The permissions a run in this folder gets (`config/read`, `configRequirements/read`). */
  permissions: (cwd: string | null) => Promise<ResolvedAutomationPermissions>;
  onOpenRun: (run: AutomationRun, automation: AutomationView | null) => void;
  /** The runs, each time they change here: the badge of Scheduled. With `night`, null when they could not be read. */
  onRuns?: (runs: readonly AutomationRun[] | null) => void;
  /** Night Shift's results are runs like the others (`[features] night_in_scheduled`). */
  night?: boolean;
  /** The Night Shift task to open on (a chat's card). */
  openTask?: string | null;
  notice: (error: unknown) => void;
}

export function AutomationsPanel(props: AutomationsPanelProps) {
  const { notice, onRuns, permissions: resolve, night = false } = props;
  const [machine, setMachine] = useState<string | null>(null);
  const [automations, setAutomations] = useState<AutomationView[]>([]);
  const [runs, setRuns] = useState<AutomationRun[]>([]);
  /** Whether the runs were read: null before the first answer. */
  const [known, setKnown] = useState<boolean | null>(null);
  /** Why nothing on this computer runs its automations (`not_run_here`). */
  const [notRun, setNotRun] = useState<string | null>(null);
  /** Why the automations or the runs could not be read. */
  const [refused, setRefused] = useState<string | null>(null);
  const [form, setForm] = useState<{ editing: AutomationView | null } | null>(props.openCreate ? { editing: null } : null);
  const [told, setTold] = useState<string | null>(null);
  const [permissions, setPermissions] = useState<ResolvedAutomationPermissions>(() => resolveAutomationPermissions({}));

  const load = useCallback(async () => {
    const [listed, ran] = await Promise.allSettled([bridge.automations.list(), bridge.automations.runs()]);
    if (listed.status === "fulfilled") {
      setMachine(listed.value.machine);
      setAutomations(listed.value.automations);
      setNotRun(listed.value.not_run_here ?? null);
    }
    if (ran.status === "fulfilled") setRuns(ran.value.runs);
    setKnown((before) => before === true || ran.status === "fulfilled");
    // Without a scheduler there are no runs to read: `notRun` says why.
    const failed = listed.status === "rejected" ? listed : ran.status === "rejected" && !listed.value.not_run_here ? ran : null;
    setRefused(failed ? said(failed.reason) : null);
  }, []);
  useEffect(() => { void load(); }, [load]);
  useEffect(() => { if (!night || known !== null) onRuns?.(night && !known ? null : runs); }, [runs, known, night, onRuns]);
  useEffect(() => { if (props.openCreate) setForm({ editing: null }); }, [props.openCreate]);

  const showPermissions = useCallback((cwd: string | null) => { resolve(cwd).then(setPermissions).catch(notice); }, [resolve, notice]);
  const updated = useCallback((run: AutomationRun) => setRuns((all) => all.map((entry) => (entry.run_id === run.run_id ? run : entry))), []);
  const mark = (marked: readonly AutomationRun[], what: "read" | "archive", value: boolean) => {
    void Promise.allSettled(marked.map((run) => bridge.automations.mark(run.run_id, what, value))).then((answers) => {
      for (const answer of answers) if (answer.status === "fulfilled") updated(answer.value.run);
      const failed = answers.find((answer) => answer.status === "rejected");
      if (failed) notice(failed.reason);
    });
  };
  const change = (made: Promise<string>) => { made.then((words) => { setTold(words); return load(); }).catch(notice); };
  const nameOf = (item: AutomationView) => item.file?.name?.trim() || item.id;
  const at = (item: AutomationView): bridge.AutomationPlace => ({ machine, owner: item.owner });

  return (
    <section className="automations" aria-label="Automations">
      <div className="night-inbox-head">
        <h3>Automations</h3>
        {notRun ? null : <button className="pill" onClick={() => setForm({ editing: null })}>New automation</button>}
      </div>
      {notRun ? <p className="warn" role="status">{notRun}</p> : null}
      {refused ? <p className="planned-note" role="status">{refused}</p> : null}
      {told ? <div className="notice" role="status">{told}</div> : null}
      {form && !(notRun && !form.editing) ? (
        <AutomationForm
          key={form.editing?.id ?? "new"} editing={form.editing} machine={machine} projects={props.projects} defaultProject={props.defaultProject}
          permissions={permissions} onProjectFocus={showPermissions} notice={notice} onCancel={() => setForm(null)}
          onSaved={(saved) => {
            setForm(null);
            setTold(`Saved ${nameOf(saved)}.`);
            void load();
          }}
        />
      ) : null}
      <AutomationsList
        automations={automations} notRun={notRun !== null}
        onEdit={(editing) => setForm({ editing })}
        onRunNow={(item) => change(bridge.automations.runNow(item.id, at(item)).then(() => `${nameOf(item)} starts now.`))}
        onToggleStatus={(item) => {
          const status = item.file?.status === "ACTIVE" ? "PAUSED" : "ACTIVE";
          change(bridge.automations.patch(item.id, { status }, at(item)).then(() => `${nameOf(item)} is ${status === "ACTIVE" ? "active" : "paused"}.`));
        }}
        onDelete={(item) => change(bridge.automations.remove(item.id, at(item)).then(() => `${nameOf(item)} is deleted; its files are in automations-trash.`))}
      />
      <AutomationRuns
        runs={runs} automations={automations} shownFolder={props.defaultProject} openRun={props.openRun ?? null} night={night} openTask={night ? props.openTask ?? null : null} onMark={mark} onRunUpdated={updated} notice={notice}
        onOpen={(run, automation) => {
          if (!run.read) mark([run], "read", true);
          props.onOpenRun({ ...run, read: true }, automation);
        }}
      />
    </section>
  );
}
