// Populated Admin views with French chosen in Settings while the browser prefers Italian: visible numbers,
// dates and row labels follow the chosen language (findings 1 and 3), the CSV keeps its machine format.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { afterAll, beforeAll, describe, expect, it, vi } from "vitest";
import { LANGUAGE_KEY, loadAdminLocale, resolveAdminLocale, setAdminLocale } from "../i18n";
import { AdminConnecting } from "./AdminShell";
import { InviteSummary, KeySummary } from "./pages/accounts/AccountsPage";
import { accountsText } from "./pages/accounts/english";
import { EnergyTables } from "./pages/energy/EnergyPage";
import { UsageTable } from "./pages/usage/UsagePage";
import { toCsv } from "./pages/usage/usage";

// A French table with the rows these views read: the test does not depend on how far the shipped
// catalogue has got.
vi.mock("../../i18n/fr.json", () => ({
  default: {
    "mode.admin": "Admin",
    "admin.keys.keysText.expiresKeyLabel": "expire le",
    "admin.keys.keysText.lastUseLabel": "dernière utilisation",
    "admin.keys.keysText.labelValue": "{label} {value}",
    "admin.accounts.accountsText.never": "Jamais",
    "admin.shell.en.connecting": "Connexion à Admin…",
    "admin.shell.en.connectFailed": "Admin n'a pas pu joindre le nœud principal.",
  },
}));

const NNBSP = " ";

// ICU names UTC differently by release ("UTC" on older ICU, "TU" on newer French data), so the
// expected label comes from Intl for the same locale and zone, not from a literal.
const utcLabel = new Intl.DateTimeFormat("fr", { timeZone: "UTC", timeZoneName: "short" })
  .formatToParts(0).find(part => part.type === "timeZoneName")?.value ?? "UTC";

beforeAll(async () => {
  vi.stubGlobal("navigator", { languages: ["it-IT", "en-US"], language: "it-IT" });
  const stored = new Map([[LANGUAGE_KEY, "fr"]]);
  vi.stubGlobal("localStorage", { getItem: (key: string) => stored.get(key) ?? null, setItem() {}, removeItem() {} });
  const locale = resolveAdminLocale();
  expect(locale).toBe("fr");
  await loadAdminLocale(locale);
  setAdminLocale(locale);
});
afterAll(() => {
  setAdminLocale("en");
  vi.unstubAllGlobals();
});

describe("Admin populated views in the chosen language, not the browser's", () => {
  it("writes Energy's readings with French numbers and dates, still in UTC", () => {
    const html = render(h(EnergyTables, { view: {
      current: { at: 1_765_000_000, watts: 1234.5, celsius: 41.25 },
      readings: [{ at: 1_765_000_000, watts: 1234.5, celsius: null }],
      perDay: [{ day: 1_764_979_200, wh: 29_628.75 }],
    } }));
    expect(html).toContain(`1${NNBSP}234,5`);
    expect(html).toContain("41,25");
    expect(html).toContain(`29${NNBSP}628,75`);
    // 2025-12-06 05:46:40 UTC, in French and in UTC whatever the host's zone.
    expect(html).toContain(`6 déc. 2025, 05:46:40 ${utcLabel}`);
    expect(html).toContain("<th scope=\"row\">6 déc. 2025</th>");
    expect(html).not.toContain("1,234.5");
    expect(html).not.toContain("2025-12-06");
  });

  it("writes Usage counts with French grouping and keeps the CSV in machine format", () => {
    const rows = [{ key: "sample-account", devices: 2, sessions: 1200, tokens: 1_234_567, keys: 3 }];
    const html = render(h(UsageTable, { rows }));
    expect(html).toContain(`1${NNBSP}234${NNBSP}567`);
    expect(html).toContain(`1${NNBSP}200`);
    expect(toCsv(rows, { key: "key", devices: "devices", sessions: "sessions", tokens: "tokens", keys: "keys" })).toContain("sample-account,2,1200,1234567,3");
  });

  it("labels the Accounts rows in French", () => {
    expect(accountsText.labelValue(accountsText.expiresLabel, "6 déc. 2025 UTC")).toBe("expire le 6 déc. 2025 UTC");
    expect(accountsText.labelValue(accountsText.lastUseLabel, "Jamais")).toBe("dernière utilisation Jamais");
  });

  it("renders a populated invite row and key rows in French", () => {
    const invite = render(h(InviteSummary, { inv: {
      id: "inv-1", role: "user", group: "eng", note: null, issuedBy: "root", expires: 1_765_000_000,
    } }));
    expect(invite).toContain("inv-1 · user · eng · expire le ");
    expect(invite).toContain("6 déc. 2025");
    expect(invite).toContain("UTC");
    expect(invite).not.toMatch(/expires|2025-12-06/);
    const used = render(h(KeySummary, { entry: { selector: "s1", username: "ana", name: "work", lastUse: 1_765_000_000 } }));
    expect(used).toContain("dernière utilisation ");
    expect(used).toContain("6 déc. 2025");
    expect(used).not.toContain("last use");
    const unused = render(h(KeySummary, { entry: { selector: "s2", username: "ana", name: "spare", lastUse: null } }));
    expect(unused).toContain("dernière utilisation Jamais");
  });

  it("shows the Admin connection screen in French, marked with the language", () => {
    const connecting = render(h(AdminConnecting, { failed: false, modes: null }));
    expect(connecting).toContain("lang=\"fr\"");
    expect(connecting).toContain("Connexion à Admin…");
    const failed = render(h(AdminConnecting, { failed: true, modes: null }));
    expect(failed).toContain("Admin n&#x27;a pas pu joindre le nœud principal.");
    expect(failed).not.toContain("could not connect");
  });
});
