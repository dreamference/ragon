// @vitest-environment happy-dom
// The "Worked for" row over a finished turn's answer (tracker #977): it folds what the turn did, never the answer.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { Turn } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

const asked = { type: "userMessage", id: "q", content: [{ type: "text", text: "Tidy the parser", text_elements: [] }] };
const ran = { type: "commandExecution", id: "c", command: "pytest -q", source: "agent", status: "completed", exitCode: 0, aggregatedOutput: "", commandActions: [] };
const answer = { type: "agentMessage", id: "a", text: "Tidied it." };
type Props = Parameters<typeof Turn>[0];
const show = (items: object[], commandOutput: Props["commandOutput"] = "running", status = "completed") => act(async () => root.render(
  <Turn turn={{ id: "t", status, items, error: null, durationMs: 18_000 } as unknown as Props["turn"]} last={false} commandOutput={commandOutput} onRevert={() => {}} onEdit={null} onFork={null} />,
));
const row = () => host.querySelector<HTMLElement>(".worked-for");

describe("the Worked for row", () => {
  it("stands over the work and folds it, the message and the answer staying", async () => {
    await show([asked, ran, answer]);
    expect(row()?.tagName).toBe("BUTTON");
    expect(row()?.textContent).toBe("Worked for 18s");
    expect(row()?.getAttribute("aria-expanded")).toBe("true");
    expect(row()?.nextElementSibling?.matches(".item.steps")).toBe(true);
    await act(async () => row()!.click());
    expect(row()?.getAttribute("aria-expanded")).toBe("false");
    expect(host.querySelector(".item.steps")).toBeNull();
    expect(host.querySelector(".item.user")?.textContent).toBe("Tidy the parser");
    expect(host.querySelector(".item.agent")?.textContent).toContain("Tidied it.");
    await act(async () => row()!.click());
    expect(host.querySelector(".item.steps")).not.toBeNull();
  });

  it("starts folded where Settings folds command output", async () => {
    await show([asked, ran, answer], "collapsed");
    expect(row()?.getAttribute("aria-expanded")).toBe("false");
    expect(host.querySelector(".item.steps")).toBeNull();
  });

  it("is a line, not a button, over an answer without work, and absent while the turn runs", async () => {
    await show([asked, answer]);
    expect(row()?.tagName).toBe("DIV");
    await show([asked, { type: "reasoning", id: "r", summary: [], content: [] }, answer]);
    expect(row()?.tagName).toBe("DIV");
    await show([asked, ran, answer], "running", "inProgress");
    expect(row()).toBeNull();
    expect(host.querySelector(".item.steps")).not.toBeNull();
  });
});
