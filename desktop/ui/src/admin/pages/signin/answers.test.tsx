// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { confirm, press, type, until } from "../../pageControls.testkit";
import { findPython, startPythonAdmin, type PythonAdmin } from "../../pythonAdmin.testkit";
import { mockPrimary, type Action, type AdminTransport, type NodeInfo, type Result, type Session } from "../../transport";
import { SigninSection } from "./SigninPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const node: NodeInfo = { id: "A", name: "A", state: "online" };
const session = { accounts: false, role: "admin" } as unknown as Session;
const show = { mode: "optional", revision: 1, active: null, staged: null, lastTest: null };
const action = (id: string): Action => ({ id, area: "accounts", label: id, risk: "change", inputs: {}, effect: () => id, command: () => id } as Action);

function setup(run: (reads: number) => Promise<Result>, failShowAfterFirst = false) {
  const base = mockPrimary();
  let shows = 0;
  const transport: AdminTransport = {
    ...base,
    catalogue: id => [...base.catalogue(id), action("node.sso.show"), action("node.sso.approve")],
    async read(_node, id) {
      if (id === "node.sso.show") { if (failShowAfterFirst && ++shows > 1) throw new Error("offline"); return show; }
      throw new Error("absent");
    },
    async run() { return run(0); },
  };
  const host = document.body.appendChild(document.createElement("div"));
  const root = createRoot(host);
  return { host, root, transport };
}

async function approve(host: HTMLElement) {
  await act(async () => { [...host.querySelectorAll("button")].find(b => b.textContent === "Approve discovered endpoints" || b.getAttribute("data-ask-id") === "node.sso.approve")!.click(); });
  await act(async () => { host.querySelector<HTMLButtonElement>(".dialog-buttons button.primary")!.click(); });
}

describe("sign-in section answers", () => {
  afterEach(() => { document.body.innerHTML = ""; });
  it("says a refused change did not happen, as an alert", async () => {
    const { host, root, transport } = setup(async () => ({ ok: false, summary: "refused: nothing staged" } as Result));
    await act(async () => root.render(<SigninSection node={node} session={session} transport={transport} openJob={() => {}} />));
    await approve(host);
    const alert = host.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain("refused: nothing staged");
    expect(host.querySelector('[role="status"]')?.textContent ?? "").not.toContain("refused: nothing staged");
    root.unmount();
  });
  it("keeps the done message when only the re-read fails", async () => {
    const { host, root, transport } = setup(async () => ({ summary: "approved" } as Result), true);
    await act(async () => root.render(<SigninSection node={node} session={session} transport={transport} openJob={() => {}} />));
    await approve(host);
    expect(host.textContent).toContain("approved");
    expect(host.querySelector('[role="alert"]')).toBeNull();
    root.unmount();
  });
});

// The controls of the page against the node's real admin runner and account stores.
const python = findPython();

// ana signs in through the company; "gone" did too until the account was removed, which left a deny record.
const SEED = `
from dreamference.accounts.accounts_enterprise_links import AccountsEnterpriseLinks
from dreamference.accounts.accounts_enterprise_store import AccountsEnterpriseStore
from dreamference.accounts.lifecycle import AccountLifecycle
links = AccountsEnterpriseLinks(AccountsEnterpriseStore(store))
store.create_user("gone", "gone-pass")
for name in ("ana", "gone"):
    with store.db:
        store.db.execute(
            "INSERT INTO enterprise_links (iss, sub, user_id, client_id, revision, created, deny_digest)"
            " VALUES ('https://id.example.test', ?, ?, 'ragon', 1, ?, ?)",
            (name, store.user_by_name(name)["user_id"], time.time(),
             links.deny_digest("https://id.example.test", name)))
AccountLifecycle(store).remove("gone", "root")
`;

describe.skipIf(!python)("sign-in page controls change the node's accounts", () => {
  let admin: PythonAdmin;
  let host: HTMLElement;
  let root: Root;
  beforeEach(async () => {
    admin = startPythonAdmin(python!);
    await admin.python(SEED);
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
    await act(async () => root.render(<SigninSection node={node} session={{ accounts: true, role: "admin" } as unknown as Session}
      transport={admin.transport} openJob={() => {}} />));
    await until(() => host.querySelector("section"), "the sign-in page");
  }, 60_000);
  afterEach(async () => {
    await act(async () => root.unmount());
    document.body.innerHTML = "";
    await admin.stop();
  });

  it("gives a linked person a temporary password that signs them in once", async () => {
    await press(host, '[data-ask-id="node.sso.temp-password"][data-ask-row="ana"]');
    await confirm(host);
    const shown = await until(() => host.querySelector("output")?.textContent, "the one-time password");
    expect(admin.sent).toEqual([{ node: "A", action: "node.sso.temp-password", inputs: { name: "ana" } }]);
    expect(await admin.python(`value = [bool(store.verify_password("ana", ${JSON.stringify(shown)})),
    bool(store.user_by_name("ana")["must_change"]), bool(store.verify_password("ana", "member-pass"))]`))
      .toEqual([true, true, false]);
  }, 60_000);

  it("clears the deny record of a removed account", async () => {
    const records = "value = [r['username'] for r in links.deny_records()]";
    expect(await admin.python(records)).toEqual(["gone"]);
    await press(host, '[data-ask-id="node.sso.clear-deny"][data-ask-row="gone"]');
    await confirm(host);
    await until(() => !host.querySelector('[data-ask-id="node.sso.clear-deny"]'), "the record to leave the page");
    expect(admin.sent).toEqual([{ node: "A", action: "node.sso.clear-deny", inputs: { name: "gone" } }]);
    expect(await admin.python(records)).toEqual([]);
  }, 60_000);

  it("rotates the signing key", async () => {
    const current = async () => ((await admin.transport.read("A", "node.signing-key.status", {})) as
      { current: { kid: string }; next: { kid: string } | null });
    const before = await current();
    expect(before.next).toBeFalsy();
    await press(host, '[data-ask-id="node.signing-key.rotate"]');
    await confirm(host);
    await until(() => admin.sent.length && !host.querySelector("dialog"), "the rotation");
    expect(admin.sent).toEqual([{ node: "A", action: "node.signing-key.rotate", inputs: {} }]);
    const status = await current();
    expect(status.next?.kid).toBeTruthy();
    expect(status.next!.kid).not.toBe(before.current.kid);
    await until(() => host.textContent?.includes(status.next!.kid), "the new key on the page");
  }, 60_000);

  it("sets automatic rotation and switches it off again", async () => {
    const days = async () => ((await admin.transport.read("A", "node.signing-key.status", {})) as
      { auto_days: number | null; auto_off_reason?: string });
    const field = (name: string) => host.querySelector<HTMLInputElement>(`[data-ask-id="node.signing-key.auto.${name}"]`)!;
    await type(field("days"), "45");
    await press(host, '[data-ask-id="node.signing-key.auto"]');
    await confirm(host);
    await until(() => admin.sent.length === 1 && !host.querySelector("dialog"), "the interval");
    expect(admin.sent[0]).toEqual({ node: "A", action: "node.signing-key.auto", inputs: { days: "45" } });
    expect((await days()).auto_days).toBe(45);
    await type(field("days"), "off");
    await type(field("reason"), "audit in progress");
    await press(host, '[data-ask-id="node.signing-key.auto"]');
    await confirm(host);
    await until(() => admin.sent.length === 2 && !host.querySelector("dialog"), "the switch off");
    expect(admin.sent[1].inputs).toEqual({ days: "off", reason: "audit in progress" });
    expect(await days()).toMatchObject({ auto_days: null, auto_off_reason: "audit in progress" });
  }, 60_000);
});
