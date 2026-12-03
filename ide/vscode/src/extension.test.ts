import { expect, test } from "vitest";
import { activate, deactivate } from "./extension";

test("the entry point activates and deactivates", () => {
  expect(() => activate()).not.toThrow();
  expect(() => deactivate()).not.toThrow();
});
