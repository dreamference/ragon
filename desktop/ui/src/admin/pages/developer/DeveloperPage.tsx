import { askCatalogueFormIsTarget } from "../../production";
import { askAnchor } from "../../ask/anchors";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Confirmation, FieldFrame, NodeCommand, Once, describedBy, fieldHint, fieldProblem, keepsDraft, numberInput, submit } from "../../ActionForm";
import { Help } from "../../help/Help";
import { nodeCommand } from "../../nodeCommands";
import { catalogueText, en, type Area } from "../../english";
import {
  inputRisk,
  needsStepUp,
  type Action,
  type AdminTransport,
  type Inputs,
  type NodeInfo,
  type Request,
  type Session,
} from "../../transport";
import {
  loadSweBenchStatus,
  NETWORK_DEVELOPER_ACTIONS,
  parseInstancesInput,
  SWE_BENCH_PICK_LISTS,
  validateDeveloperInputs,
  type SweBenchStatusSnapshot,
} from "./developer";
import { developerText as text } from "./english";

const PRIMARY_RUN_FIELDS = new Set([
  "dataset",
  "instances",
  "subset",
  "limit",
  "name",
  "eval",
  "compat",
  "shard",
]);

export function DeveloperSettings({ node, enabled, onChange }: {
  node: NodeInfo;
  enabled: boolean;
  onChange(next: boolean): void;
}) {
  return (
    <section className="admin-developer-settings" aria-label={text.settingsHeading}>
      <h2>{text.settingsHeading} · {node.name}</h2>
      <label>
        <input
          {...askAnchor("settings", "settings.developer")}
          type="checkbox"
          checked={enabled}
          onChange={event => onChange(event.target.checked)}
        />
        {" "}
        {text.switchLabel}
      </label>
      <p className="admin-help">{text.switchHelp}</p>
      <p role="status">{enabled ? text.switchStateOn : text.switchStateOff}</p>
    </section>
  );
}

export function DeveloperField({ actionId, fieldKey, label, kind, value, rawText, picks, update, updateRawText, error, area, emptyChoices, choiceLabel, registerAnchor = true }: {
  actionId: string;
  registerAnchor?: boolean;
  area: Action["area"];
  error?: string;
  fieldKey: string;
  label: string;
  kind: string | string[];
  value: Inputs[string] | undefined;
  rawText: string;
  emptyChoices?: string;
  choiceLabel?(value: string): string;
  picks(list: string): string[];
  update(next?: Inputs[string]): void;
  updateRawText(next: string): void;
}) {
  const base = typeof kind === "string" ? kind.replace(/\?$/, "") : "";
  const required = !(typeof kind === "string" && kind.endsWith("?"));
  const id = `admin-dev-${actionId}-${fieldKey}`.replace(/[^A-Za-z0-9_-]/g, "-");
  const anchor = registerAnchor ? askAnchor(area, `${actionId}.${fieldKey}`) : {};
  const hint = fieldHint(kind);
  const help = <Help action={{ id: actionId, area }} field={fieldKey} />;
  const aria = { "aria-invalid": error ? true : undefined, "aria-describedby": describedBy(id, hint, error), "aria-required": required || undefined };

  if (Array.isArray(kind) || base.startsWith("one:") || base.startsWith("pick:")) {
    const options = Array.isArray(kind)
      ? kind
      : base.startsWith("one:")
        ? base.slice(4).split("|")
        : picks(base.slice(5));
    return (
      <FieldFrame id={id} label={label} required={required} hint={hint} help={help} error={error}>
        <select
          {...anchor}
          aria-label={label}
          required={required}
          {...aria}
          value={typeof value === "string" ? value : ""}
          onChange={event => update(event.target.value || undefined)}
        >
          <option value="">{en.choose}</option>
          {options.map(option => <option key={option} value={option}>{choiceLabel?.(option) ?? option}</option>)}
        </select>
      </FieldFrame>
    );
  }

  if (base === "bool") {
    return (
      <div className="admin-field" data-field={id}>
        <label>
          <input {...anchor}
            type="checkbox"
            checked={value === true}
            onChange={event => update(event.target.checked)}
          />
          {" "}
          {label}
        </label>
        {help}
      </div>
    );
  }

  if (base.startsWith("list:pick:") || base.startsWith("list:one:")) {
    const choices = base.startsWith("list:pick:")
      ? picks(base.slice("list:pick:".length))
      : base.slice("list:one:".length).split("|");
    const selected = Array.isArray(value) ? value : [];
    return (
      <fieldset {...anchor} className="admin-list-field" data-field={id} aria-describedby={describedBy(id, undefined, error)}>
        <legend>{label}{required && <> <span className="admin-required" aria-hidden="true">{en.fieldRequired}</span></>}</legend>
        {choices.length === 0 ? (
          <p className="admin-help">{emptyChoices ?? text.noRuns}</p>
        ) : (
          choices.map(choice => {
            const checked = selected.includes(choice);
            return (
              <label key={`${actionId}-${fieldKey}-${choice}`}>
                <input data-ask-part={`${actionId}.${fieldKey}`}
                  type="checkbox"
                  value={choiceLabel && choice}
                  checked={checked}
                  onChange={event => {
                    const next = event.target.checked
                      ? [...selected, choice]
                      : selected.filter(item => item !== choice);
                    update(next.length > 0 ? next : undefined);
                  }}
                />
                {" "}
                {choiceLabel?.(choice) ?? choice}
              </label>
            );
          })
        )}
        {help}
        {error && <p className="admin-field-error" id={`${id}-error`} role="alert">{error}</p>}
      </fieldset>
    );
  }

  if (base === "list:sweInstance") {
    return (
      <FieldFrame id={id} label={label} required={required} help={help} error={error}>
        <input
          {...anchor}
          type="text"
          aria-label={label}
          {...aria}
          value={rawText}
          autoComplete="off"
          onChange={event => updateRawText(event.target.value)}
        />
      </FieldFrame>
    );
  }

  const range = base.match(/^int:(-?\d+)\.\.(-?\d+)$/)?.slice(1);
  return (
    <FieldFrame id={id} label={label} required={required} hint={hint} help={help} error={error}>
      <input {...anchor}
        type={range ? "number" : base === "time" ? "time" : base === "secret" ? "password" : "text"}
        aria-label={label}
        min={range?.[0]}
        max={range?.[1]}
        required={required}
        {...aria}
        autoComplete="off"
        value={value === undefined || (typeof value === "number" && Number.isNaN(value)) ? "" : String(value)}
        onChange={event =>
          update(range ? numberInput(event.target) : event.target.value === "" ? undefined : event.target.value)
        }
      />
    </FieldFrame>
  );
}

/** A run's summary and, when it started a job, a direct way back to that job after the drawer is closed. */
export function RunOutcome({ summary, job, openJob, alert = false }: { summary: string; job?: string; openJob(id: string): void; alert?: boolean }) {
  if (!summary && !job) return null;
  return <p role={alert ? "alert" : "status"}>{summary}{job && <>{" "}
    <button type="button" data-admin-control="developer-view-job" onClick={() => openJob(job)}>{text.viewJob}</button></>}</p>;
}

/** One tool family: a heading with a short explanation, folded until opened so the page stays short. */
export function DeveloperFamily({ title, note, children }: { title: string; note: string; children: ReactNode }) {
  return <details className="admin-developer-group" aria-label={title}>
    <summary><h3 aria-level={2}>{title}</h3></summary>
    <p className="admin-help">{note}</p>
    {children}
  </details>;
}

/** A card on its own, or folded under its label inside a long family. */
function Fold({ folded, label, untitled, children }: { folded?: boolean; label: string; untitled?: boolean; children: ReactNode }) {
  return folded
    ? <details className="admin-action" aria-label={label}><summary><h4 aria-level={3}>{label}</h4></summary>{children}</details>
    : <section className="admin-action" aria-label={label}>{!untitled && <h4 aria-level={3}>{label}</h4>}{children}</section>;
}

export function TypedActionConfirmation(props: Parameters<typeof Confirmation>[0]) {
  const { action, node, inputs } = props;
  if (!action.catalogueForm) return <Confirmation {...props} />;
  const target = action.catalogueForm.target(node, inputs);
  return <Confirmation {...props} verb={catalogueText.confirmTarget(action.label, target)} />;
}

interface TypedActionCardProps {
  action: Action;
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  picksOf(list: string): string[];
  openJob(id: string): void;
  onCompleted?(): void;
  folded?: boolean;
}

export function TypedActionCard(props: TypedActionCardProps) {
  const command = nodeCommand(props.action);
  return command === undefined ? <RunnableCard {...props} />
    : <NodeCommand action={props.action} node={props.node} command={command} />;
}

function RunnableCard({ action, node, session, transport, picksOf, openJob, onCompleted, folded }: TypedActionCardProps) {
  const [inputs, setInputs] = useState<Inputs>({});
  const [rawLists, setRawLists] = useState<Record<string, string>>({});
  const [pending, setPending] = useState<Request>();
  const [required, setRequired] = useState(false);
  const [summary, setSummary] = useState("");
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [alerting, setAlerting] = useState(false);
  const form = useRef<HTMLFormElement>(null);
  const [job, setJob] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [once, setOnce] = useState<Record<string, string>>();
  const [greyed, setGreyed] = useState(false);
  const active = useRef(false);

  useEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);

  async function execute(request: Request, proof?: string) {
    setPending(undefined);
    setRequired(false);
    setBusy(true);
    setJob(undefined);
    try {
      const answer = await submit(transport, request, proof);
      if (!active.current) return;
      if (needsStepUp(answer)) {
        if (proof !== undefined) throw new Error(en.failed);
        setRequired(true);
        setPending(request);
        return;
      }
      setSummary(answer.summary);
      setOnce(answer.once);
      if (answer.greyed) {
        setGreyed(true);
        return;
      }
      if (keepsDraft(answer)) {
        setSummary(`${answer.summary} ${en.notDone}`);
        setAlerting(true);
        return;
      }
      setJob(answer.job);
      if (answer.job) openJob(answer.job);
      onCompleted?.();
      setInputs({});
      setRawLists({});
    } catch {
      if (active.current) { setSummary(`${en.failed} ${en.notDone}`); setAlerting(true); }
    } finally {
      if (active.current) setBusy(false);
    }
  }

  function buildPreparedInputs(): { values: Inputs } | { error: string } {
    const problems: Record<string, string> = {};
    for (const [key, field] of entries) {
      const base = typeof field.kind === "string" ? field.kind.replace(/\?$/, "") : "";
      const required = !(typeof field.kind === "string" && field.kind.endsWith("?"));
      if (base === "list:sweInstance") {
        const parsed = parseInstancesInput(rawLists[key] ?? "");
        if ("error" in parsed) problems[key] = parsed.error;
        else if (required && parsed.items.length === 0) problems[key] = en.fieldEnter(field.label);
        continue;
      }
      if (base.startsWith("list:")) {
        const chosen = inputs[key];
        if (required && !(Array.isArray(chosen) && chosen.length > 0)) problems[key] = en.fieldChoose(field.label);
        continue;
      }
      const problem = fieldProblem(field.kind, field.label, inputs[key]);
      if (problem) problems[key] = problem;
    }
    setErrors(problems);
    const first = Object.keys(problems)[0];
    if (first) {
      const id = `admin-dev-${action.id}-${first}`.replace(/[^A-Za-z0-9_-]/g, "-");
      form.current?.querySelector<HTMLElement>(`[data-field="${id}"] input, [data-field="${id}"] select`)?.focus();
      return { error: en.fieldCheck };
    }
    const values: Inputs = { ...inputs };
    for (const [key, field] of Object.entries(action.inputs)) {
      const base = typeof field.kind === "string" ? field.kind.replace(/\?$/, "") : "";
      if (base === "list:sweInstance") {
        const parsed = parseInstancesInput(rawLists[key] ?? "");
        if ("error" in parsed) return parsed;
        if (parsed.items.length > 0) values[key] = parsed.items;
        else delete values[key];
      } else if (field.kind === "bool" && values[key] === undefined) {
        values[key] = false;
      }
    }
    if (action.id === "audit.egress" && values.surface === "docs") {
      delete values.prompt;
    }
    const validationError = action.catalogueForm ? action.catalogueForm.validate(values, picksOf)
      : validateDeveloperInputs(action.id, values);
    if (validationError) return { error: validationError };
    return { values };
  }

  const entries = Object.entries(action.inputs).filter(([key]) =>
    !(action.id === "audit.egress" && key === "prompt" && inputs.surface === "docs"),
  );
  const primaryEntries = action.id === "swe-bench.run"
    ? entries.filter(([key]) => PRIMARY_RUN_FIELDS.has(key))
    : entries;
  const advancedEntries = action.id === "swe-bench.run"
    ? entries.filter(([key]) => !PRIMARY_RUN_FIELDS.has(key))
    : [];

  const registerAnchor = !action.catalogueForm || askCatalogueFormIsTarget(action);
  const renderEntry = ([key, field]: [string, Action["inputs"][string]]) => (
    <DeveloperField
      key={key}
      actionId={action.id}
      registerAnchor={registerAnchor}
      area={action.area}
      error={errors[key]}
      fieldKey={key}
      label={field.label}
      kind={field.kind}
      choiceLabel={field.choiceLabel}
      value={inputs[key]}
      rawText={rawLists[key] ?? ""}
      picks={picksOf}
      emptyChoices={action.catalogueForm && catalogueText.emptyChoices}
      update={value => {
        setErrors(previous => {
          if (!(key in previous)) return previous;
          const next = { ...previous };
          delete next[key];
          return next;
        });
        setInputs(previous => {
          const next = { ...previous };
          if (value === undefined) delete next[key];
          else next[key] = value;
          return next;
        });
      }}
      updateRawText={raw => setRawLists(previous => ({ ...previous, [key]: raw }))}
    />
  );

  const unavailable = action.catalogueForm?.unavailable;
  return (
    <Fold folded={folded} label={action.label} untitled={!!action.catalogueForm}>
      {NETWORK_DEVELOPER_ACTIONS.has(action.id) && (
        <p className="admin-help">{text.networkNote}</p>
      )}
      <form
        ref={form}
        noValidate
        onSubmit={event => {
          event.preventDefault();
          if (busy || greyed || unavailable) return;
          const prepared = buildPreparedInputs();
          if ("error" in prepared) {
            setSummary(prepared.error);
            setJob(undefined);
            setAlerting(true);
            return;
          }
          setAlerting(false);
          const request: Request = { action: action.id, node: node.id, inputs: prepared.values };
          const risk = inputRisk(action, prepared.values);
          if (risk === "risky" || risk === "danger") setPending(request);
          else void execute(request);
        }}
      >
        {primaryEntries.map(renderEntry)}
        {advancedEntries.length > 0 && (
          <details>
            <summary>{text.advancedOptions}</summary>
            {advancedEntries.map(renderEntry)}
          </details>
        )}
        <button {...(registerAnchor ? askAnchor(action.area, action.id) : {})} data-admin-control={action.id} disabled={busy || greyed || !!unavailable}>{action.label}</button>
      </form>
      {unavailable && <p>{unavailable}</p>}
      {action.command(inputs) && <details>
        <summary>{en.command}</summary>
        <code>{action.command(inputs)}</code>
      </details>}
      {once && <Once values={once} close={() => setOnce(undefined)} />}
      <RunOutcome summary={summary} job={job} openJob={openJob} alert={alerting} />
      {pending && (
        <TypedActionConfirmation
          action={action}
          inputs={pending.inputs}
          node={node}
          accounts={session.accounts}
          stepUp={required}
          close={() => {
            setPending(undefined);
            setRequired(false);
          }}
          confirm={proof =>
            void execute(
              pending,
              required || inputRisk(action, pending.inputs) === "danger" ? proof : undefined,
            )
          }
        />
      )}
    </Fold>
  );
}

export function DeveloperPage({ node, session, transport, openJob, openArea }: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
  openArea?(area: Area, nodeId?: string): void;
}) {
  const [sweStatus, setSweStatus] = useState<SweBenchStatusSnapshot | null>(null);
  const [loadedPicks, setLoadedPicks] = useState<Record<string, string[]>>({});
  const actions = transport.catalogue(node.id).filter(action => action.area === "developer");

  useEffect(() => {
    let active = true;
    setSweStatus(null);
    setLoadedPicks({});
    const hasSweStatus = transport.catalogue(node.id).some(action => action.id === "swe-bench.status");
    async function refresh() {
      if (hasSweStatus) {
        const next = await loadSweBenchStatus(transport, node.id);
        if (!active) return;
        setSweStatus(next);
      }
      if (transport.fetchPicks) {
        const entries = await Promise.all(
          SWE_BENCH_PICK_LISTS.map(async list => {
            try {
              return [list, await transport.fetchPicks!(node.id, list)] as const;
            } catch {
              return [list, []] as const;
            }
          }),
        );
        if (!active) return;
        setLoadedPicks(Object.fromEntries(entries));
      }
    }
    void refresh();
    return () => { active = false; };
  }, [node.id, transport]);

  const picksOf = (list: string): string[] => {
    const fromTransport = transport.picks(node.id, list);
    if (fromTransport.length > 0) return fromTransport;
    if (loadedPicks[list]?.length) return loadedPicks[list];
    if (!sweStatus) return [];
    if (list === "swe-bench.runs") return sweStatus.runs;
    if (list === "swe-bench.lists") return sweStatus.lists;
    if (list === "swe-bench.files") return sweStatus.files;
    if (list === "swe-bench.images") return sweStatus.images;
    return [];
  };

  const refreshSwe = () => {
    if (!actions.some(action => action.id === "swe-bench.status")) return;
    void loadSweBenchStatus(transport, node.id).then(setSweStatus).catch(() => {});
  };

  const byIds = (ids: readonly string[]) =>
    ids.map(id => actions.find(entry => entry.id === id)).filter((entry): entry is Action => entry !== undefined);

  const egressActions = byIds(["audit.egress"]);
  const buildActions = byIds(["codex.build", "desktop.build"]);
  const codexTestActions = byIds(["codex.test"]);
  const sweActions = byIds([
    "swe-bench.status",
    "swe-bench.smoke",
    "swe-bench.setup",
    "swe-bench.build-images",
    "swe-bench.run",
    "swe-bench.eval",
    "swe-bench.report",
    "swe-bench.clean",
    "swe-bench.pin-images",
    "swe-bench.shard",
    "swe-bench.merge",
  ]);

  if (actions.length === 0) return <p>{en.unavailable}</p>;

  return (
    <div className="admin-developer">
      <section className="admin-developer-header" aria-label={text.title}>
        <p>{text.jobsNote}</p>
        {openArea && (
          <button type="button" onClick={() => openArea("jobs")}>{text.openJobs}</button>
        )}
      </section>

      {egressActions.length > 0 && (
        <DeveloperFamily title={text.sectionEgress} note={text.sectionEgressNote}>
          {egressActions.map(action => (
            <TypedActionCard
              key={`${node.id}-${action.id}`}
              {...{ action, node, session, transport, picksOf, openJob }}
            />
          ))}
        </DeveloperFamily>
      )}

      {buildActions.length > 0 && (
        <DeveloperFamily title={text.sectionBuilds} note={text.sectionBuildsNote}>
          {buildActions.map(action => (
            <TypedActionCard
              key={`${node.id}-${action.id}`}
              {...{ action, node, session, transport, picksOf, openJob }}
            />
          ))}
        </DeveloperFamily>
      )}

      {codexTestActions.length > 0 && (
        <DeveloperFamily title={text.sectionCodexTests} note={text.sectionCodexTestsNote}>
          {codexTestActions.map(action => (
            <TypedActionCard
              key={`${node.id}-${action.id}`}
              {...{ action, node, session, transport, picksOf, openJob }}
            />
          ))}
        </DeveloperFamily>
      )}

      {sweActions.length > 0 && (
        <DeveloperFamily title={text.sectionSweBench} note={text.sectionSweBenchNote}>
          <section className="admin-swe-status" aria-label={text.sweBenchStatusHeading}>
            <h4 aria-level={3}>{text.sweBenchStatusHeading}</h4>
            {sweStatus?.greyedReason ? (
              <p role="status">{sweStatus.greyedReason}</p>
            ) : sweStatus ? (
              <dl>
                <dt>{text.harness}</dt>
                <dd>{sweStatus.harnessVersion ? `swebench ${sweStatus.harnessVersion}` : text.harnessMissing}</dd>
                <dt>{text.smoke}</dt>
                <dd>{sweStatus.smokePassed ? text.smokePassed : text.smokePending}</dd>
                <dt>{text.recordedRuns}</dt>
                <dd>{sweStatus.runs.length > 0 ? sweStatus.runs.join(", ") : text.noRuns}</dd>
                <dt>{text.validate}</dt>
                <dd>{text.validated(sweStatus.validatedCount, sweStatus.rejectedCount)}</dd>
              </dl>
            ) : (
              <p>{text.statusUnavailable}</p>
            )}
          </section>
          {sweActions.map(action => (
            <TypedActionCard
              key={`${node.id}-${action.id}`}
              {...{ action, node, session, transport, picksOf, openJob }}
              onCompleted={refreshSwe}
              folded
            />
          ))}
        </DeveloperFamily>
      )}
    </div>
  );
}
