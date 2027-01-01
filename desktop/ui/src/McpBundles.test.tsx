// @vitest-environment happy-dom
// Unit tests for McpBundles: installed list, bundle preview, blocked and replacing states, install and remove callbacks.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import * as bridge from "./bridge";
import { McpBundles } from "./McpBundles";
import type { RpcClient } from "./rpc";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const summary: bridge.BundleSummary = {
  name: "demo", dir: "/tmp/demo", displayName: "Demo Bundle", version: "1.0.0", description: "Does demo things.", author: "Example Co",
  serverType: "node", command: "node", args: ["server.js", "a b"], env: { MODE: "test" }, settings: [], signed: false, files: 3, unpackedBytes: 2048,
  fetches: null, refusal: null, installed: false,
};
const installedBundle: bridge.InstalledBundle = { name: "demo", displayName: "Demo Bundle", version: "1.0.0", author: "Example Co", dir: "/tmp/demo" };

let host: HTMLDivElement;
let root: Root;
const request = vi.fn(async (..._args: unknown[]) => null);
const notice = vi.fn();
const onChanged = vi.fn();

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  request.mockClear(); notice.mockClear(); onChanged.mockClear();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function mount(config: unknown = {}, airgapped = false): Promise<void> {
  const client = { request } as unknown as RpcClient;
  await act(async () => { root.render(<McpBundles {...{ client }} config={config} airgapped={airgapped} notice={notice} onChanged={onChanged} />); });
  await act(async () => { await Promise.resolve(); });
}
function button(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((b) => b.textContent?.startsWith(label));
  if (!found) throw new Error(`no button ${label}`);
  return found;
}
async function click(label: string): Promise<void> {
  await act(async () => { button(label).click(); await Promise.resolve(); });
}
function pickWith(next: bridge.BundleSummary): void {
  vi.spyOn(bridge.mcpBundles, "list").mockResolvedValue([]);
  vi.spyOn(bridge.mcpBundles, "pick").mockResolvedValue({ token: "t1", file: "demo.mcpb", summary: next });
}

describe("McpBundles", () => {
  it("shows the pick button and an empty list when nothing is installed", async () => {
    vi.spyOn(bridge.mcpBundles, "list").mockResolvedValue([]);
    await mount();
    expect(host.textContent).toContain("Install from a file");
    expect(host.querySelector("table")).toBeNull();
  });

  it("falls back to an empty list when listing fails", async () => {
    vi.spyOn(bridge.mcpBundles, "list").mockRejectedValue(new Error("no host"));
    await mount();
    expect(host.querySelector("table")).toBeNull();
  });

  it("lists installed bundles and removes one after confirming", async () => {
    vi.spyOn(bridge.mcpBundles, "list").mockResolvedValue([installedBundle]);
    const remove = vi.spyOn(bridge.mcpBundles, "remove").mockResolvedValue(null);
    vi.stubGlobal("confirm", vi.fn(() => true));
    await mount();
    expect(host.textContent).toContain("by Example Co");
    await click("Remove");
    expect(request).toHaveBeenCalledWith("config/batchWrite", expect.anything());
    expect(remove).toHaveBeenCalledWith("demo");
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  it.fails("#6791 leaves config.toml to the main process, which holds the bundles, when a removal is refused", async () => {
    vi.spyOn(bridge.mcpBundles, "list").mockResolvedValue([installedBundle]);
    vi.spyOn(bridge.mcpBundles, "remove").mockRejectedValue(new Error("another MCP bundle is being installed"));
    vi.stubGlobal("confirm", vi.fn(() => true));
    await mount();
    await click("Remove");
    expect(notice).toHaveBeenCalledOnce();
    expect(request).not.toHaveBeenCalled();
    expect(onChanged).not.toHaveBeenCalled();
  });

  it("keeps the bundle when removal is declined", async () => {
    vi.spyOn(bridge.mcpBundles, "list").mockResolvedValue([installedBundle]);
    const remove = vi.spyOn(bridge.mcpBundles, "remove").mockResolvedValue(null);
    vi.stubGlobal("confirm", vi.fn(() => false));
    await mount();
    await click("Remove");
    expect(remove).not.toHaveBeenCalled();
  });

  it("previews a picked bundle with its command line, environment and size", async () => {
    pickWith(summary);
    await mount();
    await click("Install from a file");
    expect(host.textContent).toContain('node server.js "a b"');
    expect(host.textContent).toContain("MODE=test");
    expect(host.textContent).toContain("2 KB");
    expect(host.textContent).toContain("Not signed.");
  });

  it("installs a picked bundle and reports the change", async () => {
    pickWith(summary);
    const install = vi.spyOn(bridge.mcpBundles, "install").mockResolvedValue({ name: "demo", dir: "/tmp/demo", server: { command: "node", args: [], cwd: "/tmp/demo" } });
    await mount();
    await click("Install from a file");
    await click("Install");
    expect(install).toHaveBeenCalledWith("t1", {}, false);
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  it("offers Replace when the server is configured and disables Install while airgapped for a fetching bundle", async () => {
    pickWith({ ...summary, fetches: "npx" });
    await mount({ mcp_servers: { demo: {} } }, true);
    await click("Install from a file");
    expect(button("Replace").disabled).toBe(true);
    expect(host.textContent).toContain("installing replaces it");
    expect(host.textContent).toContain("not installed while airgapped");
  });

  it("blocks a refused bundle and Cancel returns to the pick button", async () => {
    pickWith({ ...summary, refusal: "wrong platform" });
    await mount();
    await click("Install from a file");
    expect(host.querySelector("[role=alert]")?.textContent).toContain("wrong platform");
    expect(button("Install").disabled).toBe(true);
    await click("Cancel");
    expect(host.textContent).toContain("Install from a file");
  });
});
