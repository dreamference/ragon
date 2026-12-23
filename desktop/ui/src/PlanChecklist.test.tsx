// The agent's plan as a checklist, the UI half (DESKTOP §16 B3): the count in words, and the two
// surfaces that show it, live above the composer and folded in a finished turn.
import { describe, expect, it } from "vitest";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { checklistCount, LiveChecklist, TurnChecklist } from "./PlanChecklist";
import type { Checklist } from "./store";

const empty: Checklist = { explanation: null, steps: [] };
const plan: Checklist = {
  explanation: "Found it early.",
  steps: [
    { step: "Read the client", status: "completed" },
    { step: "Fix the retry", status: "inProgress" },
    { step: "Write the test", status: "pending" },
    { step: "Check the result", status: "pending" },
  ],
};

describe("checklistCount", () => {
  it("counts the completed steps out of the total, in words", () => {
    expect(checklistCount(plan)).toBe("1 of 4 done");
    expect(checklistCount({ explanation: null, steps: [
      { step: "a", status: "completed" },
      { step: "b", status: "completed" },
      { step: "c", status: "pending" },
      { step: "d", status: "inProgress" },
    ] })).toBe("2 of 4 done");
  });
});

describe("LiveChecklist", () => {
  it("returns null when there are no steps", () => {
    expect(renderToStaticMarkup(createElement(LiveChecklist, { checklist: empty }))).toBe("");
  });

  it("renders the plan section with its label, explanation and step status words", () => {
    const html = renderToStaticMarkup(createElement(LiveChecklist, { checklist: plan }));
    expect(html).toContain('aria-label="The agent&#x27;s plan"');
    expect(html).toContain('class="checklist-explanation"');
    expect(html).toContain("Found it early.");
    expect(html).toContain('aria-label="Read the client: done"');
    expect(html).toContain('aria-label="Fix the retry: in progress"');
    expect(html).toContain('aria-label="Write the test: to do"');
    expect(html).toContain("1 of 4 done");
  });

  it("leaves out the explanation when there is none", () => {
    const html = renderToStaticMarkup(createElement(LiveChecklist, {
      checklist: { explanation: null, steps: [{ step: "a", status: "pending" }] },
    }));
    expect(html).not.toContain("checklist-explanation");
  });
});

describe("TurnChecklist", () => {
  it("returns null when there are no steps", () => {
    expect(renderToStaticMarkup(createElement(TurnChecklist, { checklist: empty }))).toBe("");
  });

  it("keeps the finished plan folded under its count", () => {
    const html = renderToStaticMarkup(createElement(TurnChecklist, { checklist: plan }));
    expect(html).toContain('<details');
    expect(html).toContain("class=\"checklist kept\"");
    expect(html).toContain("<summary>Plan · 1 of 4 done</summary>");
    expect(html).toContain("Found it early.");
  });
});
