// @vitest-environment happy-dom
// The Admin Sign-in page, rendered and pressed: each control goes through the real admin transport to a stand-in
// node that keeps the company sign-in settings, so what is asserted is the request the node received and what the
// page shows after it re-reads (test-gap #3115 #3122 #3128).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { connectAdmin } from "../../production";
import type { NodeInfo, Session } from "../../transport";
import { confirmDialog, fakeNode, PRIMARY, typeInto, type Outcome, type Risk } from "../fakeNode.testkit";
import { SigninSection } from "./SigninPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const reads = ["show", "preview", "links", "denied", "recheck.status", "password-policy"].map(name => `node.sso.${name}`);
const RISKS: Record<string, Risk> = {
  ...Object.fromEntries(reads.map(id => [id, "read" as Risk])),
  ...Object.fromEntries(["set", "secret", "test", "recheck.interval", "recheck.now", "recheck.confirm", "recheck.release", "recheck.on", "recheck.off"]
    .map(name => [`node.sso.${name}`, "danger" as Risk])),
};
const node: NodeInfo = { id: PRIMARY, name: "Primary", state: "online" };
const session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false } as Session;

interface State {
  staged: Record<string, unknown> | null; secret: boolean; lastTest: { ok: boolean; at: number } | null;
  hours: number; off: string; held: number; ran: string[];
}
const TEST_LINK = "https://ragon.example.test/sso/test/t1";
const fresh = (): State => ({ staged: null, secret: false, lastTest: null, hours: 6, off: "", held: 0, ran: [] });

function server(state: State) {
  return fakeNode({
    risks: RISKS,
    read(action) {
      if (action === "node.sso.show") {
        return {
          mode: "optional", revision: 1, active: null, lastTest: state.lastTest,
          staged: state.staged && { ...state.staged, secretConfigured: state.secret },
        };
      }
      if (action === "node.sso.links") return { links: [{ username: "ana", role: "user", issuer: "https://idp.example.test", subject: "s1" }] };
      if (action === "node.sso.denied") return { records: [] };
      if (action === "node.sso.recheck.status") return { hours: state.hours, off: state.off, held: state.held, lines: [] };
      return undefined;
    },
    act(action, inputs): Outcome {
      if (action === "node.sso.set") state.staged = { ...state.staged, ...inputs };
      else if (action === "node.sso.secret") state.secret = typeof inputs.secret === "string" && inputs.secret.length > 0;
      // The node only mints the one-time link; lastTest changes when the link's sign-in comes back, not here.
      else if (action === "node.sso.test") return { summary: `done ${action}`, once: { link: TEST_LINK } };
      else if (action === "node.sso.recheck.interval") state.hours = Number(inputs.hours);
      else if (action === "node.sso.recheck.off") state.off = String(inputs.reason);
      else if (action === "node.sso.recheck.on") state.off = "";
      else if (action === "node.sso.recheck.confirm" || action === "node.sso.recheck.release") state.held = 0;
      state.ran.push(action);
      return { summary: `done ${action}` };
    },
  });
}

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); });

async function open(state: State) {
  const n = server(state);
  const transport = await connectAdmin(n.send, true);
  await act(async () => root.render(<SigninSection node={node} session={session} transport={transport} openJob={() => undefined} />));
  await act(async () => undefined);
  return n;
}
const anchor = (id: string) => host.querySelector<HTMLElement>(`[data-ask-id="${id}"]`);
const press = async (el: HTMLElement | null | undefined) => { expect(el, "the control is not on the page").toBeTruthy(); await act(async () => el!.click()); };
const field = (id: string) => anchor(id) as HTMLInputElement;
const submitForm = async (button: HTMLElement | null) => {
  expect(button, "the control is not on the page").toBeTruthy();
  await act(async () => button!.closest("form")!.requestSubmit());
};
const confirm = (n: { events: string[] }) => confirmDialog(n, node.name, "node.sso.show");

describe("Admin Sign-in page controls", () => {
  it("saves the provider settings and then the client secret", async () => {
    const state = fresh();
    const n = await open(state);
    await typeInto(field("node.sso.set.label"), "Company");
    await typeInto(field("node.sso.set.issuer"), "https://idp.example.test/realm");
    await typeInto(field("node.sso.set.clientId"), "ragon-client");
    await typeInto(field("node.sso.set.webOrigin"), "https://ragon.example.test");
    await submitForm(anchor("node.sso.set"));
    await confirm(n);
    expect(n.received).toEqual([{
      action: "node.sso.set", stepUp: "proof-pw",
      inputs: { label: "Company", issuer: "https://idp.example.test/realm", clientId: "ragon-client", webOrigin: "https://ragon.example.test" },
    }]);
    expect(state.staged).toMatchObject({ label: "Company", clientId: "ragon-client" });
    expect(host.textContent).toContain("No client secret is configured yet.");

    await typeInto(field("node.sso.secret.secret"), "s3cret-value");
    await submitForm(anchor("node.sso.secret"));
    await confirm(n);
    expect(n.received[1]).toEqual({ action: "node.sso.secret", inputs: { secret: "s3cret-value" }, stepUp: "proof-pw" });
    expect(state.secret).toBe(true);
    expect(host.textContent).toContain("A client secret is configured.");
    // The secret is cleared from the form once sent and never shown on the page.
    expect(field("node.sso.secret.secret").value).toBe("");
    expect(host.textContent).not.toContain("s3cret-value");
  });

  it("tests the company sign-in: shows the one-time link, and later the outcome", async () => {
    const state = fresh();
    const n = await open(state);
    expect(host.textContent).toContain("Not tested yet.");
    await press(anchor("node.sso.test"));
    await confirm(n);
    expect(n.received).toEqual([{ action: "node.sso.test", inputs: {}, stepUp: "proof-pw" }]);
    const link = () => Array.from(document.body.querySelectorAll("output")).find(out => out.textContent === TEST_LINK);
    expect(link()?.previousElementSibling?.textContent).toBe("One-time test link");
    expect(host.textContent).toContain("Not tested yet.");
    await press(Array.from(link()!.closest("section")!.parentElement!.querySelectorAll<HTMLButtonElement>("button")).find(b => b.textContent === "Close"));
    expect(link()).toBeUndefined();

    // The identity provider's round trip happens elsewhere; the page opened again shows its outcome.
    state.lastTest = { ok: true, at: 1_800_000_000 };
    act(() => root.unmount());
    root = createRoot(host);
    await open(state);
    expect(host.textContent).toContain("Last test passed");
    expect(host.textContent).not.toContain("Not tested yet.");
  });

  it("sets the re-check interval, runs it now for a person, confirms a held round, turns it off and on", async () => {
    const state = { ...fresh(), held: 2 };
    const n = await open(state);
    expect(host.textContent).toContain("Re-check is on, every 6 h.");

    await typeInto(field("node.sso.recheck.interval.hours"), "12");
    await submitForm(anchor("node.sso.recheck.interval"));
    await confirm(n);
    expect(n.received[0]).toEqual({ action: "node.sso.recheck.interval", inputs: { hours: 12 }, stepUp: "proof-pw" });
    expect(host.textContent).toContain("Re-check is on, every 12 h.");

    const who = anchor("node.sso.recheck.now.name") as unknown as HTMLSelectElement;
    await act(async () => { who.value = "ana"; who.dispatchEvent(new Event("change", { bubbles: true })); });
    await submitForm(anchor("node.sso.recheck.now"));
    await confirm(n);
    expect(n.received[1]).toEqual({ action: "node.sso.recheck.now", inputs: { name: "ana" }, stepUp: "proof-pw" });

    expect(host.textContent).toContain("A round is held: the provider refused 2 people.");
    await press(anchor("node.sso.recheck.confirm"));
    await confirm(n);
    expect(n.received[2]).toEqual({ action: "node.sso.recheck.confirm", inputs: {}, stepUp: "proof-pw" });
    expect(state.held).toBe(0);
    expect(host.textContent).toContain("No round is held.");
    expect(anchor("node.sso.recheck.confirm")).toBeNull();

    await typeInto(field("node.sso.recheck.off.reason"), "planned maintenance");
    await submitForm(anchor("node.sso.recheck.off"));
    await confirm(n);
    expect(n.received.at(-1)).toEqual({ action: "node.sso.recheck.off", inputs: { reason: "planned maintenance" }, stepUp: "proof-pw" });
    expect(host.textContent).toContain("Re-check is OFF (planned maintenance)");

    await press(anchor("node.sso.recheck.on"));
    await confirm(n);
    expect(n.received.at(-1)).toEqual({ action: "node.sso.recheck.on", inputs: {}, stepUp: "proof-pw" });
    expect(host.textContent).toContain("Re-check is on, every 12 h.");
  });

  it("releases a held round with its button", async () => {
    const state = { ...fresh(), held: 3 };
    const n = await open(state);
    await press(anchor("node.sso.recheck.release"));
    await confirm(n);
    expect(n.received).toEqual([{ action: "node.sso.recheck.release", inputs: {}, stepUp: "proof-pw" }]);
    expect(state.held).toBe(0);
    expect(host.textContent).toContain("No round is held.");
    expect(anchor("node.sso.recheck.release")).toBeNull();
  });
});
