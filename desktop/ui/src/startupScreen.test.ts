// @vitest-environment happy-dom
// The waiting view before the model server answers is the page's main landmark.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { StartupScreen } from "./App";
import * as bridge from "./bridge";

describe("startup screen", () => {
  it("is the main landmark", () => {
    const html = render(h(StartupScreen, { modes: null, state: "starting", stderr: [], protocolErrors: [], notices: [], onRetry() {} }));
    expect(html).toMatch(/^<main class="startup">[\s\S]*<h1>[\s\S]*<\/main>$/);
  });
});

describe("startup error node discovery", () => {
  let host: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
  });

  afterEach(() => {
    act(() => root.unmount());
    host.remove();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  async function renderNodeError() {
    await act(async () => root.render(h(StartupScreen, {
      modes: null,
      state: "exited",
      stderr: ["Error: Several Ragon nodes are on this network:"],
      protocolErrors: [],
      notices: [],
      onRetry() {},
    })));
  }

  it("does not browse when the startup error appears", async () => {
    const list = vi.spyOn(bridge.nodes, "list").mockResolvedValue({
      thisMachine: "client", nodes: [], rememberedAway: null, hint: null,
    });

    await renderNodeError();

    expect(list).not.toHaveBeenCalled();
  });

  it("browses and displays a selectable node after the user asks", async () => {
    const list = vi.spyOn(bridge.nodes, "list").mockResolvedValue({
      thisMachine: "client",
      nodes: [{
        name: "Test node", id: "test-node", choice: "test-node", inUse: false,
        model: null, contextTokens: null, state: "ready", version: "", coding: true,
      }],
      rememberedAway: null,
      hint: null,
    });
    const use = vi.spyOn(bridge.nodes, "use").mockResolvedValue("");
    const relaunch = vi.spyOn(bridge, "relaunchApp").mockResolvedValue(undefined);
    await renderNodeError();
    const browse = Array.from(host.querySelectorAll("button")).find((button) => (
      button.textContent === "Find nodes on this network"
    ));
    expect(browse).toBeDefined();

    await act(async () => browse?.click());

    expect(list).toHaveBeenCalledTimes(1);
    const node = Array.from(host.querySelectorAll("button")).find((button) => button.textContent === "Test node");
    expect(node).toBeDefined();
    await act(async () => node?.click());
    expect(use).toHaveBeenCalledWith("test-node");
    expect(relaunch).toHaveBeenCalledTimes(1);
  });
});
