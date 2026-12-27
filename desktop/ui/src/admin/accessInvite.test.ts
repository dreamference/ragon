// The script of the page behind an invite or reset link (tracker #3677): the token leaves the address before
// anything is asked, and every refusal is read in the page's language.
import { describe, expect, it } from "vitest";
import page from "../../../../ragon-rs/web/static/invite.html?raw";
import frenchTable from "../../../../ragon-rs/web/static/i18n/fr.json";
import script from "../../../../ragon-rs/web/static/invite.js?raw";

type Answer = [status: number, body: unknown];
type Fake = { textContent: string; value: string; hidden: boolean; className: string; disabled: boolean; on: Record<string, (event?: unknown) => void> };

const french = frenchTable as Record<string, string>;
const refusal = (code: string) => ({ error: { code, message: "fixture service words" } });
const settle = async () => { for (let i = 0; i < 10; i++) await new Promise(resolve => setTimeout(resolve, 0)); };

async function open(hash: string, answer: (url: string) => Answer) {
  const elements = new Map<string, Fake & Record<string, unknown>>();
  const events: string[] = [];
  const bodies: Record<string, unknown>[] = [];
  const byId = (id: string) => {
    if (!elements.has(id)) {
      const on: Fake["on"] = {};
      const hidden = new RegExp(`id="${id}"[^>]* hidden`).test(page);
      elements.set(id, { textContent: "", value: "", hidden, className: "", disabled: false, on, focus() {},
        addEventListener(type: string, listener: () => void) { on[type] = listener; } });
    }
    return elements.get(id)!;
  };
  byId("ragon-i18n").textContent = JSON.stringify(french);
  const location = { hash, pathname: "/invite" };
  const windowOn: Fake["on"] = {};
  const context = {
    window: { addEventListener(type: string, listener: () => void) { windowOn[type] = listener; } },
    document: { getElementById: byId },
    history: { replaceState(_state: unknown, _title: string, path: string) { events.push(`address ${path}`); location.hash = ""; } },
    location, JSON, Object, Promise,
    console: { warn() {} },
    fetch: async (url: string, init: { body: string }) => {
      events.push(url);
      bodies.push(JSON.parse(init.body));
      const [status, body] = answer(url);
      return { ok: status < 300, status, json: async () => body };
    },
  };
  const names = Object.keys(context) as (keyof typeof context)[];
  new Function(...names, script)(...names.map(name => context[name]));
  await settle();
  const submit = async (form: string) => { byId(form).on.submit({ preventDefault() {} }); await settle(); };
  return { byId, events, bodies, submit, location, windowOn };
}

describe("the page of an invite or reset link", () => {
  it("takes the token out of the address before it asks anything", async () => {
    const { events, bodies, byId } = await open("#token=abc_-9", () => [200, { kind: "invite" }]);
    expect(events).toEqual(["address /invite", "/api/auth/invite/open"]);
    expect(bodies).toEqual([{ secret: "abc_-9" }]);
    expect([byId("set").hidden, byId("name-row").hidden, byId("ask").hidden]).toEqual([false, false, true]);
  });

  it("asks a reset for no name and sends what was typed once", async () => {
    const { bodies, byId, submit } = await open("#token=t", url => url.endsWith("open") ? [200, { kind: "reset" }] : [200, { username: "ana", sign_in: true }]);
    expect(byId("name-row").hidden).toBe(true);
    byId("password").value = byId("repeat").value = "new-one";
    await submit("set-form");
    expect(bodies[1]).toEqual({ secret: "t", username: "", password: "new-one" });
    expect(byId("message").textContent).toBe(french["access.js.inviteDone"].replace("{name}", "ana"));
    expect([byId("set").hidden, byId("done").hidden, byId("sign-in-row").hidden]).toEqual([true, false, false]);
    expect(byId("password").value).toBe("");
  });

  it("sends a person whose account this page does not serve to their own device", async () => {
    const { byId, submit } = await open("#token=t", url => url.endsWith("open") ? [200, { kind: "invite" }] : [200, { username: "bea", sign_in: false }]);
    byId("password").value = byId("repeat").value = "p";
    await submit("set-form");
    expect(byId("message").textContent).toBe(french["access.js.inviteElsewhere"].replace("{name}", "bea"));
    expect(byId("sign-in-row").hidden).toBe(true);
  });

  it("sends nothing while the two passwords differ", async () => {
    const { events, byId, submit } = await open("#token=t", () => [200, { kind: "invite" }]);
    byId("password").value = "one";
    byId("repeat").value = "two";
    await submit("set-form");
    expect(events).toHaveLength(2);
    expect(byId("message").textContent).toBe(french["access.js.inviteMismatch"]);
  });

  it.each([
    [400, "invalid_invite", "access.js.inviteInvalid"], [429, "rate_limited", "access.js.inviteLimited"],
    [400, "bad_name", "access.js.inviteName"], [400, "name_taken", "access.js.nameTaken"],
    [400, "password_policy", "access.js.invitePassword"], [400, "password_refused", "access.js.invitePasswordBasic"], [400, "company", "access.js.inviteCompany"],
    [502, "server_error", "access.js.requestFailedPlain"],
  ])("says the refusal %s %s in the page's language", async (status, code, key) => {
    const { byId, submit } = await open("#token=t", url => url.endsWith("open") ? [200, { kind: "invite" }] : [status, refusal(code)]);
    byId("name").value = "bea";
    byId("password").value = byId("repeat").value = "p";
    await submit("set-form");
    expect(french[key], key).toBeTruthy();
    expect(byId("message").textContent).toBe(french[key].replace("{name}", "bea"));
    // Only a link that opens nothing any more takes the form away.
    expect(byId("set").hidden).toBe(code === "invalid_invite");
  });

  it("takes the short code when the address has no token", async () => {
    const { bodies, byId, submit } = await open("", () => [200, { kind: "invite" }]);
    expect([bodies.length, byId("ask").hidden, byId("set").hidden]).toEqual([0, false, true]);
    byId("code").value = "ABCD-2345";
    await submit("code-form");
    expect(bodies).toEqual([{ secret: "ABCD-2345" }]);
    expect(byId("set").hidden).toBe(false);
  });

  it("opens a second link that is pasted into the same tab", async () => {
    const { bodies, location, windowOn } = await open("#token=one", () => [400, refusal("invalid_invite")]);
    location.hash = "#token=two";
    windowOn.hashchange();
    await settle();
    expect(bodies).toEqual([{ secret: "one" }, { secret: "two" }]);
    expect(location.hash).toBe("");
  });
});
