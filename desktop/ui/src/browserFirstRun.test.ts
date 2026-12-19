import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { BrowserFirstRunCard } from "./BrowserFirstRun.tsx";
import { describe, expect, it } from "vitest";
import { decodeFirstRun, firstRunToShow, parseFirstRun, withSeen } from "./browserFirstRun";

const note = (key: string, lines: unknown = ["Ragon found Google Chrome. Open chrome://inspect/#remote-debugging."]) =>
  JSON.stringify({ key, title: "Browser use: Ragon can work in Google Chrome", lines });

describe("the first-run note of browser use (BU28)", () => {
  it("parses the launcher note", () => {
    const parsed = parseFirstRun(note("chrome-linux"));
    expect(parsed?.key).toBe("chrome-linux");
    expect(parsed?.lines[0]).toContain("chrome://inspect/#remote-debugging");
  });

  it("refuses anything that is not the launcher's shape", () => {
    expect(parseFirstRun(null)).toBeNull();
    expect(parseFirstRun("not json")).toBeNull();
    expect(parseFirstRun(note("../x"))).toBeNull();
    expect(parseFirstRun(note("chrome-linux", []))).toBeNull();
    expect(parseFirstRun(note("chrome-linux", "text"))).toBeNull();
    expect(parseFirstRun(JSON.stringify({ key: "a", title: 3, lines: ["x"] }))).toBeNull();
  });

  it("refuses oversized or malformed fields without showing a partial notice", () => {
    expect(parseFirstRun(note("clean-linux", Array(9).fill("line")))).toBeNull();
    expect(parseFirstRun(note("clean-linux", ["x".repeat(601)]))).toBeNull();
    expect(parseFirstRun(note("clean-linux", ["first", 7]))).toBeNull();
    expect(parseFirstRun(JSON.stringify({ key: "a", title: "x".repeat(121), lines: ["first"] }))).toBeNull();
  });

  it("renders the macOS confinement disclosure as a line in the desktop card", () => {
    const sentence = "On macOS the browser runs without the sandbox confinement other platforms add.";
    const parsed = parseFirstRun(note("chrome-macos", ["Ragon found Google Chrome.", sentence]));
    expect(parsed).not.toBeNull();
    const card = createElement(BrowserFirstRunCard, { note: parsed!, onDismiss: () => {} });
    expect(renderToStaticMarkup(card)).toContain(`<li>${sentence}</li>`);
  });

  it("decodes the base64 answer of the desktop host, UTF-8 included", () => {
    const text = note("clean-macos", ["Ragon uses a clean browser — Safari cannot be attached."]);
    const base64 = btoa(String.fromCharCode(...new TextEncoder().encode(text)));
    expect(parseFirstRun(decodeFirstRun(base64))?.lines[0]).toContain("—");
    expect(decodeFirstRun("%%%")).toBeNull();
    expect(decodeFirstRun(null)).toBeNull();
  });

  it("shows once per browser and system", () => {
    const chrome = parseFirstRun(note("chrome-linux"));
    expect(firstRunToShow(chrome, [])?.key).toBe("chrome-linux");
    expect(firstRunToShow(chrome, ["chrome-linux"])).toBeNull();
    expect(firstRunToShow(chrome, ["brave-linux", "chrome-macos"])?.key).toBe("chrome-linux");
    expect(firstRunToShow(null, [])).toBeNull();
    expect(withSeen(["a", "b"], "a")).toEqual(["b", "a"]);
    expect(withSeen(Array.from({ length: 25 }, (_, index) => `k${index}`), "z")).toHaveLength(20);
  });
});

it("refuses oversized notice text and base64 before decoding the notice", () => {
  const valid = JSON.stringify({ key: "chrome-macos", title: "Browser use", lines: ["private line"] });
  const oversized = " ".repeat(64 * 1024) + valid;
  expect(parseFirstRun(oversized)).toBeNull();
  expect(decodeFirstRun(btoa(oversized))).toBeNull();
  expect(decodeFirstRun(btoa("x".repeat(64 * 1024 + 1)))).toBeNull();
  expect(decodeFirstRun(btoa("\xff"))).toBeNull();
});
