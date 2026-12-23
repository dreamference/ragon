import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { ADDRESS, REMOVED_ADDRESSES, takeOut } from "./addresses";

const marked = "https://github.com/markedjs/marked";

test("a listed address is taken out as a whole", () => {
  for (const address of REMOVED_ADDRESSES) {
    expect(takeOut(`a("${address}")`, address)).toBe('a("")');
    expect(takeOut(`see ${address} for more, ${address}`, address)).toBe("see  for more, ");
  }
  // As marked writes it: the sentence keeps its period.
  expect(takeOut(`\`report this to ${marked}.\``, marked)).toBe("`report this to .`");
});

test("a longer address stays whole, so the bundle test still sees it", () => {
  for (const code of [`"${marked}.git"`, `"${marked}.git."`, `"${marked}/x"`, `"${marked}-more"`, `"${marked}?q=1"`, `"${marked}#a"`, `"${marked}:8"`, `"${marked}.."`]) {
    expect(takeOut(code, marked), code).toBe(code);
  }
  expect(takeOut('"http://unknown.example"', "http://")).toBe('"http://unknown.example"');
  expect(takeOut('"http://.unknown"', "http://")).toBe('"http://.unknown"');
  for (const scheme of ["http", "https", "ws", "wss", "ftp", "HTTPS"]) {
    for (const address of REMOVED_ADDRESSES) {
      const code = `"${scheme}://unknown.example/?next=${address}"`;
      expect(takeOut(code, address), code).toBe(code);
    }
  }
});

test("the bundle test reads addresses with the same pattern", () => {
  const source = readFileSync(new URL("../../../../ide/vscode/test/bundle.test.ts", import.meta.url), "utf8");
  expect(source).toContain(`const URL_PATTERN = ${ADDRESS};`);
});
