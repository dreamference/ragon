// @vitest-environment happy-dom
// The one question about a primary (PrimaryDialog.tsx, primary.ts): what it shows, what it sends, and
// that nothing is sent before the user's yes.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import accountText from "../../../ragon-rs/tests/fixtures/account-text.json";
import { accountView, primaryLine, say, type AccountState } from "./account";
import { PrimaryDialog, UnlinkedDialog, type PrimaryCalls } from "./PrimaryDialog";
import { primaryStep, shortFingerprint, type PrimaryAnswer, type PrimaryKind, type PrimaryLook } from "./primary";

const certificate = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const print = "BA78-16BF-8F01-CFEA-4141";
const LOOK: PrimaryLook = { name: "studio", id: "node-2", certificate, accounts: true, passwordLogin: true, setup: false, current: { name: "office", id: "n1" }, error: null };
const TABLES = accountText as Record<string, Record<string, string>>;
const at = (over: Partial<AccountState> = {}, lang = "en"): AccountState => ({
  lang, text: TABLES[lang], reachable: true, accounts: true, setup: false, local: false, node: "office", primary: "office",
  signedIn: true, user: "ann", role: "user", apiKey: false, error: null, ...over,
});

describe("a cluster's fingerprint", () => {
  it("is the same ten bytes in the same form on every surface", () => {
    expect(shortFingerprint(certificate)).toBe(print);
    expect([null, undefined, "", "0f", `${certificate}0`, "g".repeat(64)].map(shortFingerprint)).toEqual([null, null, null, null, null, null]);
  });

  it("stands beside the primary's name, which stands alone while there is none", () => {
    expect(primaryLine(at({ fingerprint: print }))).toBe(`office · ${print}`);
    expect(primaryLine(at())).toBe("office");
    expect(primaryLine(at({ node: null, primary: null }))).toBeNull();
  });
});

it("knows what can be done about a primary", () => {
  const step = (over: Partial<PrimaryLook>, kind: PrimaryKind = "there") => primaryStep({ ...LOOK, ...over }, kind);
  expect(step({})).toBe("signIn");
  expect(step({ certificate: null })).toBe("noIdentity");
  expect(step({ current: null }, "first")).toBe("use");
  expect(step({ accounts: false })).toBe("use");
  expect(step({ current: null }, "changed")).toBe("signIn");
  expect(step({ passwordLogin: false })).toBe("terminal");
  expect(step({ setup: true })).toBe("setup");
  expect(step({ setup: true, current: null }, "changed")).toBe("use");
});

it("asks about the first primary before anything else, and can be put away", () => {
  const firstTrust = { name: "studio", id: "node-2", certificate };
  expect(accountView(at({ reachable: false, signedIn: false, user: null, firstTrust }))).toEqual({ kind: "firstTrust", ...firstTrust });
  expect(accountView(at({ firstTrust: null }))).toMatchObject({ kind: "signedIn" });
});

describe("the question", () => {
  let host: HTMLDivElement;
  let root: Root;
  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    host = document.body.appendChild(document.createElement("div"));
    root = createRoot(host);
  });
  afterEach(() => { act(() => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

  const ok: PrimaryAnswer = { ok: true, username: "ada", role: "user", unlinked: ["The Slack bridge"] };
  async function ask(kind: PrimaryKind, look: PrimaryLook | Error, more: Partial<PrimaryCalls> = {}, lang = "en", state: Partial<AccountState> = {}) {
    const calls = {
      look: vi.fn(async () => { if (look instanceof Error) throw look; return look; }),
      use: vi.fn(async () => ok), signIn: vi.fn(async () => ok), replacePassword: vi.fn(async () => ok), ...more,
    };
    const [onTaken, onDismiss] = [vi.fn(), vi.fn()];
    await act(async () => root.render(h(PrimaryDialog, { state: at(state, lang), choice: "studio", kind, calls, onTaken, onDismiss })));
    return { calls, onTaken, onDismiss };
  }
  const button = (name: string) => [...host.querySelectorAll("button")].find((each) => each.textContent === name);
  const press = (name: string) => act(async () => button(name)!.click());
  const fill = (name: string, value: string) => act(async () => {
    const input = host.querySelector<HTMLInputElement>(`input[name="${name}"]`)!;
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });

  it("shows a first primary's name and fingerprint, and uses it only on the yes", async () => {
    const { calls, onTaken } = await ask("first", { ...LOOK, current: null });
    expect(host.textContent).toContain("Use studio?");
    expect(host.textContent).toContain(print);
    expect(host.textContent).not.toContain("replaces your sign-in");
    expect(document.activeElement?.textContent).toBe("Not now");
    expect(calls.use).not.toHaveBeenCalled();
    await press("Continue");
    expect(calls.use).toHaveBeenCalledExactlyOnceWith({ choice: "studio", certificate, replace: "no" });
    expect(onTaken).toHaveBeenCalledWith({ name: "studio", unlinked: ["The Slack bridge"] });
  });

  it("says whose sign-in goes, then sends the form for exactly the fingerprint shown", async () => {
    const { calls, onTaken } = await ask("there", LOOK);
    expect(host.textContent).toContain("This replaces your sign-in at office.");
    await press("Sign in");
    expect(host.textContent).toContain(print);
    expect(calls.signIn).not.toHaveBeenCalled();
    await fill("username", "ada");
    await fill("password", "fixture-only");
    await press("Sign in");
    expect(calls.signIn).toHaveBeenCalledExactlyOnceWith({ choice: "studio", certificate, replace: "n1" }, "signIn", "ada", "fixture-only");
    expect(onTaken).toHaveBeenCalledWith({ name: "studio", unlinked: ["The Slack bridge"] });
  });

  it("keeps the form, and the old sign-in, after a wrong password, and can be put away from it", async () => {
    const { onTaken, onDismiss } = await ask("there", LOOK, { signIn: vi.fn(async () => ({ ok: false as const, code: -32001, message: "x" })) });
    await press("Sign in");
    await fill("username", "ada");
    await press("Sign in");
    expect(host.querySelector('[role="alert"]')!.textContent).toBe("Wrong username or password.");
    expect(onTaken).not.toHaveBeenCalled();
    await press("Not now");
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it("says that the identity changed, shows the new fingerprint and asks for a sign-in", async () => {
    const { calls } = await ask("changed", { ...LOOK, current: null });
    expect(host.textContent).toContain("This cluster's identity changed");
    expect(host.textContent).toContain(print);
    await press("Sign in again");
    expect(host.querySelector('input[name="password"]')).not.toBeNull();
    expect(calls.use).not.toHaveBeenCalled();
  });

  it("shows the new fingerprint of a primary that was set up anew, and makes its first account only at that computer", async () => {
    await ask("changed", { ...LOOK, setup: true });
    expect(host.textContent).toContain(print);
    expect(host.textContent).not.toContain("replaces your sign-in");
    expect([...host.querySelectorAll("button")].map((each) => each.textContent)).toEqual(["Not now"]);
    act(() => root.unmount());
    root = createRoot(host);
    const { calls } = await ask("changed", { ...LOOK, setup: true }, {}, "en", { local: true });
    expect(host.textContent).toContain(print);
    await press("Sign in again");
    await fill("username", "ada");
    await fill("password", "fixture-only");
    await fill("confirm", "fixture-only");
    await act(async () => { host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    expect(calls.signIn).toHaveBeenCalledExactlyOnceWith({ choice: "studio", certificate, replace: "n1" }, "create", "ada", "fixture-only");
  });

  it("asks for a new password in place of a one-time one, at that same primary", async () => {
    const { calls, onTaken } = await ask("there", LOOK, { signIn: vi.fn(async () => ({ ok: false as const, code: -32005, message: "x" })) });
    await press("Sign in");
    await fill("username", "ada");
    await fill("password", "one-time");
    const submit = () => act(async () => { host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); });
    await submit();
    await fill("password", "fixture-next");
    await fill("confirm", "fixture-next");
    await submit();
    expect(calls.replacePassword).toHaveBeenCalledExactlyOnceWith({ choice: "studio", certificate, replace: "n1" }, "ada", "one-time", "fixture-next");
    expect(onTaken).toHaveBeenCalledWith({ name: "studio", unlinked: ["The Slack bridge"] });
  });

  it("asks as the primary's answer says, not as the window guessed before it had read its account", async () => {
    await ask("first", LOOK);
    expect(host.querySelector("h2")!.textContent).toBe(say(TABLES.en, "SignInTitle", "studio"));
    act(() => root.unmount());
    root = createRoot(host);
    await ask("there", { ...LOOK, current: null, accounts: false });
    expect(host.querySelector("h2")!.textContent).toBe("Use studio?");
    expect(button("Continue")).toBeDefined();
  });

  it("says something when the primary could not be asked and gave no reason", async () => {
    await ask("there", { ...LOOK, certificate: null, error: "" });
    expect(host.querySelector('[role="alert"]')!.textContent).toBe(TABLES.en.AccountsUnreachable);
  });

  it("offers no yes when the primary proves no identity, takes no password here or cannot be asked", async () => {
    await ask("there", { ...LOOK, certificate: null });
    expect(host.textContent).toContain("did not prove who it is");
    expect([...host.querySelectorAll("button")].map((each) => each.textContent)).toEqual(["Not now"]);
    act(() => root.unmount());
    root = createRoot(host);
    await ask("there", { ...LOOK, passwordLogin: false });
    expect(host.textContent).toContain("ragon login --primary studio --device-auth");
    expect(button("Sign in")).toBeUndefined();
    act(() => root.unmount());
    root = createRoot(host);
    const { calls } = await ask("there", { ...LOOK, certificate: null, error: "studio does not answer." });
    expect(host.querySelector('[role="alert"]')!.textContent).toBe("studio does not answer.");
    await press("Try again");
    expect(calls.look).toHaveBeenCalledTimes(2);
  });

  it("keeps the question with the reason of a refusal", async () => {
    const { onTaken } = await ask("first", { ...LOOK, current: null }, { use: vi.fn(async () => ({ ok: false as const, code: null, message: "studio shows another identity now." })) });
    await press("Continue");
    expect(host.querySelector('[role="alert"]')!.textContent).toBe("studio shows another identity now.");
    expect(onTaken).not.toHaveBeenCalled();
  });

  it("is a labelled question in each of the launcher's languages", async () => {
    for (const lang of Object.keys(TABLES)) {
      await ask("there", LOOK, {}, lang);
      const dialog = host.querySelector('[role="alertdialog"][aria-modal="true"]')!;
      expect(dialog.querySelector(`#${dialog.getAttribute("aria-labelledby")}`)!.textContent).toBe(say(TABLES[lang], "SignInTitle", "studio"));
      expect(dialog.textContent).toContain(say(TABLES[lang], "ReplacesSignIn", "office"));
      expect(button(TABLES[lang].NotNowAction)).toBeDefined();
      act(() => root.unmount());
      root = createRoot(host);
    }
  });

  it("lists once what stopped with the old sign-in", async () => {
    const onDismiss = vi.fn();
    await act(async () => root.render(h(UnlinkedDialog, { text: TABLES.en, taken: { name: "studio", unlinked: ["The Slack bridge", "A shared folder"] }, onDismiss })));
    expect([...host.querySelectorAll("li")].map((each) => each.textContent)).toEqual(["The Slack bridge", "A shared folder"]);
    await press("Continue");
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });
});
