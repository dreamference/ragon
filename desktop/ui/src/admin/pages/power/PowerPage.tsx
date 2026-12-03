import { createElement as h } from "react";
import type { PowerState } from "./powerFlow";
import { powerText } from "./text";

/** The Power page body: the three buttons, the force box and the last answer. Behaviour lives in powerFlow. */
export function PowerBody(props: { node: string; state: PowerState | null; force: boolean; onForce: (on: boolean) => void; onReboot: () => void; onShutdown: () => void }) {
  const { state } = props;
  return h("section", { className: "admin-power" },
    h("h2", null, powerText.title),
    h("p", null, powerText.cuts),
    h("label", null, h("input", { type: "checkbox", checked: props.force, onChange: (e: { target: { checked: boolean } }) => props.onForce(e.target.checked) }), ` ${powerText.force}`),
    props.force ? h("p", null, powerText.forceNote) : null,
    h("button", { onClick: props.onReboot }, powerText.reboot),
    h("button", { onClick: props.onShutdown }, powerText.shutdown),
    state && "line" in state ? h("p", { role: "status" }, state.line) : null);
}
