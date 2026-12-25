import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { AdminTransport } from "../../transport";
import { transportNight } from "../night/api";
import { parseForgeStatus, parseForgeStorage } from "../forge/forge";

// These files are what `AdminRunner.run` answers for the three reads (tests/test_admin_ui_contract_fixtures.py
// fails when the runner stops matching them), so this test fails when the page stops matching the runner.
const fixture = (name: string): unknown => JSON.parse(readFileSync(new URL(`./${name}.json`, import.meta.url), "utf8"));

describe("Admin page contract with AdminRunner", () => {
  it("the Night page accepts the runner's night.status and keeps its queue", async () => {
    const transport = { catalogue: () => [], read: async () => fixture("night-status") } as unknown as AdminTransport;
    const status = await transportNight(transport, "n1").status();
    expect(status.enabled).toBe(true);
    expect(status.window).toBe("22:00-06:00");
    expect(status.queue.map(t => t.text)).toEqual(["fix the flaky test", "bump the lockfile"]);
    expect(status.finished.map(t => t.status)).toEqual(["done"]);
    expect(status.reports).toEqual(["2026-12-01.md"]);
  });

  it("the Forge page parses the runner's forge.status", () => {
    const status = parseForgeStatus(fixture("forge-status"));
    expect(status).not.toBeNull();
    expect(status?.role).toBe("record");
    expect(status?.repositories).toEqual([
      { name: "owner/alpha", private: false, archived: false, mirror: false },
      { name: "owner/old", private: true, archived: true, mirror: false },
    ]);
    expect(status?.backup.ok).toBe(true);
  });

  it("the Forge page parses the runner's forge.storage", () => {
    const storage = parseForgeStorage(fixture("forge-storage"));
    expect(storage).not.toBeNull();
    expect(storage?.freeGb).toBe(215.4);
    expect(storage?.usage.repositories).toBe(2048);
  });
});
