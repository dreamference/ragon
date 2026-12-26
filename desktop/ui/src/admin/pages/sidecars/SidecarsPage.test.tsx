// @vitest-environment happy-dom
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { mockPrimary, type Request, type Session } from "../../transport";
import { SidecarsPage } from "./SidecarsPage";
import { sidecarsText as text } from "./english";
import vectors from "../../../../../../ragon-rs/web/vectors/airgap-unconfirmed.json";

// Owner Q76b, x2-secrev-1696: switching the air gap off is a protection switched off. The page's own
// control asks, before its first submission, for the password AND the node's name typed, and the
// request carries the typed name (the server checks it against the node's current name).

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false };

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); });

function setVal(input: HTMLInputElement, value: string) {
  const set = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  set?.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
}
const settle = () => act(async () => { for (let i = 0; i < 5; i += 1) await Promise.resolve(); });

async function openOff() {
  const mock = mockPrimary({ sidecars: { primary: { airgapped: true, lastAudit: null } } });
  const sent: { request: Request; token?: string }[] = [];
  const proofs: string[] = [];
  const transport = mock;
  transport.stepUp = async (_request: Request, proof: string) => { proofs.push(proof); return `tok:${proof}`; };
  transport.run = async (request: Request, token?: string) => { sent.push({ request, token }); return { ok: true, summary: "Air-gap switched off." }; };
  const node = mock.nodes.find(item => item.id === mock.primary)!;
  await act(async () => root.render(h(SidecarsPage, { node, session: admin, transport, openJob: () => {} })));
  await settle();
  const button = [...host.querySelectorAll("button")].find(item => item.textContent === text.airgapTurnOff);
  expect(button).toBeTruthy();
  await act(async () => button!.click());
  return { node, sent, proofs };
}

describe("Sidecars air gap OFF (x2-secrev-1696)", () => {
  it("asks for the password and the typed node name before anything is sent", async () => {
    const { node, sent } = await openOff();
    expect(sent).toEqual([]);
    const dialog = host.querySelector("form")!;
    expect(dialog.querySelector('input[type="password"]')).toBeTruthy();
    const name = dialog.querySelector<HTMLInputElement>('[data-testid="confirm-node-name"]');
    expect(name).toBeTruthy();
    const confirm = [...dialog.querySelectorAll("button")].find(item => item.className === "danger-button")!;
    await act(async () => setVal(dialog.querySelector<HTMLInputElement>('input[type="password"]')!, "secret"));
    expect(confirm.disabled).toBe(true);
    await act(async () => setVal(name!, "not-the-node"));
    expect(confirm.disabled).toBe(true);
    await act(async () => setVal(name!, node.name));
    expect(confirm.disabled).toBe(false);
  });

  it("sends the typed name with the step-up token", async () => {
    const { node, sent, proofs } = await openOff();
    const dialog = host.querySelector("form")!;
    await act(async () => setVal(dialog.querySelector<HTMLInputElement>('input[type="password"]')!, "secret"));
    await act(async () => setVal(dialog.querySelector<HTMLInputElement>('[data-testid="confirm-node-name"]')!, node.name));
    await act(async () => dialog.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
    await settle();
    expect(proofs).toEqual(["secret"]);
    expect(sent).toHaveLength(1);
    expect(sent[0].request).toMatchObject({ action: "airgap.set", inputs: { level: "off" }, nodeName: node.name });
    expect(sent[0].token).toBe("tok:secret");
  });
});

describe("Sidecars air gap set but not confirmed (#1700)", () => {
  async function shown(fields: Record<string, unknown>) {
    const mock = mockPrimary({ sidecars: { primary: { airgapped: false, lastAudit: null } } });
    const read = mock.read.bind(mock);
    mock.read = (async (nodeId: string, action: string, args: Record<string, unknown>) => {
      const answer = await read(nodeId, action as never, args as never);
      return action === "airgap.status" ? { ...(answer as object), ...fields } : answer;
    }) as typeof mock.read;
    const node = mock.nodes.find(item => item.id === mock.primary)!;
    await act(async () => root.render(h(SidecarsPage, { node, session: admin, transport: mock, openJob: () => {} })));
    await settle();
    const find = (label: string) => [...host.querySelectorAll("button")].find(item => item.textContent === label);
    return { on: find(text.airgapTurnOn), off: find(text.airgapTurnOff) };
  }
  const open = { level: "off", configured: "on", configWritable: true };

  // What the web server makes of each reason (ragon-rs/web/src/sidecars.rs reads the same file).
  it.each([...vectors.cases, { name: "no sentence at all", shown: undefined }])(
    "says why and offers to turn it off as well as on: $name",
    async ({ shown: sentence }) => {
      const { on, off } = await shown({ ...open, ...(sentence && { unconfirmed: sentence }) });
      if (sentence) expect(host.textContent).toContain(sentence);
      expect(on?.disabled).toBe(false);
      expect(off?.disabled).toBe(false);
      await act(async () => off!.click());
      // The same confirmation as any switching off: password and node name.
      expect(host.querySelector('[data-testid="confirm-node-name"]')).toBeTruthy();
      expect(host.querySelector('form input[type="password"]')).toBeTruthy();
    },
  );

  it("offers nothing to press while the node cannot write its policy", async () => {
    const { on, off } = await shown({ ...open, configWritable: false, unconfirmed: vectors.cases[0].shown });
    expect(on?.disabled).toBe(true);
    expect(off?.disabled).toBe(true);
    expect(host.textContent).toContain(vectors.cases[0].shown);
    expect(host.textContent).toContain(text.airgapUnwritable);
  });

  it("offers one button where the setting is confirmed", async () => {
    const { on, off } = await shown({ level: "off", configured: "off", configWritable: true });
    expect(on).toBeTruthy();
    expect(off).toBeUndefined();
  });
});
