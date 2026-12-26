// @vitest-environment happy-dom
// The person controls of the Accounts page against the node's real admin runner and account stores.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { confirm, press, type, until } from "../../pageControls.testkit";
import { findPython, startPythonAdmin, type PythonAdmin } from "../../pythonAdmin.testkit";
import type { NodeInfo, Session } from "../../transport";
import { AccountsPage } from "./AccountsPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const node: NodeInfo = { id: "A", name: "A", state: "online" };
const session = { accounts: true, role: "admin", user: "root" } as unknown as Session;
const python = findPython();

// ana is signed in on a laptop and holds a key; five wrong passwords have locked the account.
const SEED = `
from dreamference.accounts.accounts_limiter import ACCOUNT_FAILURES, AccountsLimiter
from dreamference.accounts.accounts_unlocks import AccountsUnlocks
key = store.mint_key("ana", "script")
refresh = store.issue_refresh_token("ana", "ragon-web", "laptop")
unlocks = AccountsUnlocks(store)
limiter = AccountsLimiter(store.audit, unlocks=unlocks.count, lock_note=unlocks.note_lock)
for _ in range(ACCOUNT_FAILURES):
    limiter.password_failed("198.51.100.7", "ana")
`;

describe.skipIf(!python)("accounts page controls change the person's account", () => {
  let admin: PythonAdmin;
  let host: HTMLElement;
  let root: Root;
  beforeEach(async () => {
    admin = startPythonAdmin(python!);
    await admin.python(SEED);
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
    await act(async () => root.render(<AccountsPage node={node} session={session} transport={admin.transport}
      openJob={() => {}} initialSelectedUser="ana" />));
    await until(() => host.querySelector('[data-admin-control="accounts.person-keys"]'), "ana's details");
  }, 60_000);
  afterEach(async () => {
    await act(async () => root.unmount());
    document.body.innerHTML = "";
    await admin.stop();
  });

  const settled = () => until(() => !host.querySelector("dialog form"), "the change");

  it("unlocks a locked account", async () => {
    expect(await admin.python<number>('value = unlocks.locked_for("ana")')).toBeGreaterThan(0);
    await press(host, '[data-ask-id="node.user.unlock"][data-ask-row="ana"]');
    await confirm(host);
    await until(() => !host.querySelector('[data-ask-id="node.user.unlock"]'), "the unlocked state on the page");
    expect(admin.sent).toEqual([{ node: "A", action: "node.user.unlock", inputs: { name: "ana" } }]);
    expect(await admin.python('value = [unlocks.locked_for("ana"), unlocks.count("ana")]')).toEqual([0, 1]);
  }, 60_000);

  it("resets a person's password with a one-time hand-over link", async () => {
    await press(host, '[data-admin-control="accounts.person-reset-submit"]');
    await confirm(host);
    const link = await until(() => [...host.querySelectorAll("output")].map(item => item.textContent ?? "")
      .find(text => text.includes("/invite#token=")), "the hand-over link");
    await settled();
    expect(admin.sent).toEqual([{ node: "A", action: "node.user.reset", inputs: { name: "ana", handOver: true } }]);
    // The link's token is the one the node keeps a hash of, for ana, unused.
    const token = new URL(link, "http://node.invalid").searchParams.get("token")!;
    expect(await admin.python(`import hashlib
value = [list(row) for row in store.db.execute(
    "SELECT kind, hand_over, used, user_id = ? FROM invites WHERE token_hash = ?",
    (store.user_by_name("ana")["user_id"], hashlib.sha256(${JSON.stringify(token)}.encode()).hexdigest()))]`))
      .toEqual([["reset", 1, null, 1]]);
  }, 60_000);

  it("shows the link to hand over when the node cannot send it to the person's chat", async () => {
    await admin.python(`from dreamference.accounts.accounts_bindings import AccountsBindings
AccountsBindings(store).bind(store.user_by_name("ana"), "signal", "+100")`);
    await act(async () => root.unmount());
    root = createRoot(host);
    await act(async () => root.render(<AccountsPage node={node} session={session} transport={admin.transport}
      openJob={() => {}} initialSelectedUser="ana" />));
    await until(() => host.querySelector('[data-admin-control="accounts.person-reset-channel"]'), "ana's bound chat");
    const chat = host.querySelector<HTMLSelectElement>('[data-admin-control="accounts.person-reset-channel"]')!;
    await type(chat, chat.options[1].value);
    await press(host, '[data-admin-control="accounts.person-reset-submit"]');
    await confirm(host);
    const link = await until(() => [...host.querySelectorAll("output")].map(item => item.textContent ?? "")
      .find(text => text.includes("/invite#token=")), "the hand-over link");
    await settled();
    expect(link).toContain("/invite#token=");
    expect(host.textContent).toContain("Hand-over reset link");
    expect(host.textContent).toContain("nothing was sent");
  }, 60_000);

  it("ends one session of a person", async () => {
    const devices = 'value = [s["machine"] for s in store.sessions(store.user_by_name("ana")["user_id"])]';
    expect(await admin.python(devices)).toEqual(["laptop"]);
    const select = (name: string) => host.querySelector<HTMLSelectElement>(`[data-admin-control="accounts.person-stop-${name}"]`)!;
    await type(select("kind"), "session");
    const sid = select("target").options[1].value;
    await type(select("target"), sid);
    await press(host, '[data-admin-control="accounts.person-stop-submit"]');
    await confirm(host);
    await until(() => admin.sent.length && !host.querySelector('[data-admin-control="accounts.person-stop-submit"]'), "the session to leave the page");
    expect(admin.sent).toEqual([{ node: "A", action: "node.user.stop", inputs: { name: "ana", session: sid } }]);
    expect(await admin.python(devices)).toEqual([]);
  }, 60_000);

  it("revokes a person's key", async () => {
    const works = "value = store.verify_key(key) is not None";
    expect(await admin.python(works)).toBe(true);
    await press(host, '[data-admin-control="accounts.person-revoke-key.0"]');
    await confirm(host);
    await until(() => !host.querySelector('[data-admin-control="accounts.person-revoke-key.0"]'), "the key to leave the page");
    expect(admin.sent.map(request => [request.action, request.inputs.name, Object.keys(request.inputs)]))
      .toEqual([["node.user.stop", "ana", ["name", "key"]]]);
    expect(await admin.python(works)).toBe(false);
  }, 60_000);
});
