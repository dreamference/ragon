import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { submit } from "../../ActionForm";
import { mockPrimary, type Action, type AdminTransport, type Request, type Result, type StepUpRequired } from "../../transport";
import { BackupsView } from "./BackupsPage";
import { destinationRequest, parseNames, parseStatus, passphraseProblem, readStatus, restoreRequest, scheduleRequest } from "./backups";

const FILE = "ragon-backup-20261204T100000Z.bak";
/** A mocked node: the primary asks for the password on a danger action, as the real one does. */
function mockNode() {
  const calls: Request[] = [];
  const state = { destination: "", fingerprint: "", every: "", at: "", last: undefined as unknown, files: [FILE] };
  const base = mockPrimary();
  const entry = (id: string, risk: Action["risk"]): Action => ({
    id, area: "backups", label: id, risk, inputs: {}, effect: (node, inputs) => `${id} ${node} ${JSON.stringify(inputs)}`,
    command: () => `ragon-admin ${id}`,
  } as Action);
  const transport: AdminTransport = {
    ...base,
    catalogue: node => [...base.catalogue(node), entry("backup.destination", "danger"), entry("backup.now", "change")],
    stepUp: async () => "token",
    async run(request, token): Promise<Result | StepUpRequired> {
      calls.push(request);
      if (request.action === "backup.status") {
        return { summary: "", fields: { destination: state.destination, fingerprint: state.fingerprint, next: "",
          schedule: state.every ? { every: state.every, at: state.at } : null, last: state.last ?? null } } as Result;
      }
      if (request.action === "backup.destinations") return { summary: "", fields: { items: ["this-node", "nas"] } } as Result;
      if (request.action === "backup.destination") {
        if (!token) return { stepUp: "required", risk: "danger" };
        state.destination = String(request.inputs.destination);
        state.fingerprint = "abcd1234abcd1234";
        return { summary: "set" };
      }
      if (request.action === "backup.now") {
        state.last = { at: "2026-12-04T10:00:00+00:00", ok: true, message: "Backed up." };
        return { summary: "Backed up." };
      }
      throw new Error("refused");
    },
  };
  return { calls, state, transport };
}

describe("T15 backups", () => {
  it("shows the destination, the key, the schedule and the last result", () => {
    const html = render(h(BackupsView, { node: "Primary", status: { destination: "nas", fingerprint: "abcd", next: "2026-12-05T02:30:00+00:00",
      schedule: { every: "day", at: "02:30" }, last: { at: "2026-12-04T10:00:00+00:00", ok: false, message: "The backup failed: x" } } }));
    for (const word of ["nas", "Key abcd", "Every day", "02:30", "Failed: The backup failed: x", "never the passphrase"]) expect(html).toContain(word);
    const empty = render(h(BackupsView, { node: "Primary", status: { destination: "", fingerprint: "", next: "" } }));
    for (const word of ["No destination is set yet.", "No backup key yet.", "No backup has run yet."]) expect(empty).toContain(word);
  });

  it("builds a destination request only for a listed name with the passphrase typed twice", () => {
    const names = ["this-node", "nas"];
    expect(destinationRequest("n", "nas", names, "long enough pass", "long enough pass").inputs)
      .toEqual({ destination: "nas", passphrase: "long enough pass" });
    for (const typed of ["/tmp", "../x", "nas/..", "other"]) expect(() => destinationRequest("n", typed, names, "long enough pass", "long enough pass")).toThrow();
    expect(() => destinationRequest("n", "nas", names, "long enough pass", "different one")).toThrow();
    expect(passphraseProblem("short", "short")).toBe("short");
    expect(passphraseProblem("long enough pass", "nope nope nope")).toBe("mismatch");
    expect(passphraseProblem("long enough pass", "long enough pass")).toBeUndefined();
  });

  it("setting the destination needs the password step and the passphrase never reaches the status", async () => {
    const { calls, state, transport } = mockNode();
    const request = destinationRequest(transport.primary, "nas", ["nas"], "long enough pass", "long enough pass");
    expect("stepUp" in await submit(transport, request)).toBe(true);
    expect(state.destination).toBe("");
    await submit(transport, request, "the password");
    expect(state.destination).toBe("nas");
    const status = (await readStatus(transport, transport.primary))!;
    expect(JSON.stringify(status)).not.toContain("long enough pass");
    expect(calls.filter(call => call.action === "backup.destination")).toHaveLength(2);
  });

  it("validates the schedule and restore requests", () => {
    expect(scheduleRequest("n", "week", "02:30").inputs).toEqual({ every: "week", at: "02:30" });
    for (const [every, at] of [["hour", "02:30"], ["day", "2:30"], ["day", "25:00"]]) expect(() => scheduleRequest("n", every, at)).toThrow();
    expect(restoreRequest("n", FILE, [FILE]).inputs).toEqual({ backup: FILE });
    expect(restoreRequest("n", FILE, [FILE], "pass").inputs).toEqual({ backup: FILE, passphrase: "pass" });
    for (const bad of ["../../etc/passwd", "/tmp/x.bak", "ragon-backup-x.bak"]) expect(() => restoreRequest("n", bad, [bad])).toThrow();
    expect(() => restoreRequest("n", FILE, [])).toThrow();
  });

  it("refuses malformed answers", () => {
    expect(parseStatus({ summary: "" })).toBeUndefined();
    expect(parseStatus({ summary: "", fields: { destination: "a", next: "", fingerprint: "", schedule: { every: "hour", at: "02:30" } } } as Result)).toBeUndefined();
    expect(parseStatus({ stepUp: "required", risk: "danger" })).toBeUndefined();
    expect(parseNames({ summary: "", fields: { items: ["a/b"] } } as Result)).toBeUndefined();
    expect(parseNames({ summary: "", fields: { items: ["a", "b"] } } as Result)).toEqual(["a", "b"]);
  });

  it("backs up now and shows the last result", async () => {
    const { transport } = mockNode();
    await submit(transport, { node: transport.primary, action: "backup.now", inputs: {} });
    expect((await readStatus(transport, transport.primary))!.last?.ok).toBe(true);
  });
});
