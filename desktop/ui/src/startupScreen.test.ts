// The waiting view before the model server answers is the page's main landmark.
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { StartupScreen } from "./App";

describe("startup screen", () => {
  it("is the main landmark", () => {
    const html = render(h(StartupScreen, { modes: null, state: "starting", stderr: [], protocolErrors: [], notices: [], onRetry() {} }));
    expect(html).toMatch(/^<main class="startup">[\s\S]*<h1>[\s\S]*<\/main>$/);
  });
});
