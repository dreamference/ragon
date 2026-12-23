import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { submit } from "../../ActionForm";
import { mockPrimary, type Action, type AdminTransport, type Request, type Result, type StepUpRequired } from "../../transport";
import { BackupNow, BackupsView, RestoreIntro, RestoreSelect, formatRestoreLabel } from "./BackupsPage";
import {
  backupNeedsPassphrase,
  destinationRequest,
  formatUtc,
  nowRequest,
  parseNames,
  parseStatus,
  passphraseProblem,
  readStatus,
  resolvePickerEntries,
  restoreRequest,
  scheduleRequest,
} from "./backups";
import { backupsText } from "./english";

const FILE = "ragon-backup-20261204T100000Z.bak";
const SUFFIXED_FILE = "ragon-backup-20261204T100000Z-a1b2c3d4e5f6.bak";
const CREATED_AT = "2026-12-04T10:00:00Z";

/** A mocked node: enforces catalogue shapes (e.g. `nodes` as a list on `backup.now`) and step-up on danger. */
function mockNode() {
  const calls: Request[] = [];
  const knownNodes = new Set(["primary", "member"]);
  const state = {
    destination: "",
    fingerprint: "",
    every: "",
    at: "",
    last: undefined as unknown,
    backups: [{ file: FILE, createdAt: CREATED_AT, verified: true }],
  };
  const base = mockPrimary();
  const entry = (id: string, risk: Action["risk"]): Action => ({
    id, area: "backups", label: id, risk, inputs: {}, effect: (node, inputs) => `${id} ${node} ${JSON.stringify(inputs)}`,
    command: () => `ragon-admin ${id}`,
  } as Action);
  const transport: AdminTransport = {
    ...base,
    catalogue: node => [
      ...base.catalogue(node),
      entry("backup.destination", "danger"),
      entry("backup.now", "change"),
      entry("backup.restore", "danger"),
    ],
    stepUp: async () => "token",
    async run(request, token): Promise<Result | StepUpRequired> {
      calls.push(request);
      if (request.action === "backup.status") {
        return {
          summary: "",
          fields: {
            destination: state.destination,
            fingerprint: state.fingerprint,
            timezone: "UTC",
            next: "",
            schedule: state.every ? { every: state.every, at: state.at } : null,
            last: state.last ?? null,
            backups: state.backups,
          },
        } as Result;
      }
      if (request.action === "backup.destinations") {
        if (typeof request.inputs.node !== "string" || !knownNodes.has(request.inputs.node)) throw new Error("unknown node");
        return { summary: "", fields: { node: request.inputs.node, items: ["this-node", "nas"] } } as Result;
      }
      if (request.action === "backup.destination") {
        if (!token) return { stepUp: "required", risk: "danger" };
        state.destination = String(request.inputs.destination);
        state.fingerprint = "abcd1234abcd1234";
        return { summary: "set" };
      }
      if (request.action === "backup.now") {
        const rawNodes = (request.inputs as Record<string, unknown>).nodes;
        if (rawNodes !== undefined) {
          if (!Array.isArray(rawNodes) || rawNodes.length === 0 || rawNodes.some(n => typeof n !== "string" || !knownNodes.has(n))) {
            throw new Error("catalogue refused backup.now nodes");
          }
        }
        state.last = { at: "2026-12-04T10:00:00+00:00", ok: true, message: "Backed up." };
        return { summary: "Backed up." };
      }
      if (request.action === "backup.restore") {
        if (!token) return { stepUp: "required", risk: "danger" };
        return { summary: `Restored accounts and settings from ${FILE} (created ${CREATED_AT}).` };
      }
      throw new Error("refused");
    },
  };
  return { calls, state, transport };
}

describe("T15 backups", () => {
  it("shows the destination, the key note, the UTC schedule and formatted UTC timestamps", () => {
    expect(backupsText.at).toContain("UTC");
    const html = render(h(BackupsView, {
      status: {
        destination: "nas",
        fingerprint: "abcd",
        timezone: "UTC",
        next: "2026-12-05T02:30:00+00:00",
        schedule: { every: "day", at: "02:30" },
        last: { at: "2026-12-04T10:00:05+00:00", ok: false, message: "The backup failed: x" },
      },
    }));
    for (const word of [
      "nas",
      "Key abcd",
      "Every day · 02:30 UTC",
      "Next run: 2026-12-05 02:30 UTC",
      "Failed: The backup failed: x (2026-12-04 10:00:05 UTC)",
      "never the passphrase",
      "keeps the derived key",
    ]) {
      expect(html).toContain(word);
    }
    expect(html).not.toContain("+00:00");
    const empty = render(h(BackupsView, { status: { destination: "", fingerprint: "", next: "" } }));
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

  it("validates the schedule, nowRequest list shape and restore requests", () => {
    expect(scheduleRequest("n", "week", "02:30").inputs).toEqual({ every: "week", at: "02:30" });
    for (const [every, at] of [["hour", "02:30"], ["day", "2:30"], ["day", "25:00"]]) expect(() => scheduleRequest("n", every, at)).toThrow();
    expect(nowRequest("primary").inputs).toEqual({ nodes: ["primary"] });
    expect(nowRequest("primary", ["primary", "member"]).inputs).toEqual({ nodes: ["primary", "member"] });
    expect(nowRequest("primary", []).inputs).toEqual({});
    expect(() => nowRequest("primary", ["primary", "primary"])).toThrow();
    expect(() => nowRequest("primary", ["bad/node"])).toThrow();
    expect(restoreRequest("n", FILE, [FILE]).inputs).toEqual({ backup: FILE });
    expect(restoreRequest("n", SUFFIXED_FILE, [FILE, SUFFIXED_FILE]).inputs).toEqual({ backup: SUFFIXED_FILE });
    expect(restoreRequest("n", FILE, [FILE], "pass").inputs).toEqual({ backup: FILE, passphrase: "pass" });
    for (const bad of ["../../etc/passwd", "/tmp/x.bak", "ragon-backup-x.bak", "ragon-backup-20261204T100000Z-UPPER.bak"]) {
      expect(() => restoreRequest("n", bad, [bad])).toThrow();
    }
    expect(() => restoreRequest("n", FILE, [])).toThrow();
  });

  it("parses backup entries with createdAt, distinguishes verified from unverified, and refuses malformed answers", () => {
    expect(parseStatus({ summary: "" })).toBeUndefined();
    expect(parseStatus({ summary: "", fields: { destination: "a", next: "", fingerprint: "", schedule: { every: "hour", at: "02:30" } } } as Result)).toBeUndefined();
    expect(parseStatus({ summary: "", fields: { destination: "a", next: "", fingerprint: "", backups: [{ file: "bad.bak", createdAt: CREATED_AT }] } } as Result)).toBeUndefined();
    expect(parseStatus({ stepUp: "required", risk: "danger" })).toBeUndefined();
    const olderFile = "ragon-backup-20261203T090000Z.bak";
    const olderAt = "2026-12-03T09:00:00Z";
    const largeFile = "ragon-backup-20261204T093000Z.bak";
    const largeAt = "2026-12-04T09:30:00Z";
    const parsed = parseStatus({
      summary: "",
      fields: {
        destination: "nas",
        next: "",
        fingerprint: "abcd",
        timezone: "UTC",
        backups: [
          { file: FILE, createdAt: CREATED_AT, verified: true },
          { file: largeFile, createdAt: largeAt, verified: false, needsPassphrase: false },
          { file: olderFile, createdAt: olderAt, verified: false, needsPassphrase: true },
        ],
      },
    } as Result);
    expect(parsed?.backups).toEqual([
      { file: FILE, createdAt: CREATED_AT, verified: true },
      { file: largeFile, createdAt: largeAt, verified: false, needsPassphrase: false },
      { file: olderFile, createdAt: olderAt, verified: false, needsPassphrase: true },
    ]);
    expect(formatUtc(CREATED_AT)).toBe("2026-12-04 10:00 UTC");
    const selectHtml = render(h(RestoreSelect, { entries: parsed!.backups! }));
    // S10 residue: the option is only the date and a short state (phone width); the file names are listed under the picker.
    expect(selectHtml).toContain(`value="${FILE}">#1 2026-12-04 10:00 · verified</option>`);
    expect(selectHtml).toContain(`value="${largeFile}">#2 2026-12-04 09:30 · unverified</option>`);
    expect(selectHtml).toContain(`value="${olderFile}">#3 2026-12-03 09:00 · needs passphrase</option>`);
    expect(selectHtml).toContain('aria-label="Choose a backup (times in UTC)"');
    for (const option of selectHtml.match(/<option value="[^"]+">[^<]*<\/option>/g)!) expect(option.replace(/<[^>]+>/g, "").length).toBeLessThanOrEqual(40);
    const untimed = formatRestoreLabel({ file: FILE, createdAt: "", verified: false }, 0);
    expect(untimed.length).toBeLessThanOrEqual(40);
    expect(untimed).toMatch(/^#1 .+… · unverified$/);
    expect(FILE.startsWith(untimed.slice(3, untimed.indexOf("…")))).toBe(true);
    const intro = render(h(RestoreIntro, { destination: "member-share", node: "Member", entries: parsed!.backups! }));
    for (const file of [FILE, largeFile, olderFile]) expect(intro).toContain(`<code>${file}</code>`);
    expect(intro).toContain(`<ol><li>#1 2026-12-04 10:00 · verified<br/><code>${FILE}</code></li>`);
    expect(backupNeedsPassphrase(parsed!.backups![0], "abcd")).toBe(false);
    expect(backupNeedsPassphrase(parsed!.backups![1], "abcd")).toBe(false);
    expect(backupNeedsPassphrase(parsed!.backups![2], "abcd")).toBe(true);
    expect(resolvePickerEntries({ destination: "nas", next: "", fingerprint: "" }, [FILE, SUFFIXED_FILE])).toEqual([
      { file: FILE, createdAt: "", verified: false, needsPassphrase: true },
      { file: SUFFIXED_FILE, createdAt: "", verified: false, needsPassphrase: true },
    ]);
    expect(parseNames({ summary: "", fields: { items: ["a/b"] } } as Result)).toBeUndefined();
    expect(parseNames({ summary: "", fields: { items: ["a", "b"] } } as Result)).toEqual(["a", "b"]);
  });

  it("requires step-up authentication before applying backup.restore, including for passphrase-restored backups", async () => {
    const { calls, transport } = mockNode();
    const olderFile = "ragon-backup-20261203T090000Z.bak";
    const req = restoreRequest(transport.primary, olderFile, [FILE, olderFile], "prior backup passphrase");
    // Without step-up proof, restore is blocked before applying.
    expect("stepUp" in await submit(transport, req)).toBe(true);
    // With step-up proof, restore executes with the passphrase.
    const res = await submit(transport, req, "the admin password");
    expect("summary" in res && res.summary).toContain("Restored accounts and settings");
    const restoreCalls = calls.filter(call => call.action === "backup.restore");
    expect(restoreCalls).toHaveLength(2);
    expect(restoreCalls[1].inputs).toEqual({ backup: olderFile, passphrase: "prior backup passphrase" });
  });

  it("backs up now using nowRequest (list of nodes and default every node) and shows createdAt in status", async () => {
    const { calls, transport } = mockNode();
    await submit(transport, nowRequest(transport.primary));
    await submit(transport, nowRequest(transport.primary, []));
    const nowCalls = calls.filter(call => call.action === "backup.now");
    expect(nowCalls[0].inputs).toEqual({ nodes: ["primary"] });
    expect(nowCalls[1].inputs).toEqual({});
    // Verify a bare string `nodes` is rejected by the catalogue check in mockNode:
    await expect(submit(transport, { node: transport.primary, action: "backup.now", inputs: { nodes: "primary" } }))
      .rejects.toThrow();
    const status = (await readStatus(transport, transport.primary))!;
    expect(status.last?.ok).toBe(true);
    expect(status.backups?.[0]).toEqual({ file: FILE, createdAt: CREATED_AT, verified: true });
  });
});

describe("F19 backup sections", () => {
  it("makes this node's backup primary and the fleet backup a separate secondary action naming the node count", () => {
    const html = render(h(BackupNow, { node: "Member", count: 3, busy: false, ready: true, onNode: () => {}, onAll: () => {} }));
    expect(html).toContain('<button data-ask-id="backup.now" data-ask-page="backups" class="primary" data-admin-control="backup-node">Back up this node</button>');
    expect(html).toContain("Copies the accounts and settings of Member to its destination now.");
    expect(html).toMatch(/<div class="admin-backup-fleet"><h4>Whole fleet<\/h4><p class="admin-help">Starts a backup on each of the 3 nodes[^<]*<\/p><button data-ask-id="backup.now.nodes" data-ask-page="backups" type="button" data-admin-control="backup-fleet">Back up all 3 nodes<\/button>/);
    expect(html.indexOf("Back up this node")).toBeLessThan(html.indexOf("Back up all 3 nodes"));
    const single = render(h(BackupNow, { node: "Primary", count: 1, busy: false, ready: true, onNode: () => {}, onAll: () => {} }));
    expect(single).not.toContain("Whole fleet");
  });

  it("says Backing up only on the button that started the backup", () => {
    const fleet = render(h(BackupNow, { node: "Member", count: 3, busy: true, running: "fleet", ready: true, onNode: () => {}, onAll: () => {} }));
    expect(fleet).toContain('data-admin-control="backup-node" disabled="">Back up this node</button>');
    expect(fleet).toContain('data-admin-control="backup-fleet" disabled="">Backing up…</button>');
    const saving = render(h(BackupNow, { node: "Member", count: 3, busy: true, ready: true, onNode: () => {}, onAll: () => {} }));
    expect(saving).not.toContain("Backing up…");
  });

  it("keeps same-minute backups apart and every picker label within phone width", () => {
    const at = "2026-12-04T10:00:05Z";
    const entries = [
      { file: "ragon-backup-member-20261204T100005Z-a.tar.age", createdAt: at, verified: true },
      { file: "ragon-backup-member-20261204T100041Z-b.tar.age", createdAt: "2026-12-04T10:00:41Z", verified: true },
      { file: `ragon-backup-${"x".repeat(80)}.tar.age`, createdAt: "", verified: false, needsPassphrase: true },
    ];
    const labels = entries.map(formatRestoreLabel);
    expect(new Set(labels).size).toBe(labels.length);
    for (const label of labels) expect(label.length).toBeLessThanOrEqual(40);
  });

  it("gives Restore its own section with source, target and consequence", () => {
    const html = render(h(RestoreIntro, { destination: "member-share", node: "Member", entries: [] }));
    // Said before the person confirms (tracker #1125).
    expect(html).toContain("This revokes the old primary&#x27;s certificate");
    expect(html).toContain("<h3>Restore</h3><dl><dt>From</dt><dd>member-share</dd><dt>Into</dt><dd>Member</dd></dl>");
    expect(html).toContain("Replaces the accounts and settings on Member with those in the chosen backup. Changes made on Member since that backup are lost.");
    expect(render(h(RestoreIntro, { destination: "", node: "Member", entries: [] }))).toContain("<dd>No destination is set yet.</dd>");
  });
});
