import { en } from "../../english";
import type { Action } from "../../transport";

/** The Server page's forms. The page fills in the port, and a retry its own inputs. */
export const serverActions: Action[] = [
  { id: "server.start", area: "server", label: en.startServer, risk: "risky", cuts: true, inputs: {},
    effect: en.startEffect, command: inputs => `ragon-admin server start${inputs.port ? ` --port ${Number(inputs.port)}` : ""}${inputs.maxContext ? ` --max-context ${Number(inputs.maxContext)}` : ""}${inputs.noDraft === true ? " --no-draft" : ""}${inputs.engine === "ragon" || inputs.engine === "sglang" ? ` --engine ${inputs.engine}` : ""}${inputs.noGate === true ? " --no-gate" : ""}` },
  { id: "server.stop", area: "server", label: en.stop, risk: "risky", cuts: true,
    inputs: { port: { label: en.port, kind: "port?" } },
    effect: (node, inputs) => en.stopEffect(node, Number(inputs.port)),
    command: inputs => `ragon-admin server stop${inputs.port ? ` --port ${Number(inputs.port)}` : ""}` },
];
