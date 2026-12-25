// @vitest-environment happy-dom
// A model the server does not serve is never offered or sent (composer.ts `servedModels`,
// `turnModel`): an app-server that read another catalog (a plain Codex `.codex/config.toml` in a
// trusted folder) listed only an old model, the picker offered it, one click on it or on an effort
// set it as the page's choice, and every turn after that ended in a 404 from the model server.

import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { ModelPicker } from "./ComposerView";
import { isServed, modelFallbackLine, servedModels, turnErrorText, turnModel } from "./composer";
import type { Model } from "./protocol/v2/Model";
import type { Thread } from "./protocol/v2/Thread";
import { initialState, pauseLine, reduce } from "./store";

const OLD = "old-org/model-a";
const SERVED = "new-org/model-b";
const entry = (id: string): Model => ({
  id, model: id, displayName: id, description: "",
  supportedReasoningEfforts: [{ reasoningEffort: "none", description: "" }, { reasoningEffort: "high", description: "" }],
  defaultReasoningEffort: "none",
} as unknown as Model);
const staleList = [entry(OLD)];
const servedList = [entry(SERVED), entry(`${SERVED}+rust`)];

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function openPicker(models: Model[], model: string | null): string[] {
  const picked: string[] = [];
  act(() => root.render(createElement(ModelPicker, {
    models, model, effort: null, recentModels: [OLD], picker: "open", setPicker: () => undefined, onPick: (id: string) => { picked.push(id); },
  })));
  return picked;
}

describe("the picker offers only the served model", () => {
  it("shows the served model, not the stale catalog's, and every click picks the served model", () => {
    const picked = openPicker(servedModels(staleList, SERVED), SERVED);
    expect(host.textContent).toContain(SERVED);
    expect(host.textContent).not.toContain(OLD);
    const buttons = [...host.querySelectorAll<HTMLButtonElement>("button[role=menuitemradio]")];
    expect(buttons.length).toBeGreaterThan(1);
    act(() => buttons.forEach((button) => button.click()));
    expect(picked.length).toBe(buttons.length);
    expect(new Set(picked)).toEqual(new Set([SERVED]));
  });

  it("would offer and pick the old model from the raw list (the fault this guards)", () => {
    const picked = openPicker(staleList, SERVED);
    act(() => host.querySelectorAll<HTMLButtonElement>("button[role=menuitemradio]").forEach((button) => button.click()));
    expect(picked).toContain(OLD);
  });

  it("keeps a list that holds the served model as it is, adapters included", () => {
    expect(servedModels(servedList, SERVED)).toBe(servedList);
    expect(servedModels(staleList, null)).toBe(staleList);
    expect(isServed(`${SERVED}+rust`, servedList, SERVED)).toBe(true);
    expect(isServed(OLD, staleList, SERVED)).toBe(false);
  });
});

describe("a turn runs on the served model", () => {
  it("drops a choice the server does not serve for the served model", () => {
    expect(turnModel(OLD, SERVED, staleList, SERVED)).toBe(SERVED);
    expect(turnModel(OLD, null, servedList, SERVED)).toBe(SERVED);
  });

  it("names the served model for a thread recorded with another, and nothing for a thread already on it", () => {
    expect(turnModel(null, OLD, servedList, SERVED)).toBe(SERVED);
    expect(turnModel(null, SERVED, servedList, SERVED)).toBeNull();
    expect(turnModel(`${SERVED}+rust`, OLD, servedList, SERVED)).toBe(`${SERVED}+rust`);
    // Before the server has said what it serves, nothing is second-guessed.
    expect(turnModel(OLD, OLD, staleList, null)).toBe(OLD);
  });

  it("says once, quietly, that an old thread now uses the served model", () => {
    expect(modelFallbackLine(OLD, servedList, SERVED)).toBe(`This chat was started with ${OLD}; it now uses ${SERVED}.`);
    expect(modelFallbackLine(SERVED, servedList, SERVED)).toBeNull();
    expect(modelFallbackLine(null, servedList, SERVED)).toBeNull();
  });
});

describe("a 404 for a missing model", () => {
  it("is one plain sentence, not the raw status line", () => {
    const raw = `unexpected status 404 Not Found: The model \`${OLD}\` does not exist or you do not have access to it., url: http://127.0.0.1:8000/v1/responses`;
    const said = turnErrorText(raw);
    expect(said).toBe(`The model server does not serve ${OLD}. Send again: the next message uses the model it serves.`);
    expect(said).not.toContain("unexpected status");
    expect(said).not.toContain("url:");
    const json = `unexpected status 404 Not Found: {"object": "error", "message": "The model \`${OLD}\` does not exist or you do not have access to it."}, url: http://x/v1/responses`;
    expect(turnErrorText(json)).toContain(`does not serve ${OLD}.`);
  });

  it("leaves any other error as it is", () => {
    expect(turnErrorText("unexpected status 500 Internal Server Error: boom")).toBe("unexpected status 500 Internal Server Error: boom");
    expect(turnErrorText("unexpected status 404 Not Found: no route")).toBe("unexpected status 404 Not Found: no route");
  });
});

describe("the error notification of a 404 for a missing model", () => {
  const raw = `unexpected status 404 Not Found: The model \`${OLD}\` does not exist or you do not have access to it., url: http://127.0.0.1:8000/v1/responses`;
  const opened = (status: string) => reduce(initialState, { type: "opened", thread: { id: "t1", status: { type: status }, turns: [], model: OLD } as unknown as Thread });
  const error = (state: ReturnType<typeof opened>, willRetry: boolean) => reduce(state, {
    type: "notification", notification: { method: "error", params: { threadId: "t1", turnId: "", error: { message: raw }, willRetry } } as never,
  });

  it("is said plainly in the notices and in a stopped thread's line, never as the raw status", () => {
    const notices = error(opened("idle"), false).notices;
    expect(notices.at(-1)).toBe(`The model server does not serve ${OLD}. Send again: the next message uses the model it serves.`);
    expect(notices.join("\n")).not.toContain("unexpected status");
    const stopped = error(opened("systemError"), false);
    expect(pauseLine(stopped.threads.t1)?.message).toContain(`does not serve ${OLD}.`);
  });
});
