// @vitest-environment happy-dom
// The Copy button of a step to do by hand, on the page a browser on another device has (tracker #4021):
// plain HTTP, so there is no `navigator.clipboard`, only the old copy command.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { MoveBody } from "./MovePage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const lines = ["On n-one: ragon-admin node primary n-old", "On n-two: ragon-admin node primary n-old"];
const none = () => {};
let host: HTMLDivElement;
let root: Root;
let copied: string[];

/** The browser's old copy command: it takes the text of the field that is selected. */
const oldCopy = (works: boolean) => Object.defineProperty(document, "execCommand", {
  configurable: true,
  value: (command: string) => {
    if (command !== "copy" || !works) return false;
    copied.push([...document.querySelectorAll("textarea")].at(-1)?.value ?? "");
    return true;
  },
});
const clipboard = (value: unknown) => Object.defineProperty(navigator, "clipboard", { configurable: true, value });
const rows = () => [...host.querySelectorAll("li")].filter(row => row.querySelector("code"));
const press = (row: Element) => act(async () => row.querySelector("button")!.click());

beforeEach(async () => {
  copied = [];
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  await act(async () => root.render(<MoveBody state={{ phase: "manual", line: "By hand:", manual: lines, steps: [] }}
    primary="n-old" onPick={none} onStart={none} onBack={none} onProof={none} />));
});

afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  Reflect.deleteProperty(document, "execCommand");
  Reflect.deleteProperty(navigator, "clipboard");
});

it("copies the step over plain HTTP and says so beside that step only", async () => {
  clipboard(undefined);
  oldCopy(true);
  await press(rows()[1]);
  expect(copied).toEqual([lines[1]]);
  expect(rows()[1].querySelector("[role=status]")?.textContent).toBe("Copied");
  expect(rows()[0].querySelector("[role=status]")).toBeNull();
});

it("says that nothing was copied and selects the step", async () => {
  clipboard({ writeText: vi.fn(async () => { throw new Error("refused"); }) });
  oldCopy(false);
  await press(rows()[0]);
  expect(copied).toEqual([]);
  expect(rows()[0].querySelector("[role=alert]")?.textContent).toContain("Copy failed");
  expect(rows()[0].querySelector("[role=status]")).toBeNull();
  expect(getSelection()?.toString()).toBe(lines[0]);
});

it("uses the browser's clipboard where there is one", async () => {
  const writeText = vi.fn(async () => {});
  clipboard({ writeText });
  oldCopy(false);
  await press(rows()[0]);
  expect(writeText).toHaveBeenCalledExactlyOnceWith(lines[0]);
  expect(rows()[0].querySelector("[role=status]")?.textContent).toBe("Copied");
});
