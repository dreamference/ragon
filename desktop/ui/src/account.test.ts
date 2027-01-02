// The window's own account (account.ts, AccountGate.tsx): which face each state shows, the terminal
// flow's checks in its order, the refusals in the user's words, every word in every language the
// launcher ships (its string table, ragon-rs/tests/fixtures/account-text.json), and the faces as
// the test renderer draws them: a labelled modal dialog, the error announced at its field, no
// password in the markup. With RAGON_ACCOUNT_SHOTS=<dir> it also writes each face as a page with
// the window's stylesheet, for the screenshots of the report.
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import {
  accountConfirmed, accountKey, windowOwner, accountView, behindTheGate, checkForm, dismissible, gateShut, ENGLISH, isGate, refusalText, say, validUsername,
  type AccountState, type AccountView, type SignInAnswer,
} from "./account";
import { AccountChip, AccountGate, COMPANY_IDLE, endsThisLogin, pressCompany, pressSend, wrapFocus, type FormStatus, type Submit } from "./AccountGate";
import { webWindowOwner } from "./admin/transport";
import gateSource from "./AccountGate.tsx?raw";
import accountSource from "./account.ts?raw";
import tableText from "../../../ragon-rs/tests/fixtures/account-text.json?raw";
import design from "../../../ragon-rs/web/static/design.css?raw";
import fonts from "./fonts.css?raw";
import workspace from "./styles.css?raw";

const TABLES = JSON.parse(tableText) as Record<string, Record<string, string>>;
const LANGS = ["en", "pt", "es", "de", "fr"];

const state = (over: Partial<AccountState> = {}, lang = "en"): AccountState => ({
  lang, text: TABLES[lang], reachable: true, accounts: true, setup: false, local: true, node: "main-box", primary: "main-box", primaryId: "node-1",
  signedIn: false, user: null, role: null, apiKey: false, error: null, ...over,
});

describe("which face the window shows", () => {
  it("the first account, sign in, the account, or nothing", () => {
    expect(accountView(null)).toEqual({ kind: "none" });
    expect(accountView(state({ setup: true }))).toEqual({ kind: "createFirst" });
    expect(accountView(state({ setup: true, local: false }))).toEqual({ kind: "remoteSetup" });
    expect(accountView(state())).toEqual({ kind: "signIn" });
    expect(accountView(state({ signedIn: true, user: "ann", role: "admin" }))).toEqual({ kind: "signedIn", user: "ann", role: "admin" });
    // A sign-in kept from before shows while the node is away.
    expect(accountView(state({ reachable: false, accounts: false, signedIn: true, user: "ann", role: "user" }))).toMatchObject({ kind: "signedIn" });
    expect(accountView(state({ accounts: false }))).toEqual({ kind: "none" });
    expect(accountView(state({ apiKey: true }))).toEqual({ kind: "none" });
    expect(accountView(state({ reachable: false, accounts: false }))).toEqual({ kind: "none" });
    expect(accountView(state({ reachable: false, accounts: false, error: "The certificate of main-box has changed." }))).toEqual({
      kind: "unreachable", error: "The certificate of main-box has changed.",
    });
  });

  it("puts away only the notes, never the first account or the sign-in", () => {
    const faces: AccountView[] = [{ kind: "createFirst" }, { kind: "signIn" }, { kind: "remoteSetup" }, { kind: "unreachable", error: "x" }];
    expect(faces.map(isGate)).toEqual([true, true, true, true]);
    expect(faces.map(dismissible)).toEqual([false, false, true, true]);
    expect(isGate({ kind: "signedIn", user: "ann", role: null })).toBe(false);
    expect(isGate({ kind: "none" })).toBe(false);
  });
});

describe("the one rule of the account gate (#4314)", () => {
  it("is shut while nobody is signed in, and only a note opens by being put away", () => {
    const rows: [AccountState | null, boolean[]][] = [
      // In front; put away; in a pop-out.
      [state(), [true, true, true]],
      [state({ setup: true }), [true, true, true]],
      [state({ setup: true, local: false }), [true, false, false]],
      [state({ reachable: false, accounts: false, error: "x" }), [true, false, false]],
      [state({ signedIn: true, user: "ann" }), [false, false, false]],
      [state({ accounts: false }), [false, false, false]],
      [null, [false, false, false]],
    ];
    for (const [account, shut] of rows) expect([gateShut(account, false, false), gateShut(account, true, false), gateShut(account, false, true)]).toEqual(shut);
  });

  it("lets reading and stopping through, and nothing that carries words or starts work", () => {
    expect(["initialize", "thread/list", "thread/read", "config/read", "model/list", "thread/resume", "turn/interrupt"].filter((method) => !behindTheGate(method))).toEqual([]);
    expect(["thread/start", "turn/start", "turn/steer", "thread/queue/add", "review/start", "thread/shellCommand", "command/exec", "project/create", "config/value/write", "some/newMethod"].filter(behindTheGate)).toEqual([]);
  });

  it("lets no method through for its name's ending", () => {
    expect(["account/read", "mcpServer/resource/read", "some/new/read", "some/new/list", "thread/newThing/list", "/read", "/list"].filter(behindTheGate)).toEqual([]);
    const used = ["app/list", "collaborationMode/list", "config/read", "configRequirements/read", "hooks/list", "mcpServerStatus/list", "model/list", "permissionProfile/list",
      "plugin/list", "plugin/read", "project/list", "project/read", "skills/list", "thread/list", "thread/queue/list", "thread/read", "thread/turns/list"];
    expect(used.filter((method) => !behindTheGate(method))).toEqual([]);
  });

  it("takes a complete reading for confirmed with or without the ids an owner is compared by (#4314)", () => {
    const ann = state({ signedIn: true, user: "ann" });
    const unnamed = { primaryId: undefined, apiKeyId: undefined };
    const confirmed = [ann, state({ apiKey: true }), state({ accounts: false }), state({ setup: true })];
    expect(confirmed.map((each) => accountConfirmed({ ...each, ...unnamed }))).toEqual([true, true, true, true]);
    const owners = confirmed.map((each) => windowOwner({ ...each, ...unnamed }));
    expect(owners[2]).not.toBeNull();
    expect([owners[0], owners[1], owners[3]]).toEqual([null, null, null]);
    // Nobody signed in, a sign-in without its name, and what only a node that answers can say.
    const open = [null, state(), state({ signedIn: true }), state({ signedIn: true, user: " " }), { ...ann, reachable: false }, { ...ann, error: "busy" }, { ...ann, replaced: { name: "x", id: "x", certificate: "0f" } }];
    expect(open.map(accountConfirmed)).toEqual(open.map(() => false));
  });

  it("binds project changes to a confirmed bare model server (#4683)", () => {
    const bare = state({ accounts: false, primaryId: undefined, primary: "model.example", node: "model.example" });
    const owner = windowOwner(bare);
    expect(owner).not.toBeNull();
    expect(windowOwner({ ...bare, primary: null })).toBe(owner);
    expect(windowOwner({ ...bare, primary: "other.example" })).not.toBe(owner);
    expect(windowOwner({ ...bare, primaryId: "model.example" })).not.toBe(owner);
    expect([
      { ...bare, reachable: false },
      { ...bare, error: "refused" },
      { ...bare, replaced: { name: "model.example", id: "model", certificate: "0f" } },
      { ...bare, accounts: true },
      { ...bare, accounts: true, setup: true },
      { ...bare, signedIn: true, user: "member" },
      { ...bare, apiKey: true, apiKeyId: "key-id" },
      { ...bare, primary: " ", node: null },
    ].map(windowOwner)).toEqual(Array(8).fill(null));
  });

  it("names the account of the window, or says that it cannot be told", async () => {
    const ann = state({ signedIn: true, user: "ann" });
    expect(windowOwner(ann)).not.toBeNull();
    expect(windowOwner({ ...ann, reachable: false })).toBeNull();
    expect(windowOwner({ ...ann, primaryId: undefined })).toBeNull();
    expect(new Set([ann, { ...ann, user: "bob" }, { ...ann, primaryId: "node-2" }, state({ accounts: false }), state({ setup: true }), state({ apiKey: true, apiKeyId: "0a" }), state({ apiKey: true, apiKeyId: "0b" })].map(windowOwner)).size).toBe(7);
    // A browser keeps its sign-in itself: one that is kept and cannot be confirmed is nobody's.
    const kept: { token: string | null } = { token: null };
    vi.stubGlobal("localStorage", { getItem: () => kept.token });
    const session = { accounts: true, local: false, signedIn: true, reachable: true, apiKey: false, role: "user", user: "ann" };
    vi.stubGlobal("location", { origin: "null" });
    expect(await webWindowOwner(session)).toBeNull();
    vi.stubGlobal("location", { origin: "https://node.example" });
    expect(await webWindowOwner({ ...session, user: "" })).toBeNull();
    const [ann1, bob1] = await Promise.all([webWindowOwner(session), webWindowOwner({ ...session, user: "bob" })]);
    expect([ann1 === null, bob1 === null, ann1 === bob1]).toEqual([false, false, false]);
    expect([await webWindowOwner("refused"), await webWindowOwner(null)]).toEqual([null, null]);
    kept.token = "session-token";
    expect(await webWindowOwner(null)).toBeNull();
    kept.token = null;
    vi.stubGlobal("ragonDeviceSession", { check: async () => ({ token: "device-token", refused: false }) });
    expect(await webWindowOwner(null)).toBeNull();
    vi.stubGlobal("ragonDeviceSession", undefined);
    kept.token = "sk-ragon-1";
    const key1 = await webWindowOwner(null);
    kept.token = "sk-ragon-2";
    expect([key1 === null, (await webWindowOwner(null)) === key1]).toEqual([false, false]);
    vi.unstubAllGlobals();
    // Nobody signed in, a node that does not answer, a key without its mark, no node: none of them is an account.
    expect([state(), state({ reachable: false, accounts: false }), state({ apiKey: true }), state({ accounts: false, node: null, primary: null, primaryId: undefined })].map(windowOwner)).toEqual([null, null, null, null]);
    expect([null, state({ replaced: { name: "x", id: "x", certificate: "0f" } }), state({ signedIn: true })].map(windowOwner)).toEqual([null, null, null]);
  });
});

describe("the primary was replaced", () => {
  const replaced = { name: "main-box", id: "node-1", certificate: "0f".repeat(32) };
  const away = (lang = "en") => state({ reachable: false, accounts: false, error: "main-box was replaced.", replaced }, lang);

  it("asks before anything else, a kept sign-in included, and can be put away", () => {
    for (const over of [{}, { signedIn: true, user: "ann" }]) expect(accountView({ ...away(), ...over })).toEqual({ kind: "replaced", ...replaced });
    expect(isGate(accountView(away())) && dismissible(accountView(away()))).toBe(true);
    // An older launcher names no such field, and a connected node answers null.
    expect(accountView(state({ replaced: null }))).toEqual({ kind: "signIn" });
  });
});

describe("the words", () => {
  const USED = new Set(
    [accountSource, gateSource].flatMap((source) =>
      [...source.matchAll(/\b(?:say|field)\([^,]+, ([^,)]+)/g)].flatMap(([, key]) =>
        [...key.matchAll(/"(\w+)"/g)].map(([, literal]) => literal),
      ),
    ),
  );

  it("every word the window says is in every language the launcher ships", () => {
    expect(Object.keys(TABLES).sort()).toEqual([...LANGS].sort());
    expect(USED.size).toBeGreaterThanOrEqual(15);
    expect(USED).toContain("FieldNewPassword");
    for (const key of [...USED, ...Object.keys(ENGLISH)]) {
      for (const lang of LANGS) expect(TABLES[lang][key], `${lang} ${key}`).toBeTruthy();
    }
    for (const lang of LANGS.filter((code) => code !== "en")) {
      expect(TABLES[lang].SignInAction).not.toBe(TABLES.en.SignInAction);
      expect(TABLES[lang].CreateFirstTitle).not.toBe(TABLES.en.CreateFirstTitle);
    }
  });

  it("the English fallback is the launcher's English", () => {
    for (const [key, text] of Object.entries(ENGLISH)) expect(text, key).toBe(TABLES.en[key]);
  });

  it("fills the placeholders and falls back to English", () => {
    expect(say(TABLES.de, "CreateFirstTitle", "main-box")).toContain("main-box");
    expect(say(TABLES.fr, "SignedInAs", "ann", "admin")).toContain("ann");
    expect(say({}, "SignInTitle", "box")).toBe("Sign in to box");
    expect(say({}, "NoSuchKey")).toBe("NoSuchKey");
  });

  it("says a refusal by its code, any other in the server's words", () => {
    expect(refusalText(TABLES.de, { code: -32001, message: "Wrong username or password." })).toBe(TABLES.de.WrongCredentials);
    expect(refusalText(TABLES.pt, { code: -32002, message: "That username is taken." })).toBe(TABLES.pt.NameTaken);
    expect(refusalText(TABLES.es, { code: -32003, message: "main-box answered 503." })).toBe(`${TABLES.es.AccountsUnreachable} main-box answered 503.`);
    expect(refusalText(TABLES.de, { code: -32004, message: "Your password must be changed first: sign in on the node's web page or ask its admin." })).toBe("Your password must be changed first: sign in on the node's web page or ask its admin.");
    expect(refusalText(TABLES.en, { code: null, message: "the agent's server is not running" })).toBe("the agent's server is not running");
  });
});

describe("a paused sign-in (#1193)", () => {
  const paused = (seconds: number) => ({ ok: false as const, code: -32006, message: say(TABLES.en, "SignInPaused", `${seconds} s`) });

  it("says the server's own time in the user's language", () => {
    for (const lang of ["en", "pt", "es", "de", "fr"] as const) {
      expect(refusalText(TABLES[lang], paused(4))).toBe(TABLES[lang].SignInPaused.replace("{0}", "4 s"));
      expect(refusalText(TABLES[lang], paused(900))).toBe(TABLES[lang].SignInPaused.replace("{0}", "15 min"));
    }
    // Never a shorter time than the server's.
    expect(refusalText(TABLES.en, paused(121))).toContain("paused for 3 min.");
  });

  it("makes up no time when the server's words hold none", () => {
    expect(refusalText(TABLES.de, { code: -32006, message: "Sign-in is paused." })).toBe("Sign-in is paused.");
  });

  it("does not say that the password was wrong, and returns from the change of a one-time password as a wrong one does", async () => {
    const answer = await pressSend(
      TABLES.en, { mode: "signIn", error: null, field: null, askEmpty: false, busy: false, changePassword: true },
      { username: "ann", password: "fixture-new", confirm: "fixture-new" }, false, vi.fn<Submit>(), async () => paused(8), "fixture-temporary",
    );
    expect(answer.status.error).toContain("paused for 8 s.");
    expect(answer.status.error).not.toContain(TABLES.en.WrongCredentials);
    expect(answer.status.changePassword).toBeUndefined();
    expect(answer).toMatchObject({ clear: true, done: false });
  });
});

describe("the form's checks, in the terminal's order", () => {
  it("the name, then the passwords twice, then the empty password", () => {
    expect(validUsername("ann.b_c-1")).toBe(true);
    expect(["", "a".repeat(33), "ann b", "änn", "ann@box"].map(validUsername)).toEqual([false, false, false, false, false]);
    expect(validUsername("a".repeat(32))).toBe(true);
    expect(checkForm("create", { username: "bad name", password: "a", confirm: "b" })).toEqual({ kind: "error", key: "BadName", field: "username" });
    expect(checkForm("create", { username: "ann", password: "a", confirm: "b" })).toEqual({ kind: "error", key: "PasswordMismatch", field: "password" });
    expect(checkForm("create", { username: "ann", password: "", confirm: "" })).toEqual({ kind: "askEmpty", username: "ann" });
    expect(checkForm("create", { username: " ann ", password: "pw", confirm: "pw" })).toEqual({ kind: "send", username: "ann" });
    // Signing in has no second field and asks nothing of an empty password.
    expect(checkForm("signIn", { username: "ann", password: "", confirm: "other" })).toEqual({ kind: "send", username: "ann" });
    expect(checkForm("signIn", { username: "", password: "pw", confirm: "" })).toMatchObject({ kind: "error", key: "BadName" });
  });
});

describe("the keyboard in the dialog", () => {
  it("Tab and Shift+Tab stay inside it", () => {
    const items = ["username", "password", "send", "switch"];
    expect(wrapFocus(items, "switch", false)).toBe("username");
    expect(wrapFocus(items, "username", true)).toBe("switch");
    expect(wrapFocus(items, "password", false)).toBeNull();
    expect(wrapFocus(items, "password", true)).toBeNull();
    // The focus is on the page behind (the window's own controls): back into the dialog.
    expect(wrapFocus(items, "sidebar", false)).toBe("username");
    expect(wrapFocus(items, "sidebar", true)).toBe("switch");
    expect(wrapFocus([], "sidebar", false)).toBeNull();
  });
});

describe("pressing the dialog's button", () => {
  const fresh = (mode: FormStatus["mode"]): FormStatus => ({ mode, error: null, field: null, askEmpty: false, busy: true });
  const ok: SignInAnswer = { ok: true, username: "ann", role: "admin", mustChangePassword: false };

  it("stops at a check before anything is sent", async () => {
    const submit = vi.fn<Submit>();
    const bad = await pressSend(TABLES.de, fresh("create"), { username: "ann!", password: "pw", confirm: "pw" }, false, submit);
    expect(bad).toEqual({ status: { mode: "create", error: TABLES.de.BadName, field: "username", askEmpty: false, busy: false }, clear: false, done: false });
    const mismatch = await pressSend(TABLES.fr, fresh("create"), { username: "ann", password: "pw", confirm: "pW" }, false, submit);
    expect(mismatch.status).toMatchObject({ error: TABLES.fr.PasswordMismatch, field: "password" });
    expect(submit).not.toHaveBeenCalled();
  });

  it("asks once about an empty password, then sends it", async () => {
    const submit = vi.fn<Submit>(async () => ok);
    const asked = await pressSend(TABLES.en, fresh("create"), { username: "ann", password: "", confirm: "" }, false, submit);
    expect(asked.status.askEmpty).toBe(true);
    expect(submit).not.toHaveBeenCalled();
    const sent = await pressSend(TABLES.en, asked.status, { username: "ann", password: "", confirm: "" }, true, submit);
    expect(submit).toHaveBeenCalledWith("create", "ann", "");
    expect(sent).toMatchObject({ clear: true, done: true, status: { askEmpty: false, error: null } });
  });

  it("sends the first account, the trimmed name and the password once", async () => {
    const submit = vi.fn<Submit>(async () => ok);
    const done = await pressSend(TABLES.en, fresh("create"), { username: " ann ", password: "s3cret-pw", confirm: "s3cret-pw" }, false, submit);
    expect(submit.mock.calls).toEqual([["create", "ann", "s3cret-pw"]]);
    expect(done).toEqual({ status: { mode: "create", error: null, field: null, askEmpty: false, busy: false }, clear: true, done: true });
  });

  it("opens the new-password step when the node requires replacement", async () => {
    const required: SignInAnswer = { ok: false, code: -32005, message: "Choose a new password to sign in." };
    const submit = vi.fn<Submit>().mockResolvedValue(required);
    const replace = vi.fn<NonNullable<Parameters<typeof pressSend>[5]>>().mockResolvedValue(ok);
    const initial = await pressSend(
      TABLES.en, fresh("signIn"), { username: "ann", password: "fixture-temporary", confirm: "" }, false, submit, replace,
    );
    expect(initial).toMatchObject({
      status: { changePassword: true, error: null, field: "password" }, clear: true, done: false,
    });
    expect(replace).not.toHaveBeenCalled();
    const form = gate(state(), initial.status);
    expect(form).toContain("New password");
    expect(form).toContain('id="account-confirm"');
    expect(form).not.toContain("fixture-temporary");
    const next = await pressSend(
      TABLES.en, initial.status, { username: "ann", password: "fixture-new", confirm: "fixture-new" },
      false, submit, replace, "fixture-temporary",
    );
    expect(replace).toHaveBeenCalledExactlyOnceWith("ann", "fixture-temporary", "fixture-new");
    expect(submit).toHaveBeenCalledTimes(1);
    expect(next).toMatchObject({ clear: true, done: true });
  });

  it("shows a refusal when the host does not support replacement", async () => {
    const message = "Choose a new password to sign in.";
    const refused = await pressSend(
      TABLES.de, fresh("signIn"), { username: "ann", password: "fixture-temporary", confirm: "" }, false,
      async () => ({ ok: false, code: -32005, message }),
    );
    expect(refused.status.changePassword).toBeUndefined();
    expect(refused).toMatchObject({ status: { error: TABLES.de.PasswordChangeRequired }, clear: true, done: false });
    expect(refused.status.error).not.toBe(message);
  });

  it.each([
    { code: -32004, message: "The replacement is too short.", error: "The replacement is too short." },
    { code: -32003, message: "Network down.", error: `${TABLES.en.AccountsUnreachable} Network down.` },
  ])("keeps the replacement form open after refusal $code", async ({ code, message, error }) => {
    const submit = vi.fn<Submit>();
    const replace = vi.fn<NonNullable<Parameters<typeof pressSend>[5]>>()
      .mockResolvedValueOnce({ ok: false, code, message })
      .mockResolvedValueOnce(ok);
    const previous: FormStatus = { ...fresh("signIn"), changePassword: true };
    const refused = await pressSend(
      TABLES.en, previous, { username: "ann", password: "", confirm: "" }, true, submit, replace, "fixture-temporary",
    );
    expect(refused).toMatchObject({
      status: { changePassword: true, error, field: "password", askEmpty: false, busy: false }, clear: true, done: false,
    });
    const retry = await pressSend(
      TABLES.en, refused.status, { username: "ann", password: "fixture-new", confirm: "fixture-new" },
      false, submit, replace, "fixture-temporary",
    );
    expect(replace.mock.calls).toEqual([["ann", "fixture-temporary", ""], ["ann", "fixture-temporary", "fixture-new"]]);
    expect(submit).not.toHaveBeenCalled();
    expect(retry).toMatchObject({ clear: true, done: true });
    expect(retry.status.changePassword).toBeUndefined();
  });

  it("returns to sign-in if the one-time password is refused", async () => {
    const refused = await pressSend(
      TABLES.en, { ...fresh("signIn"), changePassword: true },
      { username: "ann", password: "fixture-new", confirm: "fixture-new" }, false, vi.fn<Submit>(),
      async () => ({ ok: false, code: -32001, message: "Invalid credentials." }), "fixture-expired",
    );
    expect(refused.status.changePassword).toBeUndefined();
    expect(refused).toMatchObject({ status: { error: TABLES.en.WrongCredentials }, clear: true, done: false });
  });

  it("empties the passwords after a refusal and points at the field", async () => {
    const wrong = await pressSend(TABLES.es, fresh("signIn"), { username: "ann", password: "nope", confirm: "" }, false, async () => ({ ok: false, code: -32001, message: "Wrong username or password." }));
    expect(wrong).toEqual({ status: { mode: "signIn", error: TABLES.es.WrongCredentials, field: "password", askEmpty: false, busy: false }, clear: true, done: false });
    const taken = await pressSend(TABLES.en, fresh("create"), { username: "ann", password: "pw", confirm: "pw" }, false, async () => ({ ok: false, code: -32002, message: "That username is taken." }));
    expect(taken.status).toMatchObject({ error: "That username is taken.", field: "username" });
    expect(taken.clear).toBe(true);
    const down = await pressSend(TABLES.en, fresh("signIn"), { username: "ann", password: "pw", confirm: "" }, false, async () => { throw new Error("the agent's server is not running"); });
    expect(down.status.error).toBe("the agent's server is not running");
    expect(JSON.stringify([wrong, taken, down])).not.toMatch(/nope|"pw"/);
  });
});

const noop = () => {};
const gate = (s: AccountState, initial?: Partial<FormStatus>) =>
  renderToStaticMarkup(createElement(AccountGate, { state: s, view: accountView(s), submit: async (): Promise<SignInAnswer> => ({ ok: false, code: null, message: "" }), onSignedIn: noop, onRetry: noop, onDismiss: noop, initial }));
const chip = (s: AccountState) => {
  const view = accountView(s);
  if (view.kind !== "signedIn") throw new Error("not signed in");
  return renderToStaticMarkup(createElement(AccountChip, { state: s, view, onSignOut: noop }));
};

describe("the faces as drawn", () => {
  it("the first account: a labelled dialog with the name and the password twice", () => {
    const html = gate(state({ setup: true }, "de"));
    expect(html).toContain('role="dialog"');
    expect(html).toContain('aria-modal="true"');
    expect(html).toContain('aria-labelledby="account-title"');
    expect(html).toContain(`<h2 id="account-title">${say(TABLES.de, "CreateFirstTitle", "main-box")}</h2>`);
    expect(html).toContain(TABLES.de.FieldUsername);
    expect(html).toContain(TABLES.de.FieldConfirmPassword);
    expect(html.match(/type="password"/g)).toHaveLength(2);
    expect(html.match(/autoComplete="new-password"|autocomplete="new-password"/g)).toHaveLength(2);
    expect(html).toContain(TABLES.de.CreateAction);
    expect(html).not.toContain(TABLES.de.NotNowAction);
    expect(html).not.toContain(TABLES.de.SignInInstead);
  });

  it("sign in: one password, the current one, and the way to a new account", () => {
    const html = gate(state({}, "fr"));
    expect(html).toContain(say(TABLES.fr, "SignInTitle", "main-box"));
    expect(html.match(/type="password"/g)).toHaveLength(1);
    expect(html).toMatch(/autocomplete="current-password"/i);
    expect(html).toContain(TABLES.fr.CreateInstead);
    expect(html).not.toContain(TABLES.fr.NotNowAction);
  });

  it("an error is announced at its field and no password is ever in the markup", () => {
    const html = gate(state({}, "en"), { error: TABLES.en.WrongCredentials, field: "password" });
    expect(html).toContain(`<p id="account-error" class="account-error" role="alert">${TABLES.en.WrongCredentials}</p>`);
    expect(html).toMatch(/id="account-password"[^>]*aria-invalid="true"[^>]*aria-describedby="account-error"/);
    expect(html).not.toMatch(/id="account-username"[^>]*aria-invalid/);
    for (const input of html.match(/<input[^>]*>/g) ?? []) expect(input).toContain('value=""');
  });

  it("the empty-password question and the notes", () => {
    expect(gate(state({ setup: true }), { mode: "create", askEmpty: true })).toContain(`<p id="account-ask">${TABLES.en.EmptyPasswordAsk}</p>`);
    const remote = gate(state({ setup: true, local: false }, "pt"));
    expect(remote).toContain(say(TABLES.pt, "FirstAccountElsewhere", "main-box").replace(/</g, "&lt;").replace(/>/g, "&gt;"));
    expect(remote).toContain(TABLES.pt.NotNowAction);
    expect(remote).not.toContain("<input");
    const away = gate(state({ reachable: false, accounts: false, error: "The certificate of main-box has changed." }));
    expect(away).toContain('role="alert"');
    expect(away).toContain(TABLES.en.RetryAction);
  });

  it("signed in: the account's name and Sign out", () => {
    const html = chip(state({ signedIn: true, user: "ann", role: "admin" }, "es"));
    expect(html).toContain(say(TABLES.es, "SignedInAs", "ann", "admin"));
    expect(html).toContain(`>${TABLES.es.SignOutAction}</button>`);
    expect(html).toContain(`aria-label="${TABLES.es.AccountLabel}"`);
  });

  // The window has no Node types: the shots' writer takes Node's fs at run time, by name.
  const shots = import.meta.env.RAGON_ACCOUNT_SHOTS as string | undefined;
  it.skipIf(!shots)("writes each face as a page for the screenshots", async () => {
    const dir = shots as string;
    const fsName = "node:fs";
    const fs = (await import(/* @vite-ignore */ fsName)) as {
      mkdirSync(dir: string, options: { recursive: boolean }): void;
      writeFileSync(file: string, text: string): void;
      readdirSync(dir: string): string[];
    };
    fs.mkdirSync(dir, { recursive: true });
    const page = (body: string) => `<!doctype html><html><head><meta charset="utf-8"><style>${design}${fonts}${workspace}</style></head><body><div id="root">${body}</div></body></html>`;
    const header = (inner: string) => `<header class="topbar" style="display:flex;gap:8px;padding:10px 14px;justify-content:flex-end">${inner}</header>`;
    const faces: Record<string, string> = {
      "1-create-first": gate(state({ setup: true })),
      "1-create-first-de": gate(state({ setup: true }, "de")),
      "2-sign-in": gate(state()),
      "2-sign-in-error": gate(state(), { error: TABLES.en.WrongCredentials, field: "password" }),
      "2-sign-in-paused": gate(state(), { error: refusalText(TABLES.en, { code: -32006, message: say(TABLES.en, "SignInPaused", "900 s") }), field: "password" }),
      "2-sign-in-paused-de": gate(state({}, "de"), { error: refusalText(TABLES.de, { code: -32006, message: say(TABLES.en, "SignInPaused", "8 s") }), field: "password" }),
      "3-signed-in": header(chip(state({ signedIn: true, user: "ann", role: "admin" }))),
    };
    for (const [name, body] of Object.entries(faces)) fs.writeFileSync(`${dir}/${name}.html`, page(body));
    expect(fs.readdirSync(dir).filter((file) => file.endsWith(".html"))).toHaveLength(7);
  });
});

describe("company-account sign-in", () => {
  const signedOut = state({ reachable: true, accounts: true });
  const noop = async () => ({ ok: true });

  it("shows the code the main process returns, and the reason when it cannot start", async () => {
    const ok = await pressCompany({}, { start: async () => ({ ok: true, loginId: "L1", userCode: "ABCD-EFGH", timeoutMs: 900_000 }), cancel: noop });
    expect(ok).toEqual({ status: { code: "ABCD-EFGH", error: null, busy: false, loginId: "L1" }, timeoutMs: 900_000 });
    const refused = await pressCompany({}, { start: async () => ({ ok: false, message: "no provider" }), cancel: noop });
    expect(refused.status).toEqual({ code: null, error: "no provider", busy: false });
    const thrown = await pressCompany({}, { start: async () => { throw new Error("gone"); }, cancel: noop });
    expect(thrown.status.error).toBe("gone");
  });

  it.each(["en", "de", "es", "fr", "pt"] as const)("localizes device-login failure reasons in %s", async (lang) => {
    const { text } = state({}, lang);
    for (const messageKey of ["CompanyInvalidReply", "CompanyTimedOut", "CompanyDenied"] as const) {
      expect(text[messageKey]).toBeTruthy();
      const answer = await pressCompany(text, { start: async () => ({ ok: false, messageKey }), cancel: noop });
      expect(answer.status.error).toBe(text[messageKey]);
    }
  });

  it("only the completion of the login now waiting ends the wait, not a cancelled earlier one's", () => {
    const waiting = { code: "ABCD-EFGH", error: null, busy: false, loginId: "L2" };
    expect(endsThisLogin(waiting, { seq: 1, success: false, loginId: "L1" })).toBe(false);
    expect(endsThisLogin(waiting, { seq: 2, success: false, loginId: null })).toBe(false);
    expect(endsThisLogin(waiting, { seq: 3, success: true, loginId: "L2" })).toBe(true);
    expect(endsThisLogin(COMPANY_IDLE, { seq: 4, success: false, loginId: "L1" })).toBe(false);
  });

  it("offers the button only when the node says company sign-in can start", () => {
    const view = { kind: "signIn" } as const;
    const draw = (state: AccountState) => renderToStaticMarkup(createElement(AccountGate, { state, view, submit: vi.fn() as unknown as Submit, onSignedIn() {}, onRetry() {}, onDismiss() {}, company: { start: vi.fn(), cancel: vi.fn() } }));
    expect(draw(signedOut)).not.toContain("Sign in with company account");
    expect(draw({ ...signedOut, company: true })).toContain("Sign in with company account");
    expect(draw(state({ reachable: true, accounts: true, company: true }, "de"))).toContain("Mit dem Firmenkonto anmelden");
  });

  it("asks the person to enter the company code in their browser (bug #6961)", () => {
    for (const text of [{}, TABLES.en]) {
      const account = state({ company: true, text });
      const html = renderToStaticMarkup(createElement(AccountGate, {
        state: account, view: { kind: "signIn" }, submit: vi.fn() as unknown as Submit,
        onSignedIn() {}, onRetry() {}, onDismiss() {}, company: { start: vi.fn(), cancel: vi.fn() },
        initialCompany: { ...COMPANY_IDLE, code: "ABCD-EFGH" },
      }));
      expect(html).toContain("Enter this code on the page that opened in your browser: ABCD-EFGH");
    }
  });

  it("while waiting it shows the code, the wait and Cancel, in the user's language", () => {
    const fr = state({ reachable: true, accounts: true, company: true }, "fr");
    const html = renderToStaticMarkup(createElement(AccountGate, { state: fr, view: { kind: "signIn" }, submit: vi.fn() as unknown as Submit, onSignedIn() {}, onRetry() {}, onDismiss() {}, company: { start: vi.fn(), cancel: vi.fn() }, initialCompany: { ...COMPANY_IDLE, code: "ABCD-EFGH" } }));
    expect(html).toContain("ABCD-EFGH");
    expect(html).toContain("Annuler");
    expect(html).not.toContain("Se connecter avec le compte d'entreprise");
  });
});

describe("accountKey (#3795)", () => {
  const known: AccountState = {
    lang: "en", text: {}, reachable: true, accounts: true, setup: false, local: true, node: "node-1", primary: "node-1", primaryId: "id-1",
    signedIn: true, user: "ann", role: "user", apiKey: false, error: null,
  };
  const out: AccountState = { ...known, signedIn: false, user: null, role: null };

  it.each([["with ids", true], ["from an older launcher that names none", false]])("tells accounts, nodes and a window without an account apart, %s", (_how, ids) => {
    const keys = [known, { ...known, user: "bob" }, { ...known, primary: "node-2", primaryId: "id-2" }, { ...out, accounts: false }, { ...out, apiKey: true, apiKeyId: "0a" }, { ...out, apiKey: true, apiKeyId: "0b" }, out]
      .map((state) => accountKey(ids ? state : { ...state, primaryId: undefined }));
    expect(new Set(keys).size).toBe(7);
    expect(keys[6]).toBe("");
    expect(keys).not.toContain(null);
  });

  it("does not guess from a node that does not answer, was replaced, or names nobody", () => {
    expect([null, { ...known, reachable: false }, { ...known, error: "busy" }, { ...known, replaced: { name: "node-1", id: "id-1", certificate: "x" } }, { ...known, user: null }].map(accountKey))
      .toEqual([null, null, null, null, null]);
  });
});
