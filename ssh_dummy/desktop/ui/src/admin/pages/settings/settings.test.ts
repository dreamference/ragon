import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { SettingsForm } from "./SettingsPage";
import { changes, needsRestart, refusal, save, type SettingField, type SettingsApi } from "./model";
// Loaded here, before any test's time is counted, not inside the one test that needs them.
import { AdminPage } from "../../AdminShell";
import { connectAdmin } from "../../production";

const steps: SettingField = { name: "numSchedulerSteps", kind: "int:1..64", value: 8, default: 8, help: "Steps per round.", restart: true };
const best: SettingField = { name: "bestOf", kind: "int:1..9", value: 3, default: 3, help: "Attempts.", restart: false };
const flag: SettingField = { name: "autofill", kind: "bool", value: false, default: false, help: "Autofill.", restart: false };

describe("T15 settings cases", () => {
  it("refuses an out-of-range value and sends nothing", async () => {
    for (const bad of [0, 65, 1.5, "8", true, NaN, null]) expect(refusal(steps, bad)).not.toBeNull();
    expect(refusal(steps, 64)).toBeNull();
    expect(refusal(flag, "yes")).not.toBeNull();
    const api: SettingsApi = { get: vi.fn(), set: vi.fn() };
    expect((await save(api, "server", [steps], { numSchedulerSteps: 65 })).error).toBeTruthy();
    expect(api.set).not.toHaveBeenCalled();
  });

  it("sends only changed fields and notes a restart", async () => {
    const api: SettingsApi = { get: vi.fn(), set: vi.fn(async () => ({ summary: "ok", restart: true })) };
    await save(api, "server", [steps], { numSchedulerSteps: 4 });
    expect(api.set).toHaveBeenCalledWith("server", { numSchedulerSteps: 4 });
    expect(changes([steps, best], { numSchedulerSteps: 8, bestOf: 2 })).toEqual({ bestOf: 2 });
    expect(needsRestart([steps, best], { numSchedulerSteps: 4 })).toBe(true);
    expect(needsRestart([steps, best], { bestOf: 2 })).toBe(false);
  });

  it("renders help, the range, the restart note and a read-only raw view", () => {
    const html = render(h(SettingsForm, { section: "server", answer: { fields: [steps, flag], raw: "num_scheduler_steps = 4", note: "" } }));
    expect(html).toContain("Steps per round.");
    expect(html).toContain("Allowed: 1 to 64");
    expect(html).toContain("Needs a restart");
    expect(html).not.toContain("Takes effect at once");
    expect(html).toMatch(/<textarea[^>]*readOnly=""|<textarea[^>]*readonly=""/i);
    expect(html).toContain("num_scheduler_steps = 4");
  });

  it("says a section without settings has none", () => {
    expect(render(h(SettingsForm, { section: "web", answer: { fields: [], raw: "", note: "" } }))).toContain("no settings yet");
  });
});

it("mounts the structured editor beside Developer settings and preserves typed values on the wire", async () => {
  const transport = await connectAdmin(async msg => {
    if (msg.type === "admin/nodes") return { status: 200, body: { primary: "n", nodes: [{ id: "n", name: "Primary", hasSource: true }] } };
    if (msg.type === "admin/catalogue") return { status: 200, body: { actions: { "settings.get": { risk: "read" }, "settings.set": { risk: "change" } } } };
    expect(msg.inputs).toEqual({ section: "server", values: { numSchedulerSteps: 3 } });
    return { status: 200, body: { ok: true, result: { ok: true, summary: "saved" } } };
  }, true);
  const html = render(h(AdminPage, { area: "settings", node: transport.nodes[0], transport, openJob() {}, session: {
    signedIn: true, role: "admin", accounts: true, local: false, reachable: true, user: "sample", apiKey: false } }));
  for (const label of ["Settings group", "Search settings", "Enable Developer area"]) expect(html).toContain(label);
  await expect(transport.run({ node: "n", action: "settings.set", inputs: { section: "server", values: { numSchedulerSteps: 3 } } })).resolves.toMatchObject({ summary: "saved" });
});

it("reports a completed settings write when only the subsequent read fails", async () => {
  const { writeSettings } = await import("./SettingsPage");
  const { mockPrimary } = await import("../../transport");
  const base = mockPrimary();
  let writes = 0;
  const transport = { ...base, run: async () => { writes++; return { ok: true, summary: "Saved." }; },
    read: async () => { throw Error(); } };
  const result = await writeSettings(transport, base.primary, "server", { numSchedulerSteps: 3 });
  expect(result.updated).toBeUndefined();
  expect(result.note).toContain("Settings saved.");
  expect(writes).toBe(1);
});
