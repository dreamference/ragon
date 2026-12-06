import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { mockPrimary } from "../../transport";
import { HostView } from "./HostPage";
import {
  MANUAL_INSTALL_COMMAND,
  MANUAL_REMOVE_COMMAND,
  parseBundleJobStatus,
  parseHostSnapshot,
  parseRootHelperStatus,
} from "./host";

const noop = () => {};

describe("A44 Host parsers and HostView", () => {
  it("parses structured host checks fail-closed and orders fail and warn items first (RQ-11.2, RQ-22.1)", () => {
    expect(parseHostSnapshot(null)).toBeNull();
    expect(parseHostSnapshot({ checks: "bad" })).toBeNull();
    expect(parseHostSnapshot({ checks: [{ id: "swap", state: "bogus" }] })).toBeNull();

    const parsed = parseHostSnapshot({
      ok: false,
      checks: [
        {
          id: "earlyoom",
          title: "Out-of-memory guard (earlyoom)",
          state: "ok",
          explanation: "earlyoom is armed.",
          fix: { kind: "action", action: "host.setup", manual: "ignored-on-ok" },
        },
        {
          id: "wifi_power_save",
          title: "Wi-Fi multicast power saving",
          state: "warn",
          explanation: "Wi-Fi power saving drops multicast.",
          fix: { kind: "manual", action: null, manual: "ragon-admin host setup", commands: [] },
        },
        {
          id: "swap",
          title: "Swap space",
          state: "fail",
          explanation: "Swap is 16 GB.",
          fix: { kind: "action", action: "host.setup", verbs: ["swap"], manual: "ragon-admin host setup", commands: [] },
        },
      ],
      rootHelper: {
        installed: true,
        safe: true,
        current: true,
        works: true,
        path: "/usr/local/sbin/ragon-node-root",
        verbs: ["probe", "swap"],
      },
    });
    expect(parsed).not.toBeNull();
    expect(parsed!.ok).toBe(false);
    expect(parsed!.checks.map(item => item.id)).toEqual(["swap", "wifi_power_save", "earlyoom"]);
    expect(parsed!.checks[2].fix).toBeNull();
    expect(parsed!.rootHelper?.works).toBe(true);
    expect(parsed!.rootHelper?.manualInstall).toBe(MANUAL_INSTALL_COMMAND);
    expect(parsed!.rootHelper?.manualRemove).toBe(MANUAL_REMOVE_COMMAND);
  });

  it("parses root-helper and bundle job metadata without exposing bundle content fields", () => {
    expect(parseRootHelperStatus({ installed: "yes", works: true })).toBeNull();
    expect(parseBundleJobStatus({ id: "0123456789abcdef", node: "primary", action: "server.stop", state: "done" })).toBeNull();

    const status = parseBundleJobStatus({
      id: "0123456789abcdef",
      node: "primary",
      action: "diag.bundle",
      state: "done",
      result: {
        ok: true,
        fields: {
          fileName: "ragon-support-primary-0123456789abcdef.tar.gz",
          byteSize: 2048,
          downloadOnly: true,
          bytes: "MUST_NEVER_BE_PROJECTED",
        },
      },
    });
    expect(status).toEqual({
      id: "0123456789abcdef",
      node: "primary",
      state: "done",
      fileName: "ragon-support-primary-0123456789abcdef.tar.gz",
      byteSize: 2048,
      downloadOnly: true,
    });
    expect("bytes" in (status as unknown as Record<string, unknown>)).toBe(false);
  });

  it("renders problems on top with Fix / Show manual step, root-helper status, and download-only bundle controls", async () => {
    const transport = mockPrimary();
    const checkResult = await transport.run({ node: "primary", action: "host.check", inputs: {} });
    expect("stepUp" in checkResult).toBe(false);
    if ("stepUp" in checkResult) return;
    const snapshot = parseHostSnapshot(checkResult.fields);
    const html = render(
      h(HostView, {
        node: transport.nodes[0],
        snapshot,
        helper: snapshot?.rootHelper ?? null,
        greyedReason: null,
        busy: false,
        manualCommand: MANUAL_INSTALL_COMMAND,
        copied: false,
        statusMessage: checkResult.summary,
        bundleJob: {
          id: "0000000000000001",
          node: "primary",
          state: "done",
          fileName: "ragon-support-primary-000000000001.tar.gz",
          byteSize: 20,
          downloadOnly: true,
        },
        bundleMessage: "Support bundle ready: ragon-support-primary-000000000001.tar.gz",
        canSetup: true,
        canBundle: true,
        canHelperInstall: true,
        canHelperRemove: true,
        onCheck: noop,
        onFixAll: noop,
        onFixCheck: noop,
        onShowManual: noop,
        onCopyManual: noop,
        onMakeBundle: noop,
        onDownloadBundle: noop,
        onOpenJobs: noop,
      }),
    );
    expect(html).toContain("Check this node");
    expect(html).toContain("Problems to fix");
    expect(html).toContain("Swap space");
    expect(html).toContain(">Fix</button>");
    expect(html).toContain(MANUAL_INSTALL_COMMAND);
    expect(html).toContain("Make a support bundle");
    expect(html).toContain("Download support bundle");
  });

  it("enforces selected-node scoping and download-only delivery on mockPrimary", async () => {
    const transport = mockPrimary();
    await expect(
      transport.run({ node: "primary", action: "diag.bundle", inputs: { node: "member" } }),
    ).rejects.toThrow();

    const started = await transport.run({
      node: "primary",
      action: "diag.bundle",
      inputs: { node: "primary" },
    });
    expect("stepUp" in started).toBe(false);
    if ("stepUp" in started || !started.job) throw new Error("expected job");
    expect(started.fields).toBeUndefined();

    await expect(transport.downloadBundle!("member", started.job)).rejects.toThrow();
    const downloaded = await transport.downloadBundle!("primary", started.job);
    expect(downloaded.fileName).toContain("ragon-support-primary-");
    expect(downloaded.bytes[0]).toBe(0x1f);
    expect(downloaded.bytes[1]).toBe(0x8b);
  });
});
