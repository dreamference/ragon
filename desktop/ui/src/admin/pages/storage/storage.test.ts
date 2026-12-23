import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { submit } from "../../ActionForm";
import { unavailableArea } from "../../english";
import { mockPrimary, type Action, type AdminTransport, type Request, type Result, type StepUpRequired } from "../../transport";
import { StorageView } from "./StoragePage";
import { cleanKinds, cleanRequest, parseUsage, readUsage, usageKinds, warningFor, type Usage } from "./usage";

const GB = 1e9;
/** A mocked home: user data (models, indexes, sessions) and the safe kinds, in memory only. */
function mockHome(free = 400 * GB) {
  const home = { models: 120 * GB, caches: 8 * GB, logs: 2 * GB, indexes: 5 * GB, sessions: 3 * GB,
    "rotated logs": 1 * GB, "unused images": 6 * GB, free, total: 1000 * GB };
  const calls: Request[] = [];
  const kindsOf = () => ({ models: home.models, caches: home.caches, logs: home.logs + home["rotated logs"],
    indexes: home.indexes, sessions: home.sessions });
  const base = mockPrimary();
  const transport: AdminTransport = {
    ...base,
    catalogue: node => [...base.catalogue(node), {
      id: "storage.clean", area: "storage", label: "Clean up", risk: "change", inputs: {},
      effect: (target, inputs) => `Clean ${inputs.kind} on ${target}.`, command: () => "ragon-admin storage clean",
    } as Action],
    async run(request): Promise<Result | StepUpRequired> {
      calls.push(request);
      if (request.action === "storage.usage") {
        return { summary: "ok", fields: { kinds: kindsOf(), freeBytes: home.free, totalBytes: home.total } } as Result;
      }
      const kind = String(request.inputs.kind);
      if (!(cleanKinds as readonly string[]).includes(kind)) throw new Error("refused");
      const freed = kind === "caches" ? home.caches : kind === "rotated logs" ? home["rotated logs"] : home["unused images"];
      if (kind === "caches") home.caches = 0;
      if (kind === "rotated logs") home["rotated logs"] = 0;
      if (kind === "unused images") home["unused images"] = 0;
      home.free += freed;
      return { summary: `freed ${freed}` };
    },
  };
  return { home, calls, transport };
}

describe("T15 storage", () => {
  it("shows every kind and the free space", async () => {
    const { transport } = mockHome();
    const usage = (await readUsage(transport, transport.primary))!;
    const html = render(h(StorageView, { usage, node: "Primary", clean: () => {} }));
    for (const label of ["Models", "Caches", "Logs", "Indexes", "Sessions"]) expect(html).toContain(label);
    expect(html).toContain("120.0 GB");
    expect(html).toContain("400.0 GB free of 1.0 TB");
    expect(html).not.toContain("role=\"alert\"");
  });

  it("offers only the three safe clean-ups, never a user-data kind", () => {
    const usage = parseUsage({ summary: "", fields: { kinds: Object.fromEntries(usageKinds.map(k => [k, 1])), freeBytes: 5, totalBytes: 10 } } as Result)!;
    const html = render(h(StorageView, { usage, node: "Primary", clean: () => {} }));
    expect(html.match(/<button/g)).toHaveLength(3);
    expect(html).not.toMatch(/Clear (models|indexes|sessions)|Remove (models|sessions)/);
    for (const bad of ["models", "indexes", "sessions", "logs"]) expect(() => cleanRequest("n", bad as never)).toThrow();
  });

  it("warns before the disk fills", () => {
    const usage = (free: number): Usage => ({ kinds: { models: 1, caches: 1, logs: 1, indexes: 1, sessions: 1 }, freeBytes: free, totalBytes: 1000 * GB });
    expect(warningFor(usage(400 * GB))).toBe("none");
    expect(warningFor(usage(120 * GB))).toBe("near");
    expect(warningFor(usage(60 * GB))).toBe("near");
    expect(warningFor(usage(9 * GB))).toBe("low");
    expect(render(h(StorageView, { usage: usage(9 * GB), node: "Primary" }))).toContain("before the disk fills");
    expect(render(h(StorageView, { usage: usage(120 * GB), node: "Primary" }))).toContain("running low");
  });

  it("refuses malformed answers", () => {
    expect(parseUsage({ summary: "" })).toBeUndefined();
    expect(parseUsage({ summary: "", fields: { kinds: { models: 1 }, freeBytes: 1, totalBytes: 2 } } as Result)).toBeUndefined();
    expect(parseUsage({ summary: "", fields: { kinds: Object.fromEntries(usageKinds.map(k => [k, -1])), freeBytes: 1, totalBytes: 2 } } as Result)).toBeUndefined();
    expect(parseUsage({ stepUp: "required", risk: "risky" })).toBeUndefined();
  });

  it("cleans caches, logs and images and leaves user data untouched in the mocked home", async () => {
    const { home, calls, transport } = mockHome();
    const before = { models: home.models, indexes: home.indexes, sessions: home.sessions };
    for (const kind of cleanKinds) await submit(transport, cleanRequest(transport.primary, kind));
    expect({ models: home.models, indexes: home.indexes, sessions: home.sessions }).toEqual(before);
    expect([home.caches, home["rotated logs"], home["unused images"]]).toEqual([0, 0, 0]);
    expect(home.free).toBe(415 * GB);
    expect(calls.every(call => call.action === "storage.clean" && (cleanKinds as readonly string[]).includes(String(call.inputs.kind)))).toBe(true);
    // The page cannot even build a request for a user-data kind; the primary refuses one that is forced.
    await expect(transport.run({ node: transport.primary, action: "storage.clean", inputs: { kind: "sessions" } })).rejects.toThrow();
    expect(home.sessions).toBe(before.sessions);
  });
});

it("mounts the storage, night and power pages only for the offered node actions", async () => {
  const { AdminPage } = await import("../../AdminShell");
  const { connectAdmin } = await import("../../production");
  const transport = await connectAdmin(async msg => msg.type === "admin/nodes" ?
    { status: 200, body: { primary: "n", nodes: [{ id: "n", name: "Primary" }] } } :
    { status: 200, body: { actions: { "night.status": {risk: "read"}, "storage.usage": {risk: "read"}, "services.restart": {risk: "risky"}, "node.reboot": {risk: "danger"} } } }, true);
  const props = { session: { signedIn: true, role: "admin", accounts: true, local: false, reachable: true, user: "sample", apiKey: false },
    node: transport.nodes[0], transport, openJob() {} };
  for (const [area, label] of [["storage", "Reading disk use"], ["night", "Reading the Night Shift schedule"], ["services", "sudo shutdown -r now"]] as const) {
    expect(render(h(AdminPage, { area, ...props }))).toContain(label);
    expect(render(h(AdminPage, { area, ...props, transport: { ...transport, catalogue: () => [] } }))).toContain(unavailableArea[area][0]);
  }
});
