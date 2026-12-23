import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { ADDRESS, REMOVED_ADDRESSES, takeOut } from "./addresses";

const marked = "https://github.com/markedjs/marked";
/** Every listed address as often as it is listed, one per line. */
const usual = Object.entries(REMOVED_ADDRESSES).flatMap(([address, times]) => Array<string>(times).fill(`f("${address}");`)).join("\n");
const empty = usual.replace(/"[^"]*"/g, '""');

test("a listed address is taken out as a whole", () => {
  expect(takeOut(usual)).toBe(empty);
  // As marked writes it: the sentence keeps its period.
  expect(takeOut(usual.replace(`"${marked}"`, `"report this to ${marked}."`))).toBe(empty.replace(/""(?=\);\nf\(""\);$)/, '"report this to ."'));
});

test("a longer address stays whole, so the bundle test still sees it", () => {
  const longer = [".git", ".git.", "/x", "-more", "?q=1", "#a", ":8", ".."].map((rest) => `"${marked}${rest}"`);
  for (const scheme of ["http", "https", "ws", "wss", "ftp", "HTTPS"]) {
    for (const address of Object.keys(REMOVED_ADDRESSES)) longer.push(`"${scheme}://unknown.example/?next=${address}"`);
  }
  for (const code of [...longer, '"http://unknown.example"']) expect(takeOut(`${usual}${code}`), code).toBe(`${empty}${code}`);
});

test("a listed address in a new place, joined to more text or gone stops the build", () => {
  for (const address of Object.keys(REMOVED_ADDRESSES)) {
    for (const code of [`"${address}"`, `"${address}" + "/x"`, `"${address}\\x2fx"`]) {
      expect(() => takeOut(`${usual}${code}`), code).toThrow(address);
    }
    expect(() => takeOut(usual.replace(`"${address}"`, '""')), address).toThrow(address);
  }
});

test("the bundle test reads addresses with the same pattern", () => {
  const source = readFileSync(new URL("../../../../ide/vscode/test/bundle.test.ts", import.meta.url), "utf8");
  expect(source).toContain(`const URL_PATTERN = ${ADDRESS};`);
});
