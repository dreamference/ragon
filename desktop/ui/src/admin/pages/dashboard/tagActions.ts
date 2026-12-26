import { en } from "../../english";
import type { Action } from "../../transport";

/** The tags on the dashboard's node cards. The primary keeps them, whichever node they are for. */
export const tagActions: Action[] = [
  { id: "fleet.tag.set", area: "nodes", label: en.tagSet, risk: "change",
    inputs: { node: { label: en.targetNode, kind: "pick:node.list" }, tag: { label: en.tag, kind: "name" } },
    effect: (_node, inputs) => en.tagSetEffect(String(inputs.tag || "<tag>"), String(inputs.node || "<node>")),
    command: () => "" },
  { id: "fleet.tag.remove", area: "nodes", label: en.tagRemove, risk: "change",
    inputs: { node: { label: en.targetNode, kind: "pick:node.list" }, tag: { label: en.tag, kind: "name" } },
    effect: (_node, inputs) => en.tagRemoveEffect(String(inputs.tag || "<tag>"), String(inputs.node || "<node>")),
    command: () => "" },
];

/** The Dashboard's run on the ticked nodes or on a tag: the primary runs the chosen action on each. */
export const fleetRunAction: Action =
  { id: "fleet.run", area: "dashboard", label: en.fleetRun, risk: "read",
    when: inputs => inputs.action === "update.run" ? "risky" : undefined,
    inputs: { action: { label: en.fleetAction, kind: ["status", "host.check", "update.run"] },
      inputs: { label: en.fleetAction, kind: "inputs" }, tag: { label: en.tag, kind: "name?" },
      nodes: { label: en.targetNode, kind: "list:pick:node.list?" } },
    effect: (_node, inputs) => en.fleetRunEffect(String(inputs.action || "status"), String(inputs.tag || en.fleetSelected)),
    command: inputs => `ragon-admin admin-exec # fleet.run ${inputs.action || "status"}` };
