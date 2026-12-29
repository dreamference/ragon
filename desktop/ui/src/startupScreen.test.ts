// @vitest-environment happy-dom
// The waiting view before the model server answers is the page's main landmark.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { StartupScreen } from "./App";
import * as bridge from "./bridge";
import { initialState, reduce } from "./store";

describe("startup screen", () => {
  it("is the main landmark", () => {
    const html = render(h(StartupScreen, { modes: null, state: "starting", stderr: [], protocolErrors: [], notices: [], onRetry() {}, onPrimary() {} }));
    expect(html).toMatch(/^<main class="startup">[\s\S]*<h1>[\s\S]*<\/main>$/);
  });
});

describe("startup screen while the primary is away", () => {
  const waits = "Waiting for the primary (spark-1), which does not answer; Ragon goes on by itself when it is back.";
  const screen = (state: string) => render(h(StartupScreen, { modes: null, state, stderr: [`⏳ ${waits}`], protocolErrors: [], notices: [], onRetry() {}, onPrimary() {}, elsewhere: { label: "Sign in at another primary", open() {} } }));

  it("says why it waits, and offers another primary", () => {
    expect(screen("starting")).toContain(`<p>${waits}</p>`);
    expect(screen("starting")).toContain("Sign in at another primary");
    expect(screen("exited")).not.toContain(`<p>${waits}</p>`);
  });

  it("offers another primary too when the server ended because its own is away, and not for another fault", () => {
    const ended = (away: boolean) => render(h(StartupScreen, { modes: null, state: "exited", stderr: ["Error: spark-1 does not answer"], protocolErrors: [], notices: [], onRetry() {}, onPrimary() {}, elsewhere: { label: "Sign in at another primary", open() {}, away } }));
    expect(ended(true)).toContain("Sign in at another primary");
    expect(ended(false)).not.toContain("Sign in at another primary");
  });

  it("forgets the wait when a new server starts", () => {
    const told = reduce(initialState, { type: "stderr", line: waits });
    expect(told.stderr).toEqual([waits]);
    expect(reduce(told, { type: "server", status: "starting" }).stderr).toEqual([]);
  });
});

describe("startup screen on a client", () => {
  const screen = (...stderr: string[]) => render(h(StartupScreen, { modes: null, state: "starting", stderr, protocolErrors: [], notices: [], onRetry() {}, onPrimary() {} }))
    .replace(/<pre[\s\S]*?<\/pre>/, "");
  const waits = (host: string, why = "connection refused") => `⏳ Waiting for the model server at ${host}: 0s (${why})`;

  it("names the node, not a command that only a node has (#1688)", () => {
    const html = screen(waits("http://spark-1:8000"));
    expect(html).toContain("the model server on spark-1.");
    expect(html).toContain("Check that it is on");
    expect(html).not.toContain("ragon-admin");
    expect(screen()).not.toContain("ragon-admin");
  });

  it("says how to start it where the model server is this machine's", () => {
    for (const host of ["http://127.0.0.1:8000", "http://localhost:8000", "http://[::1]:8000"]) {
      expect(screen(waits(host)), host).toContain("`ragon-admin server start`");
    }
    expect(screen(waits("http://127.0.0.1:8000"), waits("http://spark-1:8000"))).not.toContain("ragon-admin");
  });

  it("names the permission that macOS may refuse, on the error it gives then (#1690)", () => {
    const blocked = "error sending request: client error (Connect): tcp connect error: No route to host (os error 65)";
    expect(screen(waits("http://192.0.2.7:8000", blocked))).toContain("Local Network");
    for (const other of ["connection refused", "No route to host (os error 113)", "unreachable (os error 10065)"]) {
      expect(screen(waits("http://192.0.2.7:8000", other)), other).not.toContain("Local Network");
    }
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

  const picked = vi.fn();

  async function renderNodeError() {
    await act(async () => root.render(h(StartupScreen, {
      modes: null,
      state: "exited",
      stderr: ["Error: Several Ragon nodes are on this network:"],
      protocolErrors: [],
      notices: [],
      onRetry() {},
      onPrimary: picked,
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
    // The window asks about it first (PrimaryDialog.tsx): picking alone changes nothing.
    expect(picked).toHaveBeenCalledExactlyOnceWith("test-node");
  });
});
