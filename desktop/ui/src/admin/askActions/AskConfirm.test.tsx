// @vitest-environment happy-dom
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { en } from "../english";
import type { Action, AdminTransport, AskCancelResult, AskReview, AskReviewRequest, Request, Result, StepUpRequired } from "../transport";
import { AskConfirm } from "./AskConfirm";
import type { AskOutcome } from "./askActions";
import { askActionsText as t } from "./english";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const NODE_A = "00000000-0000-4000-8000-000000000001";
const NODE_B = "00000000-0000-4000-8000-000000000002";
const baseAction: Action = {
  id: "backup.import", area: "backups", label: "Import archive", risk: "danger",
  inputs: { passcode: { label: "Passcode", kind: "secret" }, bundle: { label: "Bundle", kind: "upload:json:16" } },
  effect: (node, inputs) => `Import ${String(inputs.slot ?? "default")} on ${node}.`,
  command: () => "ragon-admin backup import",
};
const baseProposal: AskReviewRequest = { node: NODE_A, action: baseAction.id, inputs: { slot: "archive-a" }, words: "Import archive-a." };
const makeReview = (patch: Partial<AskReview> = {}): AskReview => ({
  ticket: "00000000-0000-4000-8000-000000000010", action: baseAction.id, node: NODE_A,
  target: { id: NODE_A, name: "node-alpha", scope: "primary" }, inputs: { slot: "archive-a" },
  pageInputs: [], risk: "danger", cuts: false, long: false, stepUp: true, stepUpKind: "password",
  confirm: { kind: "object", phrase: "archive-a" }, undo: null, expiresIn: 300, ...patch,
});
const makeTransport = (overrides: Partial<AdminTransport> = {}): AdminTransport => ({
  nodes: [{ id: NODE_A, name: "node-alpha", state: "online" }], primary: NODE_A,
  catalogue: () => [baseAction], picks: () => [], jobs: () => [], cancel: () => undefined,
  read: async () => ({}), stepUp: async (_req, proof) => `tok:${proof}`,
  run: async () => ({ ok: true, summary: "Done." }),
  askCancel: async (): Promise<AskCancelResult> => ({ cancelled: true, state: "cancelled" }), ...overrides,
});

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); });
function setVal(input: HTMLInputElement, value: string) {
  const set = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  act(() => { set?.call(input, value); input.dispatchEvent(new window.Event("input", { bubbles: true })); input.dispatchEvent(new window.Event("change", { bubbles: true })); });
}

describe("AskConfirm", () => {
  it("renders primary, fleet, and node scopes, disconnect notice, confirm phrases, and proof modes", () => {
    const noop = () => undefined;
    act(() => root.render(h(AskConfirm, { key: "p", proposal: baseProposal, review: makeReview({ cuts: true }), action: baseAction, accounts: true, transport: makeTransport(), openJob: noop, done: noop })));
    for (const text of [t.title(baseAction.label), "Import archive-a on node-alpha.", t.onPrimary("node-alpha"), en.disconnect("node-alpha"), t.typeObject("archive-a"), en.password]) {
      expect(host.textContent).toContain(text);
    }
    act(() => root.render(h(AskConfirm, {
      key: "f", proposal: baseProposal, action: baseAction, accounts: false, transport: makeTransport(), openJob: noop, done: noop,
      review: makeReview({ ticket: "00000000-0000-4000-8000-000000000011", confirm: { kind: "node", phrase: "node-alpha" },
        target: { id: "fleet", name: "fleet", scope: "fleet", members: [{ id: NODE_A, name: "node-alpha", revision: "r1" }, { id: NODE_B, name: "node-beta", revision: "r2" }] } }),
    })));
    for (const text of [t.onFleet(2, "node-alpha, node-beta"), t.typeNode("node-alpha"), en.nameCheck("fleet")]) expect(host.textContent).toContain(text);
    expect(host.querySelectorAll('[data-testid="ask-fleet-members"] li')).toHaveLength(2);
    act(() => root.render(h(AskConfirm, { key: "n", proposal: baseProposal, action: baseAction, accounts: true, transport: makeTransport(), openJob: noop, done: noop,
      review: makeReview({ ticket: "00000000-0000-4000-8000-000000000012", target: { id: NODE_B, name: "node-beta", scope: "node" }, confirm: null, stepUp: false }) })));
    expect(host.textContent).toContain(t.onNode("node-beta"));
    expect(host.querySelectorAll("input")).toHaveLength(0);
  });

  it("validates page-only secret and file upload fields, submits, opens job, and closes Once view", async () => {
    const sent: Request[] = [];
    const jobs: string[] = [];
    const outcomes: AskOutcome[] = [];
    const transport = makeTransport({ run: async (req): Promise<Result> => { sent.push(req); return { ok: true, summary: "Imported.", job: "job-0001", once: { Key: "once-secret-01" } }; } });
    const rev = makeReview({ ticket: "00000000-0000-4000-8000-000000000013", stepUp: false, pageInputs: [{ field: "passcode", required: true }, { field: "bundle", required: true }] });
    act(() => root.render(h(AskConfirm, { proposal: baseProposal, review: rev, action: baseAction, accounts: true, transport, openJob: id => jobs.push(id), done: o => outcomes.push(o) })));
    const fileInput = host.querySelector<HTMLInputElement>('input[type="file"]')!;
    const submitBtn = [...host.querySelectorAll("button")].find(b => b.textContent === en.page(baseAction.label, "node-alpha"))!;
    expect(fileInput.accept).toBe(".json,application/json");
    const setFile = (file: File) => act(() => { Object.defineProperty(fileInput, "files", { value: [file], configurable: true }); fileInput.dispatchEvent(new window.Event("change", { bubbles: true })); });
    setVal(host.querySelector<HTMLInputElement>('input[type="password"]')!, "sample-secret");
    setVal(host.querySelector<HTMLInputElement>('input[type="text"]')!, "archive-a");
    setFile(new File(["0123456789abcdefX"], "bad.json", { type: "application/json" }));
    expect(fileInput.validationMessage).toBe(en.uploadLimit(16));
    expect(submitBtn.disabled).toBe(true);
    const goodFile = new File(["{}"], "ok.json", { type: "application/json" });
    setFile(goodFile);
    expect(fileInput.validity.customError).toBe(false);
    expect(submitBtn.disabled).toBe(false);
    await act(async () => { host.querySelector("form")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true })); });
    expect(sent[0]?.inputs).toMatchObject({ slot: "archive-a", passcode: "sample-secret", bundle: goodFile });
    expect(jobs).toEqual(["job-0001"]);
    expect(host.textContent).toContain("once-secret-01");
    act(() => { [...host.querySelectorAll("button")].find(b => b.textContent === en.close)!.click(); });
    expect(outcomes).toEqual([{ ok: true, summary: "Imported.", job: "job-0001" }]);
  });

  it("handles dynamic step-up, locks controls while in flight, surfaces refusal notes, and cancels cleanly", async () => {
    let resolveRun!: (v: Result | StepUpRequired) => void;
    let resolveCancel!: (v: AskCancelResult) => void;
    const cancelSpy = vi.fn(() => new Promise<AskCancelResult>(r => { resolveCancel = r; }));
    let calls = 0;
    const outcomes: AskOutcome[] = [];
    const transport = makeTransport({ askCancel: cancelSpy, run: () => (++calls === 1 ? Promise.resolve({ stepUp: "required", risk: "danger" }) : new Promise<Result | StepUpRequired>(r => { resolveRun = r; })) });
    act(() => root.render(h(AskConfirm, { proposal: baseProposal, review: makeReview({ ticket: "00000000-0000-4000-8000-000000000014", stepUp: false, confirm: null }), action: baseAction, accounts: true, transport, openJob: () => undefined, done: o => outcomes.push(o) })));
    const submit = () => host.querySelector("form")!.dispatchEvent(new window.Event("submit", { bubbles: true, cancelable: true }));
    await act(async () => { submit(); });
    setVal(host.querySelector<HTMLInputElement>('input[type="password"]')!, "sample-proof");
    await act(async () => { submit(); });
    const cancelBtn = [...host.querySelectorAll("button")].find(b => b.textContent === en.cancel)!;
    expect(cancelBtn.disabled).toBe(true);
    act(() => { host.querySelector("dialog")!.dispatchEvent(new window.Event("cancel", { cancelable: true })); });
    expect(cancelSpy).not.toHaveBeenCalled();
    await act(async () => { resolveRun({ ok: false, refused: "ask_confirm", summary: "Phrase mismatch." }); });
    expect(host.querySelector('[role="status"]')?.textContent).toBe("Phrase mismatch.");
    await act(async () => { cancelBtn.click(); });
    expect(host.textContent).toContain(t.cancelling);
    await act(async () => { resolveCancel({ cancelled: true, state: "cancelled" }); });
    expect(outcomes).toEqual([{ ok: false, cancelled: true, summary: t.cancelled }]);
  });
});
