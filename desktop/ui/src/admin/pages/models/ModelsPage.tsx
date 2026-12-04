import { useEffect, useState, useSyncExternalStore } from "react";
import { Confirmation } from "../../ActionForm";
import { en } from "../../english";
import type { Action, AdminTransport, Inputs, Job, NodeInfo, Session } from "../../transport";
import { ModelsController, type ModelsState } from "./controller";
import { modelsText as t } from "./english";
import { formatBytes } from "./models";

export interface ModelsForms {
  downloadModel: string;
  downloadAll: boolean;
  tensorize: boolean;
  switchModel: string;
  inspectDeep: boolean;
  diffusionModel: string;
  syncTarget: string;
  syncModel: string;
  adapterName: string;
  adapterRepo: string;
  adapterCommit: string;
  adapterConfirmation: string;
  adapterThirdParty: boolean;
  adapterToken: string;
  verifyName: string;
}

export const emptyForms = (defaultModel = ""): ModelsForms => ({
  downloadModel: "",
  downloadAll: false,
  tensorize: false,
  switchModel: defaultModel,
  inspectDeep: false,
  diffusionModel: "",
  syncTarget: "",
  syncModel: defaultModel,
  adapterName: "",
  adapterRepo: "",
  adapterCommit: "",
  adapterConfirmation: "",
  adapterThirdParty: false,
  adapterToken: "",
  verifyName: "",
});

function ShowCommand({ action, inputs }: { action: Action; inputs: Inputs }) {
  const safeInputs: Inputs = Object.fromEntries(
    Object.entries(inputs).map(([key, value]) => [
      key,
      String(action.inputs[key]?.kind ?? "").startsWith("secret") ? "<secret>" : value,
    ]),
  );
  return (
    <details>
      <summary>{en.command}</summary>
      <code>{action.command(safeInputs)}</code>
    </details>
  );
}

const resultLabels: Record<string, string> = {
  model: "Model", architecture: "Architecture", sizeBytes: "Size", context: "Context",
  quantization: "Quantization", drafter: "Drafter", path: "Path", checksum: "Checksum",
  bytesFetched: "Bytes fetched", bytesCopied: "Bytes copied", bytesFreed: "Bytes freed",
};

export function ModelResultFields({ fields }: { fields?: Record<string, unknown> }) {
  const entries = Object.entries(fields ?? {}).filter(([key, value]) => key in resultLabels && value != null);
  if (!entries.length) return null;
  return <dl>{entries.map(([key, value]) => <div key={key}>
    <dt>{resultLabels[key]}</dt>
    <dd>{typeof value === "number" && (key.startsWith("bytes") || key === "sizeBytes")
      ? formatBytes(value) : Array.isArray(value) ? value.join(", ")
      : typeof value === "object" ? JSON.stringify(value) : String(value)}</dd>
  </div>)}</dl>;
}

/** Pure view for the Models and Adapters area: renders synchronously in both hosts and SSR tests. */
export function ModelsView({
  node,
  peers,
  actions,
  jobs,
  picks,
  state,
  forms,
  accounts,
  setForms,
  dispatch,
  openJob,
  confirmPending,
  cancelPending,
}: {
  node: NodeInfo;
  peers: NodeInfo[];
  actions: Action[];
  jobs: Job[];
  picks: (list: string) => string[];
  state: ModelsState;
  forms: ModelsForms;
  accounts: boolean;
  setForms: (patch: Partial<ModelsForms>) => void;
  dispatch: (actionId: string, inputs: Inputs) => void;
  openJob: (id: string) => void;
  confirmPending: (proof: string) => void;
  cancelPending: () => void;
}) {
  if (!actions.length) return <p>{en.unavailable}</p>;
  const byId = new Map(actions.map(action => [action.id, action]));
  const overview = state.overview;
  const adapters = state.adapters;
  const airgapped = node.airgapped === true;
  const modelChoices = picks("model.list");
  const installedAdapters = picks("adapter.list");
  const cataloguedAdapters = picks("adapter.available");
  const downloadJobs = jobs.filter(job => job.action === "model.download" && job.state === "running");
  const installedNames = new Set(adapters?.installed.map(row => row.name) ?? installedAdapters);

  const listAction = byId.get("model.list");
  const downloadAction = byId.get("model.download");
  const switchAction = byId.get("main-model.set");
  const inspectAction = byId.get("main-model.inspect");
  const diffusionAction = overview?.diffusionEnabled ? byId.get("diffusion-model.set") : undefined;
  const syncAction = byId.get("node.sync-model");
  const clearTensorize = byId.get("clear.tensorize-cache");
  const clearModel = byId.get("clear.model-cache");
  const adapterListAction = byId.get("adapter.list");
  const adapterInstallAction = byId.get("adapter.install");
  const adapterRemoveAction = byId.get("adapter.remove");
  const adapterVerifyAction = byId.get("adapter.verify");

  return (
    <div className="admin-models">
      {state.alert && <p role="alert">{state.alert}</p>}
      {state.message && <p role="status">{state.message}</p>}
      <ModelResultFields fields={state.fields} />
      {airgapped && <p role="note">{t.airgapped}</p>}

      <section className="admin-action">
        <h2>{t.installedTitle}</h2>
        {state.loading && !overview ? (
          <p>{t.loading}</p>
        ) : !overview ? (
          <p>{t.unreadable}</p>
        ) : (
          <>
            <p>{t.servedNow(overview.servedModel, overview.configuredModel)}</p>
            <p>{t.diskUse(formatBytes(overview.diskBytes))}</p>
            {overview.models.length ? (
              <table>
                <thead>
                  <tr>
                    <th scope="col">{t.columns.name}</th>
                    <th scope="col">{t.columns.size}</th>
                    <th scope="col">{t.columns.memory}</th>
                    <th scope="col">{t.columns.onDisk}</th>
                    <th scope="col">{t.columns.tensorized}</th>
                    <th scope="col">{t.columns.state}</th>
                  </tr>
                </thead>
                <tbody>
                  {overview.models.map(row => (
                    <tr key={row.name}>
                      <th scope="row">{row.name}</th>
                      <td>{row.size}</td>
                      <td>{`${row.minMemoryGb} GB`}</td>
                      <td>{row.onDisk ? t.yes : t.no}</td>
                      <td>{row.tensorized ? t.yes : t.no}</td>
                      <td>{row.inUse ? t.inUse : row.configured ? t.configured : t.availableState}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            ) : (
              <p>{t.noModels}</p>
            )}
          </>
        )}
        {listAction && (
          <>
            <button type="button" disabled={state.busy} onClick={() => dispatch(listAction.id, {})}>
              {listAction.label}
            </button>
            <ShowCommand action={listAction} inputs={{}} />
          </>
        )}
      </section>

      {downloadJobs.length > 0 && (
        <section className="admin-action">
          <h2>{t.downloadsTitle}</h2>
          {downloadJobs.map(job => {
            const fetched = job.bytesFetched ?? 0;
            const total = job.totalBytes ?? 0;
            const pct = job.progress ?? (total > 0 ? Math.round((fetched / total) * 100) : 0);
            return (
              <div key={job.id}>
                <p>{total > 0 ? t.downloadProgress(job.label, formatBytes(fetched), formatBytes(total), pct)
                  : `${job.label} · ${formatBytes(fetched)} fetched`}</p>
                {total > 0 && <progress value={fetched} max={total} />}
                <button type="button" onClick={() => openJob(job.id)}>
                  {t.openJob}
                </button>
              </div>
            );
          })}
        </section>
      )}

      {downloadAction && (
        <section className="admin-action">
          <h2>{t.downloadTitle}</h2>
          <form
            onSubmit={event => {
              event.preventDefault();
              const inputs: Inputs = { all: forms.downloadAll, tensorize: forms.tensorize };
              if (!forms.downloadAll && forms.downloadModel) inputs.model = forms.downloadModel;
              dispatch(downloadAction.id, inputs);
            }}
          >
            <label>
              {t.downloadModelField}
              <input
                type="text"
                disabled={airgapped || forms.downloadAll}
                value={forms.downloadModel}
                onChange={event => setForms({ downloadModel: event.target.value })}
              />
            </label>
            <label>
              <input
                type="checkbox"
                disabled={airgapped}
                checked={forms.downloadAll}
                onChange={event => setForms({ downloadAll: event.target.checked })}
              />
              {t.downloadAllField}
            </label>
            <label>
              <input
                type="checkbox"
                disabled={airgapped}
                checked={forms.tensorize}
                onChange={event => setForms({ tensorize: event.target.checked })}
              />
              {t.tensorizeField}
            </label>
            <button disabled={state.busy || airgapped || (!forms.downloadAll && !forms.downloadModel)}>
              {downloadAction.label}
            </button>
          </form>
          {airgapped && <p>{t.airgapped}</p>}
          <ShowCommand
            action={downloadAction}
            inputs={{
              ...(forms.downloadModel && !forms.downloadAll ? { model: forms.downloadModel } : {}),
              all: forms.downloadAll,
              tensorize: forms.tensorize,
            }}
          />
        </section>
      )}

      {switchAction && (
        <section className="admin-action">
          <h2>{t.switchTitle}</h2>
          <p>{t.switchHint}</p>
          <form
            onSubmit={event => {
              event.preventDefault();
              if (forms.switchModel) dispatch(switchAction.id, { modelName: forms.switchModel });
            }}
          >
            <label>
              {t.switchField}
              <select
                aria-label={t.switchField}
                required
                value={forms.switchModel}
                onChange={event => setForms({ switchModel: event.target.value })}
              >
                <option value="">{en.choose}</option>
                {modelChoices.map(item => (
                  <option key={item} value={item}>
                    {item}
                  </option>
                ))}
              </select>
            </label>
            <button disabled={state.busy || !forms.switchModel}>{switchAction.label}</button>
          </form>
          <ShowCommand action={switchAction} inputs={forms.switchModel ? { modelName: forms.switchModel } : {}} />
        </section>
      )}

      {inspectAction && (
        <section className="admin-action">
          <h2>{t.inspectTitle}</h2>
          <form
            onSubmit={event => {
              event.preventDefault();
              dispatch(inspectAction.id, { deep: forms.inspectDeep });
            }}
          >
            <label>
              <input
                type="checkbox"
                checked={forms.inspectDeep}
                onChange={event => setForms({ inspectDeep: event.target.checked })}
              />
              {t.inspectDeepField}
            </label>
            <button disabled={state.busy}>{inspectAction.label}</button>
          </form>
          <ShowCommand action={inspectAction} inputs={{ deep: forms.inspectDeep }} />
        </section>
      )}

      {diffusionAction && (
        <section className="admin-action">
          <h2>{t.diffusionTitle}</h2>
          <form
            onSubmit={event => {
              event.preventDefault();
              if (forms.diffusionModel) dispatch(diffusionAction.id, { name: forms.diffusionModel });
            }}
          >
            <label>
              {t.diffusionField}
              <select
                aria-label={t.diffusionField}
                required
                value={forms.diffusionModel}
                onChange={event => setForms({ diffusionModel: event.target.value })}
              >
                <option value="">{en.choose}</option>
                {modelChoices.map(item => (
                  <option key={item} value={item}>
                    {item}
                  </option>
                ))}
              </select>
            </label>
            <button disabled={state.busy || !forms.diffusionModel}>{diffusionAction.label}</button>
          </form>
          <ShowCommand action={diffusionAction} inputs={forms.diffusionModel ? { name: forms.diffusionModel } : {}} />
        </section>
      )}

      {syncAction && (
        <section className="admin-action">
          <h2>{t.syncTitle}</h2>
          {peers.length === 0 ? (
            <p>{t.syncNoPeer}</p>
          ) : (
            <form
              onSubmit={event => {
                event.preventDefault();
                if (forms.syncTarget && forms.syncModel) {
                  dispatch(syncAction.id, { name: forms.syncTarget, model: forms.syncModel });
                }
              }}
            >
              <label>
                {t.syncTargetField}
                <select
                  aria-label={t.syncTargetField}
                  required
                  value={forms.syncTarget}
                  onChange={event => setForms({ syncTarget: event.target.value })}
                >
                  <option value="">{en.choose}</option>
                  {peers.map(peer => (
                    <option key={peer.id} value={peer.id}>
                      {peer.name}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                {t.syncModelField}
                <select
                  aria-label={t.syncModelField}
                  required
                  value={forms.syncModel}
                  onChange={event => setForms({ syncModel: event.target.value })}
                >
                  <option value="">{en.choose}</option>
                  {modelChoices.map(item => (
                    <option key={item} value={item}>
                      {item}
                    </option>
                  ))}
                </select>
              </label>
              <button disabled={state.busy || !forms.syncTarget || !forms.syncModel}>{syncAction.label}</button>
            </form>
          )}
          <ShowCommand
            action={syncAction}
            inputs={{
              ...(forms.syncTarget ? { name: forms.syncTarget } : {}),
              ...(forms.syncModel ? { model: forms.syncModel } : {}),
            }}
          />
        </section>
      )}

      {(clearTensorize || clearModel) && (
        <section className="admin-action">
          <h2>{t.cachesTitle}</h2>
          {clearTensorize && (
            <div>
              <button type="button" disabled={state.busy} onClick={() => dispatch(clearTensorize.id, {})}>
                {clearTensorize.label}
              </button>
              <ShowCommand action={clearTensorize} inputs={{}} />
            </div>
          )}
          {clearModel && (
            <div>
              <button type="button" disabled={state.busy} onClick={() => dispatch(clearModel.id, {})}>
                {clearModel.label}
              </button>
              <ShowCommand action={clearModel} inputs={{}} />
            </div>
          )}
        </section>
      )}

      {(adapterListAction || adapterInstallAction || adapterRemoveAction || adapterVerifyAction) && (
        <section className="admin-action">
          <h2>{t.adaptersTitle}</h2>
          {adapters && <p>{t.adapterBase(adapters.baseKey)}</p>}
          {adapters?.installed.length ? (
            <table>
              <thead>
                <tr>
                  <th scope="col">{t.adapterColumns.name}</th>
                  <th scope="col">{t.adapterColumns.version}</th>
                  <th scope="col">{t.adapterColumns.rank}</th>
                  <th scope="col">{t.adapterColumns.trust}</th>
                  <th scope="col">{t.adapterColumns.base}</th>
                  <th scope="col">{t.adapterColumns.actions}</th>
                </tr>
              </thead>
              <tbody>
                {adapters.installed.map(row => (
                  <tr key={row.name}>
                    <th scope="row">{row.name}</th>
                    <td>{row.version}</td>
                    <td>{row.rank}</td>
                    <td>{row.trust === "third-party" ? t.thirdPartyBadge : t.signed}</td>
                    <td>{row.baseMatches ? t.baseOk : t.baseMismatch}</td>
                    <td>
                      {adapterRemoveAction && (
                        <button
                          type="button"
                          disabled={state.busy}
                          onClick={() => dispatch(adapterRemoveAction.id, { name: row.name })}
                        >
                          {t.adapterRemoveButton(row.name)}
                        </button>
                      )}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          ) : (
            <p>{t.noAdapters}</p>
          )}

          <h3>{t.cataloguedTitle}</h3>
          {adapters?.available.length ? (
            <ul>
              {adapters.available.map(entry => (
                <li key={entry.name}>
                  {`${entry.displayName} (${entry.name} ${entry.version}) · ${
                    installedNames.has(entry.name) ? t.installedMark : t.notInstalledMark
                  }`}
                </li>
              ))}
            </ul>
          ) : (
            <p>{airgapped ? t.airgapped : t.noCatalogued}</p>
          )}

          {adapterListAction && (
            <div>
              <button
                type="button"
                disabled={state.busy}
                onClick={() => dispatch(adapterListAction.id, { available: !airgapped })}
              >
                {adapterListAction.label}
              </button>
              <ShowCommand action={adapterListAction} inputs={{ available: !airgapped }} />
            </div>
          )}

          {adapterInstallAction && (
            <div>
              <h3>{t.adapterInstallTitle}</h3>
              <form
                onSubmit={event => {
                  event.preventDefault();
                  const inputs: Inputs = { thirdParty: forms.adapterThirdParty };
                  if (forms.adapterName) inputs.name = forms.adapterName;
                  if (forms.adapterRepo) {
                    inputs.repo = forms.adapterRepo;
                    inputs.commit = forms.adapterCommit;
                  }
                  if (forms.adapterThirdParty) inputs.confirmation = forms.adapterConfirmation;
                  if (forms.adapterToken) inputs.hfToken = forms.adapterToken;
                  dispatch(adapterInstallAction.id, inputs);
                }}
              >
                <label>
                  {t.adapterNameField}
                  <select
                    aria-label={t.adapterNameField}
                    disabled={airgapped || forms.adapterRepo !== ""}
                    value={forms.adapterName}
                    onChange={event => setForms({ adapterName: event.target.value })}
                  >
                    <option value="">{en.choose}</option>
                    {cataloguedAdapters.map(item => (
                      <option key={item} value={item}>
                        {item}
                      </option>
                    ))}
                  </select>
                </label>
                <label>
                  {t.adapterRepoField}
                  <input
                    type="text"
                    disabled={airgapped || forms.adapterName !== ""}
                    value={forms.adapterRepo}
                    autoComplete="off"
                    onChange={event => setForms(event.target.value ? { adapterRepo: event.target.value } :
                      { adapterRepo: "", adapterThirdParty: false, adapterConfirmation: "", adapterCommit: "" })}
                  />
                </label>
                {forms.adapterRepo && <label>
                  {t.adapterCommitField}
                  <input required pattern="[0-9a-f]{40}" value={forms.adapterCommit}
                    onChange={event => setForms({ adapterCommit: event.target.value })} />
                </label>}
                <label>
                  <input
                    type="checkbox"
                    disabled={airgapped || !forms.adapterRepo}
                    checked={forms.adapterThirdParty}
                    onChange={event => setForms({ adapterThirdParty: event.target.checked })}
                  />
                  {t.adapterThirdPartyField}
                </label>
                {forms.adapterThirdParty && <label>
                  {t.adapterConfirmationField}
                  <input required autoComplete="off" value={forms.adapterConfirmation}
                    onChange={event => setForms({ adapterConfirmation: event.target.value })} />
                </label>}
                <label>
                  {t.adapterTokenField}
                  <input
                    type="password"
                    disabled={airgapped}
                    maxLength={1024}
                    value={forms.adapterToken}
                    autoComplete="off"
                    onChange={event => setForms({ adapterToken: event.target.value })}
                  />
                </label>
                <button disabled={state.busy || airgapped || (!forms.adapterName && !forms.adapterRepo)}>
                  {adapterInstallAction.label}
                </button>
              </form>
              {airgapped && <p>{t.airgapped}</p>}
              <ShowCommand
                action={adapterInstallAction}
                inputs={{
                  ...(forms.adapterName ? { name: forms.adapterName } : {}),
                  ...(forms.adapterRepo ? { repo: forms.adapterRepo, commit: forms.adapterCommit } : {}),
                  thirdParty: forms.adapterThirdParty,
                  ...(forms.adapterToken ? { hfToken: forms.adapterToken } : {}),
                }}
              />
            </div>
          )}

          {adapterVerifyAction && (
            <div>
              <form
                onSubmit={event => {
                  event.preventDefault();
                  dispatch(adapterVerifyAction.id, forms.verifyName ? { name: forms.verifyName } : {});
                }}
              >
                <label>
                  {t.adapterVerifyField}
                  <select
                    aria-label={t.adapterVerifyField}
                    value={forms.verifyName}
                    onChange={event => setForms({ verifyName: event.target.value })}
                  >
                    <option value="">{en.choose}</option>
                    {installedAdapters.map(item => (
                      <option key={item} value={item}>
                        {item}
                      </option>
                    ))}
                  </select>
                </label>
                <button disabled={state.busy}>{adapterVerifyAction.label}</button>
              </form>
              <ShowCommand
                action={adapterVerifyAction}
                inputs={forms.verifyName ? { name: forms.verifyName } : {}}
              />
            </div>
          )}

          {adapterRemoveAction && (
            <div>
              <form
                onSubmit={event => {
                  event.preventDefault();
                  const chosen = installedAdapters[0];
                  if (chosen) dispatch(adapterRemoveAction.id, { name: chosen });
                }}
              >
                <button disabled={state.busy || installedAdapters.length === 0}>{adapterRemoveAction.label}</button>
              </form>
              <ShowCommand
                action={adapterRemoveAction}
                inputs={installedAdapters[0] ? { name: installedAdapters[0] } : {}}
              />
            </div>
          )}
        </section>
      )}

      {state.pending && (
        <Confirmation
          action={state.pending.action}
          inputs={state.pending.request.inputs}
          node={node}
          accounts={accounts}
          stepUp={state.pending.stepUp}
          close={cancelPending}
          confirm={confirmPending}
        />
      )}
    </div>
  );
}

/** Stateful Models and Adapters page mounted by `AdminPage` for `area === "models"`. */
export function ModelsPage({
  node,
  session,
  transport,
  openJob,
  controller: provided,
}: {
  node: NodeInfo;
  session: Session;
  transport: AdminTransport;
  openJob(id: string): void;
  controller?: ModelsController;
}) {
  const [owned] = useState(() => provided ?? new ModelsController(transport, node, session, openJob));
  const controller = provided ?? owned;
  controller.target(node, session, transport, openJob);
  const state = useSyncExternalStore(controller.subscribe, controller.snapshot, controller.snapshot);
  const [forms, setFormsState] = useState<ModelsForms>(() => emptyForms(state.overview?.configuredModel ?? ""));
  useEffect(() => {
    void controller.load();
    return transport.watchJobs?.(() => void controller.load());
  }, [controller, transport, node.id]);
  const actions = transport.catalogue(node.id).filter(action => action.area === "models");
  const peers = transport.nodes.filter(peer => peer.id !== node.id);
  const jobs = transport.jobs(node.id);
  return (
    <ModelsView
      node={node}
      peers={peers}
      actions={actions}
      jobs={jobs}
      picks={list => transport.picks(node.id, list)}
      state={state}
      forms={forms}
      accounts={session.accounts}
      setForms={patch => setFormsState(previous => ({ ...previous, ...patch }))}
      dispatch={(actionId, inputs) => void controller.dispatch(actionId, inputs)}
      openJob={openJob}
      confirmPending={proof => void controller.confirmPending(proof)}
      cancelPending={controller.cancelConfirmation}
    />
  );
}
