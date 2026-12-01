import { describe, expect, it } from "vitest";

import type { ThreadItem } from "./protocol/v2/ThreadItem";
import { blocks, stepsLabel } from "./steps";

const command = (id: string, source = "agent", status = "completed") => ({ type: "commandExecution", id, command: `run ${id}`, source, status }) as unknown as ThreadItem;
const message = (id: string) => ({ type: "agentMessage", id, text: "x" }) as unknown as ThreadItem;

describe("a step's commands", () => {
  it("fold into one block per run, the user's own commands and messages staying where they are", () => {
    const out = blocks([command("a"), command("b"), message("m"), command("c", "userShell"), command("d")]);
    expect(out.map((block) => block.kind)).toEqual(["steps", "item", "item", "steps"]);
    expect(out[0].kind === "steps" && out[0].items.map((item) => item.id)).toEqual(["a", "b"]);
  });

  it("say what runs, or how many ran", () => {
    expect(stepsLabel([{ command: "ls", status: "completed" }, { command: "pwd", status: "completed" }])).toEqual({ text: "Ran 2 commands", command: null });
    expect(stepsLabel([{ command: "ls", status: "completed" }])).toEqual({ text: "Ran a command", command: null });
    expect(stepsLabel([{ command: "ls", status: "completed" }, { command: "make", status: "inProgress" }])).toEqual({ text: "Running commands (2)", command: "make" });
  });
});
