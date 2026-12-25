import { describe, expect, it } from "vitest";

import type { ThreadItem } from "./protocol/v2/ThreadItem";
import { blocks, stepsLabel, workBlocks, workedFor } from "./steps";

const command = (id: string, source = "agent", status = "completed") => ({ type: "commandExecution", id, command: `run ${id}`, source, status }) as unknown as ThreadItem;
const message = (id: string) => ({ type: "agentMessage", id, text: "x" }) as unknown as ThreadItem;

describe("a step's commands", () => {
  it("fold into one block per run, the user's own commands and messages staying where they are", () => {
    const out = blocks([command("a"), command("b"), message("m"), command("c", "userShell"), command("d")]);
    expect(out.map((block) => block.kind)).toEqual(["steps", "item", "item", "steps"]);
    expect(out[0].kind === "steps" && out[0].items.map((item) => item.id)).toEqual(["a", "b"]);
  });

  it("are the work a turn did for its answer, from the user's last message on", () => {
    const asked = (id: string) => ({ type: "userMessage", id, content: [] }) as unknown as ThreadItem;
    expect([...workBlocks(blocks([asked("q"), command("a"), command("b"), message("m"), command("c"), message("answer")]), "answer")]).toEqual(["a", "m", "c"]);
    expect([...workBlocks(blocks([asked("q"), command("a"), asked("more"), command("b"), message("answer")]), "answer")]).toEqual(["b"]);
    expect(workBlocks(blocks([asked("q"), message("answer")]), "answer").size).toBe(0);
  });

  it("say what runs, or how many ran", () => {
    expect(stepsLabel([{ command: "ls", status: "completed" }, { command: "pwd", status: "completed" }])).toEqual({ text: "Ran 2 commands", command: null });
    expect(stepsLabel([{ command: "ls", status: "completed" }])).toEqual({ text: "Ran a command", command: null });
    expect(stepsLabel([{ command: "ls", status: "completed" }, { command: "make", status: "inProgress" }])).toEqual({ text: "Running commands (2)", command: "make" });
  });
});

describe("workedFor", () => {
  it("names how long a turn ran", () => {
    expect(workedFor(4200)).toBe("Worked for 4s");
    expect(workedFor(65_000)).toBe("Worked for 1m 05s");
    expect(workedFor(7_380_000)).toBe("Worked for 2h 3m");
  });
  it("says nothing when the length is not known or tiny", () => {
    expect(workedFor(null)).toBeNull();
    expect(workedFor(undefined)).toBeNull();
    expect(workedFor(400)).toBeNull();
  });
});
