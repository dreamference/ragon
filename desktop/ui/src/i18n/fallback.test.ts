import { describe, expect, it, vi } from "vitest";
import { dashboardText } from "../admin/pages/dashboard/dashboardText";
import { createAdminI18n, loadAdminLocale, msg, setAdminLocale } from "./index";
import { formatMessage } from "./format";

// A Japanese table that genuinely lacks the Dashboard's problem count and the mode name, but has one
// translated plural message: whatever the shipped catalogue holds, these rows are absent here.
vi.mock("../../i18n/ja.json", () => ({
  default: { "admin.sidecars.sidecarsText.count": "{count, plural, other {# 件}}" },
}));
// A Russian table with one translated plural message, so its own (Russian) categories apply.
vi.mock("../../i18n/ru.json", () => ({
  default: { "admin.dashboard.dashboardText.noProblems": "{count, plural, one {# узел} few {# узла} many {# узлов} other {# узла}} без проблем." },
}));

describe("a message keeps its own grammar on fallback (finding 4)", () => {
  it("chooses English plural forms for an English fallback in Japanese", async () => {
    await loadAdminLocale("ja");
    setAdminLocale("ja");
    try {
      // Japanese has only `other`: with its rules the English fallback would read "1 nodes".
      expect(dashboardText.noProblems(1)).toBe("No active problems across 1 node.");
      expect(dashboardText.noProblems(2)).toBe("No active problems across 2 nodes.");
      expect(msg("{count, plural, one {# row} other {# rows}} left", { count: 1 }, "ja")).toBe("1 row left");
      expect(createAdminI18n("ja").t("mode.admin")).toBe("Admin");
    } finally {
      setAdminLocale("en");
    }
  });

  it("uses the translation's own plural rules when the row exists", async () => {
    await loadAdminLocale("ru");
    expect(msg("No active problems across {count, plural, one {# node} other {# nodes}}.", { count: 3 }, "ru")).toBe("3 узла без проблем.");
    expect(msg("No active problems across {count, plural, one {# node} other {# nodes}}.", { count: 5 }, "ru")).toBe("5 узлов без проблем.");
    expect(msg("No active problems across {count, plural, one {# node} other {# nodes}}.", { count: 21 }, "ru")).toBe("21 узел без проблем.");
  });

  it("formats the numbers in the reader's locale while the grammar is the message's", () => {
    // German grouping for the number, English plural choice for the English text.
    expect(formatMessage("{count, plural, one {# node} other {# nodes}}", { count: 1234 }, "de", false, "x", "en")).toBe("1.234 nodes");
    expect(formatMessage("{count, plural, one {# node} other {# nodes}}", { count: 1 }, "ja", false, "x", "en")).toBe("1 node");
    // Without a grammar given, the reader's language decides (a translated message).
    expect(formatMessage("{count, plural, one {# node} other {# nodes}}", { count: 1 }, "ja", false)).toBe("1 nodes");
  });
});
