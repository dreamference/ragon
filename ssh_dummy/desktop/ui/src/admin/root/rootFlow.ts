import { rootText } from "./text";

/** The one command that installs the helper at the node (spec 6.2 rule 1). The page never runs it. */
export const HELPER_INSTALL_COMMAND = "sudo ragon-admin host root-helper install";

/** A step marked `root`: a fixed verb with its arguments, and the manual command for a node without the helper. */
export interface RootStepSpec { verb: string; args: string[]; manual: string }
export interface Probe { helper: boolean; verbs: string[] }
export interface RootTransport {
  /** Runs `sudo -n ragon-node-root probe` on the node. A failure is an absent helper. */
  probe(node: string): Promise<Probe>;
  /** Runs the exact verb through the helper; the primary adds the ticket (6.2 rule 2). Never takes a password. */
  runRoot(node: string, verb: string, args: string[]): Promise<{ summary: string }>;
}
/** Phone approval hook: resolves true when the approval came, false when it was declined or timed out. */
export type Approve = (line: string, node: string) => Promise<boolean>;

export type RootState =
  | { phase: "probing" }
  | { phase: "helper"; line: string }
  | { phase: "manual"; install: string; command: string; missing: boolean }
  | { phase: "approving" }
  | { phase: "done"; summary: string }
  | { phase: "declined" }
  | { phase: "failed" };

export const verbLine = (step: RootStepSpec): string => [step.verb, ...step.args].join(" ");

/** The probe decides the path: helper present with the verb listed, else the manual step. */
export async function resolveRootStep(transport: RootTransport, node: string, step: RootStepSpec, again = false): Promise<RootState> {
  let probe: Probe | undefined;
  try { probe = await transport.probe(node); } catch { probe = undefined; }
  if (probe?.helper && probe.verbs.includes(step.verb)) return { phase: "helper", line: verbLine(step) };
  return { phase: "manual", install: HELPER_INSTALL_COMMAND, command: step.manual, missing: again };
}

/** After the admin's confirm: the phone hook first when given, then the exact verb. Nothing runs on a decline. */
export async function runRootStep(
  transport: RootTransport, node: string, step: RootStepSpec, approve?: Approve, onApproving?: () => void,
): Promise<RootState> {
  try {
    if (approve) {
      onApproving?.();
      if (!(await approve(verbLine(step), node))) return { phase: "declined" };
    }
    return { phase: "done", summary: (await transport.runRoot(node, step.verb, step.args)).summary };
  } catch { return { phase: "failed" }; }
}

export const rootMessage = (state: RootState): string => {
  switch (state.phase) {
    case "probing": return rootText["admin.root.probing"];
    case "helper": return rootText["admin.root.helper"](state.line);
    case "manual": return state.missing ? rootText["admin.root.stillMissing"] : rootText["admin.root.manualIntro"];
    case "approving": return rootText["admin.root.approval"];
    case "done": return state.summary || rootText["admin.root.done"];
    case "declined": return rootText["admin.root.declined"];
    case "failed": return rootText["admin.root.failed"];
  }
};

/** A mock transport for tests and the preview: no process, no IPC, no network. */
export function mockRoot(options: { helper?: boolean; verbs?: string[] } = {}): RootTransport & { helper: boolean; calls: string[] } {
  const state = { helper: options.helper ?? false, calls: [] as string[] };
  return Object.assign(state, {
    async probe() { state.calls.push("probe"); return { helper: state.helper, verbs: options.verbs ?? ["package", "power"] }; },
    async runRoot(_node: string, verb: string, args: string[]) {
      state.calls.push([verb, ...args].join(" "));
      return { summary: rootText["admin.root.done"] };
    },
  });
}
