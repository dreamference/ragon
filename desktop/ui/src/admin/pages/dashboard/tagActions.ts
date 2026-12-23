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
