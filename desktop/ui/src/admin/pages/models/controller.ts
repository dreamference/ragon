import { submit } from "../../ActionForm";
import type { Action, AdminTransport, Inputs, NodeInfo, Request, Session } from "../../transport";
import { inputRisk, needsStepUp } from "../../transport";
import { modelsText as t } from "./english";
import {
  adapterListRequest,
  modelListRequest,
  parseAdaptersOverview,
  parseModelsOverview,
  type AdaptersOverview,
  type ModelsOverview,
} from "./models";

export interface PendingConfirmation {
  action: Action;
  request: Request;
  stepUp: boolean;
}

export interface ModelsState {
  nodeId: string;
  loading: boolean;
  overview?: ModelsOverview;
  adapters?: AdaptersOverview;
  message?: string;
  fields?: Record<string, unknown>;
  alert?: string;
  pending?: PendingConfirmation;
  busy: boolean;
}

/** Stateful controller for the Models and Adapters area, bound to the target node. */
export class ModelsController {
  private epoch = 0;
  private listeners = new Set<() => void>();
  public state: ModelsState;

  constructor(
    private transport: AdminTransport,
    private node: NodeInfo,
    private session: Session,
    private openJob: (id: string) => void,
  ) {
    const seeded = transport.modelsState?.(node.id);
    this.state = {
      nodeId: node.id,
      loading: !seeded,
      overview: seeded?.overview,
      adapters: seeded?.adapters,
      busy: false,
    };
  }

  public subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  public snapshot = (): ModelsState => this.state;

  private update(patch: Partial<ModelsState>): void {
    this.state = { ...this.state, ...patch };
    for (const listener of this.listeners) listener();
  }

  /** Rebinds to a target node; clears pending confirmations and drops stale in-flight answers. */
  public target(
    node: NodeInfo,
    session: Session,
    transport: AdminTransport,
    openJob: (id: string) => void,
  ): void {
    this.session = session;
    this.transport = transport;
    this.openJob = openJob;
    if (this.node.id === node.id) {
      this.node = node;
      return;
    }
    this.epoch += 1;
    this.node = node;
    const seeded = transport.modelsState?.(node.id);
    this.state = {
      nodeId: node.id,
      loading: !seeded,
      overview: seeded?.overview,
      adapters: seeded?.adapters,
      busy: false,
    };
    for (const listener of this.listeners) listener();
  }

  public get accountsEnabled(): boolean {
    return this.session.accounts;
  }

  public actionFor(id: string): Action | undefined {
    return this.transport.catalogue(this.node.id).find(entry => entry.area === "models" && entry.id === id);
  }

  /** Loads `model.list` and `adapter.list` for the current node; stale answers are ignored. */
  public async load(): Promise<void> {
    const startEpoch = this.epoch;
    const nodeId = this.node.id;
    if (!this.actionFor("model.list")) return;
    if (!this.state.overview) this.update({ loading: true });
    try {
      const modelsAnswer = await this.transport.run(modelListRequest(nodeId));
      if (this.epoch !== startEpoch) return;
      const overview = parseModelsOverview(modelsAnswer);
      let adapters = this.state.adapters;
      if (this.actionFor("adapter.list")) {
        const wantAvailable = !this.node.airgapped;
        const adaptersAnswer = await this.transport.run(adapterListRequest(nodeId, wantAvailable));
        if (this.epoch !== startEpoch) return;
        adapters = parseAdaptersOverview(adaptersAnswer);
      }
      if (!overview) {
        this.update({ loading: false, overview: undefined, alert: t.unreadable });
        return;
      }
      this.update({ loading: false, overview, adapters });
    } catch {
      if (this.epoch !== startEpoch) return;
      this.update({ loading: false, alert: t.unreadable });
    }
  }

  /** Starts an action: opens confirmation when risky/danger, else executes immediately. */
  public async dispatch(actionId: string, inputs: Inputs): Promise<void> {
    const action = this.actionFor(actionId);
    if (!action) return;
    const request: Request = { node: this.node.id, action: action.id, inputs };
    const risk = inputRisk(action, inputs);
    if (risk === "risky" || risk === "danger") {
      this.update({
        pending: { action, request, stepUp: false },
        alert: undefined,
      });
      return;
    }
    await this.execute(action, request);
  }

  public cancelConfirmation = (): void => {
    this.update({ pending: undefined });
  };

  public async confirmPending(proof: string): Promise<void> {
    const pending = this.state.pending;
    if (!pending) return;
    const needsProof = pending.stepUp || inputRisk(pending.action, pending.request.inputs) === "danger";
    await this.execute(pending.action, pending.request, needsProof ? proof : undefined);
  }

  private async execute(action: Action, request: Request, proof?: string): Promise<void> {
    const startEpoch = this.epoch;
    this.update({ pending: undefined, busy: true, alert: undefined, message: undefined, fields: undefined });
    try {
      const answer = await submit(this.transport, request, proof);
      if (this.epoch !== startEpoch) return;
      if (needsStepUp(answer)) {
        if (proof !== undefined) throw new Error(t.actionFailed);
        this.update({ busy: false, pending: { action, request, stepUp: true } });
        return;
      }
      if (answer.ok === false) {
        this.update({ busy: false, alert: answer.summary || t.actionFailed });
        return;
      }
      if (answer.job) this.openJob(answer.job);
      this.update({ busy: false, message: answer.summary, fields: answer.fields });
      await this.load();
    } catch {
      if (this.epoch !== startEpoch) return;
      this.update({ busy: false, alert: t.actionFailed });
    }
  }
}
