// Stage 1 of the Codex match (specs/DREAMFERENCE_APP_UI_MATCH.md, R1 to R10), the unit checks.

import { describe, expect, it } from "vitest";

import { effortWord, modelChipLabel } from "./composer";
import { matchProjects, projectChipName } from "./StartRow";
import { statusLines } from "./StatusButton";
import { latestTurnError } from "./store";

import keymap from "./keymap.json";

/** Every component's source, read as text (vite's raw import: no node types needed). */
const sources = (import.meta as unknown as { glob: (pattern: string, options: object) => Record<string, string> })
  .glob("./*.tsx", { query: "?raw", import: "default", eager: true });
/** The logic files' sources (messages, command descriptions, confirmations). */
const logic = (import.meta as unknown as { glob: (pattern: string | string[], options: object) => Record<string, string> })
  .glob(["./*.ts", "!./*.test.ts"], { query: "?raw", import: "default", eager: true });

describe("R10: chat, not thread, in every label", () => {
  it("has no 'thread' in a keymap label or description", () => {
    const words: string[] = [];
    const walk = (value: unknown, key = "") => {
      if (typeof value === "string" && (key === "label" || key === "description")) words.push(value);
      else if (Array.isArray(value)) value.forEach((item) => walk(item, key));
      else if (value && typeof value === "object") Object.entries(value).forEach(([k, v]) => walk(v, k));
    };
    walk(keymap);
    expect(words.length).toBeGreaterThan(20);
    expect(words.filter((word) => /\bthreads?\b/i.test(word))).toEqual([]);
  });

  it("has no 'thread' in the text a .tsx file renders", () => {
    // Quoted strings, template text (outside ${…}) and JSX text; code comments, imports, identifiers,
    // RPC names (thread/start), property reads (thread.id) and a bare "thread" kind value are left alone.
    // Settings has its own pass (app-ui-settings).
    const span = /"[^"\n]*"|`[^`\n]*`|'[^'\n]*'|>[^<>\n]*</g;
    const word = /(?<![\w./:$-])[Tt]hreads?(?![\w/:-])(?!\.\w)/;
    const found: string[] = [];
    for (const [file, source] of Object.entries(sources)) {
      source.split("\n").forEach((line, index) => {
        if (/^\s*(\/\/|\*|\/\*|import)/.test(line)) return;
        for (const match of line.matchAll(span)) {
          const text = match[0].replace(/\$\{[^}]*\}/g, "").replace(/\{[^{}]*\}/g, "");
          const bare = text.slice(1, -1);
          if (/^["'`]/.test(text) && !/\s/.test(bare) && !/^[A-Z]/.test(bare)) continue;
          if (word.test(text) && !ALLOWED.some((allowed) => text.includes(allowed))) found.push(`${file}:${index + 1}: ${text.slice(0, 80)}`);
        }
      });
    }
    expect(found).toEqual([]);
  });
});

describe("answer 2: chat, not thread, in the logic files' messages", () => {
  it("has no 'thread' in a human sentence of a .ts file", () => {
    // The text sent to the model (ask.ts, windowtools.ts) and the protocol's own names stay.
    const model = ["./ask.ts", "./windowtools.ts"];
    const span = /"[^"\n]*"|`[^`\n]*`/g;
    const word = /(?<![\w./:$-])[Tt]hreads?(?![\w/:-])(?!\.\w)/;
    const found: string[] = [];
    for (const [file, source] of Object.entries(logic).filter(([name]) => !model.includes(name))) {
      source.split("\n").forEach((line, index) => {
        if (/^\s*(\/\/|\*|\/\*|import)/.test(line)) return;
        for (const match of line.matchAll(span)) {
          const text = match[0].replace(/\$\{[^}]*\}/g, "");
          if (!/\s/.test(text.slice(1, -1))) continue;
          if (word.test(text)) found.push(`${file}:${index + 1}: ${text.slice(0, 80)}`);
        }
      });
    }
    expect(found).toEqual([]);
  });
});

/** Text that names the code's own word on purpose. */
const ALLOWED = ['"thread"', '"threads"'];

describe("R6: the model chip", () => {
  const model = { displayName: "Ragon 27B", defaultReasoningEffort: "medium", supportedReasoningEfforts: [{ reasoningEffort: "medium" }, { reasoningEffort: "high" }] } as never;
  it("ends with the chosen effort's name, else the model's default", () => {
    expect(modelChipLabel(model, "ragon", "high")).toBe("Ragon 27B · High");
    expect(modelChipLabel(model, "ragon", null)).toBe("Ragon 27B · Medium");
    expect(modelChipLabel(null, null, null)).toBe("model");
    expect(effortWord("none")).toBe("None");
  });
});

describe("R3: the project chip", () => {
  const projects = [{ id: "1", name: "fetcher" }, { id: "2", name: "website" }];
  it("searches by name and names itself after the project, the folder, or 'Choose project'", () => {
    expect(matchProjects(projects, "FET").map((project) => project.id)).toEqual(["1"]);
    expect(matchProjects(projects, " ").length).toBe(2);
    expect(projectChipName(null, "")).toBe("Choose project");
    expect(projectChipName(null, "/work/app/")).toBe("app");
    expect(projectChipName({ id: "1", name: "fetcher", hasFolder: true }, "/x")).toBe("fetcher");
  });
});

describe("R9: the status button holds what the chips held", () => {
  it("lists working count, node, air-gapped state and context, and nothing when all is quiet", () => {
    expect(statusLines({ working: 1, monitor: null, airgap: null, usage: null, onCompress: null })).toEqual([]);
    const lines = statusLines({
      working: 3, monitor: { state: "warn", lines: ["disk"] }, airgap: { level: "on", source: "config" },
      usage: { used: 95, window: 100, percent: 95 }, onCompress: () => {},
    });
    expect(lines.map((line) => line.key)).toEqual(["working", "node", "airgap", "context"]);
    expect(lines.find((line) => line.key === "context")?.action?.label).toBe("Compress");
    expect(lines.some((line) => line.tone === "warn")).toBe(true);
  });
});

describe("F130: a failed turn is marked on its chat's row", () => {
  const turn = (status: string, message: string | null) => ({ id: "t", status, items: [], error: message ? { message } : null, diff: null }) as never;
  it("reads the latest turn's error and ignores a running turn", () => {
    expect(latestTurnError(undefined)).toBeNull();
    expect(latestTurnError({ turns: [turn("failed", "refused model")] })).toBe("refused model");
    expect(latestTurnError({ turns: [turn("failed", "old"), turn("completed", null)] })).toBeNull();
    expect(latestTurnError({ turns: [turn("inProgress", "retrying")] })).toBeNull();
  });
});
