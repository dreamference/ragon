import { describe, expect, it } from "vitest";

import ACCOUNT_HTML from "../../../../ragon-rs/web/static/account.html?raw";

describe("account page tables", () => {
  it("has no header cell without a name", () => {
    // An empty header cell is a plain cell to a screen reader, but stays a `th` so it is drawn
    // like its neighbours: `.account-page td` rules a line under a `td`.
    expect(ACCOUNT_HTML).not.toMatch(/<th(?![^>]*\brole="cell")[^>]*>\s*<\/th>/);
    for (const head of ACCOUNT_HTML.match(/<thead>[\s\S]*?<\/thead>/g) ?? [""]) {
      expect(head).toMatch(/<th[\s>]/);
      expect(head).not.toMatch(/<td[\s>]/);
    }
  });
});
