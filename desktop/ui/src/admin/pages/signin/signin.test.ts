import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { AdminPage } from "../../AdminShell";
import { submit } from "../../ActionForm";
import { connectAdmin } from "../../production";
import type { Session } from "../../transport";
import { SigninOnceDialog } from "./SigninPage";
import { AccountDetail } from "../accounts/AccountDetail";
import { parseProvider } from "./signin";
import { signinText } from "./english";
import {
  isWayBack, loadSignin, modeRequest, parseLinks, parsePreview, parseStatus, personRequest, requiredAvailable,
  secretRequest, stageRequest, parseRecheck, parseKey, parsePolicy, intervalRequest, recheckNowRequest, recheckOffRequest,
  rotateRequest, autoRequest,
} from "./signin";

const PRIMARY = "11111111-1111-4111-8111-111111111111";
const admin: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "root", role: "admin", apiKey: false };
const SSO = ["show", "preview", "links", "denied", "recheck.status", "password-policy"].map(name => `node.sso.${name}`).concat("node.signing-key.status");
const catalogue = Object.fromEntries([
  ["node.user.list", { risk: "read" }], ["node.user.unlock", { risk: "danger" }],
  ...SSO.map(id => [id, { risk: "read" }]),
  ...["mode", "set", "secret", "endpoints", "approve", "test", "temp-password", "approve-link", "clear-deny",
    "recheck.now", "recheck.interval", "recheck.confirm", "recheck.release", "recheck.on", "recheck.off"]
    .map(name => [`node.sso.${name}`, { risk: "danger" }]),
  ...["rotate", "rotate-and-retire", "auto"].map(name => [`node.signing-key.${name}`, { risk: "danger" }]),
]);
const blockedPreview = {
  mode: "optional", conditions: { testedRevision: true, adminPassword: false }, localOnlyLive: [], emptyPassword: ["bob"],
  belowPolicy: null, noPassword: [], companyOnly: [], uncheckedLinks: ["ana"], admins: [{ username: "root", policy: "ok" }],
  members: [{ name: "second", release: "0.9.10", canEnforce: false }],
  blockers: [{ code: "no-admin-password", text: "No local admin password meets the policy." }],
};
const readyPreview = { ...blockedPreview, conditions: { testedRevision: true, adminPassword: true }, blockers: [] };

describe("enterprise sign-in screens", () => {
  it("parses the status, the preview and the links, and drops what is malformed", () => {
    expect(parseStatus({ mode: "sideways" })).toBeUndefined();
    const status = parseStatus({ mode: "optional", revision: 3, active: { revision: 2, label: "Example", issuer: "https://idp.example.com/realms/a", clientId: "c" }, staged: null, lastTest: { ok: true, at: 1_700_000_000 } });
    expect(status?.active?.label).toBe("Example");
    expect(status?.lastTest).toEqual({ ok: true, at: 1_700_000_000 });
    const preview = parsePreview(blockedPreview);
    expect(preview?.belowPolicy).toBeNull();
    expect(preview?.admins).toEqual(["root"]);
    const links = parseLinks({ links: [{ username: "ana", role: "user", issuer: "i", subject: "ab…yz", checked: 5, checkResult: "yes", review: false, suspended: false, unchecked: true }, { username: "../x" }] });
    expect(links).toHaveLength(1);
    expect(parseLinks({})).toBeUndefined();
  });

  it("offers Required only while the preview has no blocker, and asks for the acknowledgement on the way back", () => {
    expect(requiredAvailable(parsePreview(blockedPreview))).toBe(false);
    expect(requiredAvailable(parsePreview(readyPreview))).toBe(true);
    expect(requiredAvailable(undefined)).toBe(false);
    expect(() => modeRequest(PRIMARY, "optional", "required", parsePreview(blockedPreview), false)).toThrow("blocked");
    expect(modeRequest(PRIMARY, "optional", "required", parsePreview(readyPreview), false).inputs).toEqual({ mode: "required" });
    expect(isWayBack("required", "optional")).toBe(true);
    expect(isWayBack("off", "optional")).toBe(false);
    expect(() => modeRequest(PRIMARY, "required", "optional", parsePreview(readyPreview), false)).toThrow("acknowledge");
    expect(modeRequest(PRIMARY, "required", "off", parsePreview(readyPreview), true).inputs).toEqual({ mode: "off", acknowledge: true });
    expect(() => modeRequest(PRIMARY, "off", "off", undefined, false)).toThrow("mode");
  });

  it("builds only checked requests", () => {
    expect(stageRequest(PRIMARY, { issuer: " https://idp.example.com/realms/a ", clientId: "", label: "Example" }).inputs)
      .toEqual({ label: "Example", issuer: "https://idp.example.com/realms/a" });
    expect(() => stageRequest(PRIMARY, {})).toThrow("empty");
    expect(() => stageRequest(PRIMARY, { label: "a\nb" })).toThrow();
    expect(() => secretRequest(PRIMARY, "")).toThrow("secret");
    expect(personRequest(PRIMARY, "node.sso.clear-deny", "ana", ["ana"]).inputs).toEqual({ name: "ana" });
    expect(() => personRequest(PRIMARY, "node.user.unlock", "eve", ["ana"])).toThrow("user");
  });

  it("parses the re-check, key and policy reports and builds only checked requests for them", () => {
    expect(parseRecheck({})).toBeUndefined();
    const found = parseRecheck({ hours: 4, off: "", last_round: { closed: 5, links: 3, yes: 1, no: 2, unknown: 0, ended: 0, held: 2 }, open_round: { links: 0, done: 0 }, next_round: 0, held: 2, lines: [{ level: "red", text: "x" }] });
    expect(found?.held).toBe(2);
    expect(found?.next).toBeNull();
    expect(parseKey({ current: { kid: "k1", since: 1 }, next: { kid: "k2", signs_at: 2 }, retiring: null, auto_days: null, auto_off_reason: "why" })?.next?.kid).toBe("k2");
    expect(parsePolicy({ active: false, empty: { count: 1, usernames: ["bob"] }, unchecked: 3 })?.empty.usernames).toEqual(["bob"]);
    expect(intervalRequest(PRIMARY, "6").inputs).toEqual({ hours: 6 });
    expect(() => intervalRequest(PRIMARY, "25")).toThrow("hours");
    expect(recheckNowRequest(PRIMARY, "", []).inputs).toEqual({});
    expect(() => recheckNowRequest(PRIMARY, "eve", ["ana"])).toThrow("user");
    expect(() => recheckOffRequest(PRIMARY, "  ")).toThrow("reason");
    expect(rotateRequest(PRIMARY, "node.signing-key.rotate", true).inputs).toEqual({ acknowledgeOldMembers: true });
    expect(autoRequest(PRIMARY, "90", "").inputs).toEqual({ days: "90" });
    expect(() => autoRequest(PRIMARY, "10", "")).toThrow("days");
    expect(() => autoRequest(PRIMARY, "off", "")).toThrow("reason");
    expect(autoRequest(PRIMARY, "OFF", "audit").inputs).toEqual({ days: "off", reason: "audit" });
  });

  it("loads the page through the registered reads, goes through the second step, and shows one-time values once", async () => {
    const seen: Array<Record<string, unknown>> = [];
    const transport = await connectAdmin(async message => {
      seen.push(message);
      if (message.type === "admin/nodes") return { status: 200, body: { primary: PRIMARY, nodes: [{ id: PRIMARY, name: "Primary", state: "online" }] } };
      if (message.type === "admin/catalogue") return { status: 200, body: { actions: catalogue } };
      if (message.type === "admin/pick") return { status: 200, body: { items: ["ana"] } };
      if (message.type === "admin/stepUp") return { status: 200, body: { token: "t" } };
      const fields: Record<string, unknown> = {
        "node.sso.show": { mode: "optional", revision: 1, active: null, staged: false, lastTest: null },
        "node.sso.preview": readyPreview, "node.sso.links": { links: [] }, "node.sso.denied": { records: [] },
      };
      if (message.action === "node.sso.mode" && !message.stepUp) return { status: 428, body: { stepUp: "required", risk: "danger" } };
      if (message.action === "node.sso.temp-password") {
        return { status: 200, body: { ok: true, result: { ok: true, summary: "Set", once: { password: "generated-once" } } } };
      }
      if (fields[String(message.action)]) return { status: 200, body: { ok: true, result: { ok: true, fields: fields[String(message.action)] } } };
      return { status: 200, body: { ok: true, result: { ok: true, summary: "Done" } } };
    }, true);
    const snapshot = await loadSignin(transport, PRIMARY);
    expect(snapshot?.status.mode).toBe("optional");
    expect(requiredAvailable(snapshot?.preview)).toBe(true);

    const request = modeRequest(PRIMARY, "optional", "required", snapshot?.preview, false);
    expect(await submit(transport, request)).toEqual({ stepUp: "required", risk: "danger" });
    expect(await submit(transport, request, "admin-pass")).toEqual({ summary: "Done" });
    const temp = await submit(transport, personRequest(PRIMARY, "node.sso.temp-password", "ana", ["ana"]), "admin-pass");
    expect("once" in temp ? temp.once : undefined).toEqual({ password: "generated-once" });

    const html = render(h(SigninOnceDialog, { values: { password: "generated-once" }, close: () => {} }));
    expect(html).toContain(signinText.tempPasswordOnce);

    const page = render(h(AdminPage, { area: "accounts", node: transport.nodes[0], session: admin, transport, openJob: () => {} }));
    expect(page).toContain(signinText.loading);
    const plain = render(h(AdminPage, { area: "accounts", node: transport.nodes[0], session: { ...admin, role: "user" }, transport, openJob: () => {} }));
    expect(plain).not.toContain(signinText.loading);
  });

  it("keeps the discovered endpoints, the callback and the secret flag of a revision", () => {
    const staged = parseProvider({
      revision: 3, label: "Co", issuer: "https://idp.example.com", clientId: "c", secretConfigured: true,
      callback: "https://box.local:3100/auth/enterprise/callback", approved: false,
      endpoints: { authorization: "https://idp.example.com/auth", token: "https://idp.example.com/token", userinfo: 7 },
    });
    expect(staged?.secretConfigured).toBe(true);
    expect(staged?.approved).toBe(false);
    expect(staged?.callback).toMatch(/\/auth\/enterprise\/callback$/);
    expect(staged?.endpoints).toEqual([{ name: "authorization", url: "https://idp.example.com/auth" }, { name: "token", url: "https://idp.example.com/token" }]);
    expect(parseProvider({ revision: 1 })?.endpoints).toBeNull();
    expect(parseProvider(null)).toBeNull();
  });

  it("shows the real sign-in methods and the stable local id in the account detail", () => {
    const account = { username: "ana", userId: "u-1234", hasPassword: false, role: "user", group: null, lastUse: null, lockedFor: 0, channels: [] } as never;
    const link = { username: "ana", role: "user", issuer: "https://idp", subject: "ab…yz", checked: null, checkResult: null, review: false, suspended: false, unchecked: false };
    const company = render(h(AccountDetail, { account, link, keys: [], canUnlock: false, busy: false, unlock: () => {} }));
    expect(company).toContain("u-1234");
    expect(company).not.toContain("<dd>password");
    const none = render(h(AccountDetail, { account, link: undefined, keys: [], canUnlock: false, busy: false, unlock: () => {} }));
    expect(none).not.toContain("<dd>password");
    const both = render(h(AccountDetail, { account: { ...(account as object), hasPassword: true } as never, link, keys: [], canUnlock: false, busy: false, unlock: () => {} }));
    expect(both).toContain("<dd>password, ");
  });
});
