// @vitest-environment happy-dom
// Closing an Admin dialog returns the keyboard to the control that opened it.
import { act, createElement as h, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { Dialog } from "./ActionForm";
import { restoreJobsDrawerFocus } from "./pages/jobs/JobsPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function Opener({ wait }: { wait?: boolean }) {
  const [step, setStep] = useState<"closed" | "waiting" | "open">("closed");
  return h("div", null,
    h("button", { id: "opener", onClick: () => setStep(wait ? "waiting" : "open") }, "Open"),
    h("button", { id: "answer", onClick: () => setStep("open") }, "Answer"),
    step === "open" && h(Dialog, {
      title: "Sample", close: () => setStep("closed"),
      children: h("button", { id: "cancel", autoFocus: true, onClick: () => setStep("closed") }, "Cancel"),
    }));
}

let host: HTMLDivElement;
let root: Root;
const button = (id: string) => host.querySelector<HTMLButtonElement>(`#${id}`)!;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

describe("dialog focus", () => {
  it("returns to the opener when the dialog closes", () => {
    act(() => root.render(h(Opener)));
    button("opener").focus();
    act(() => button("opener").click());
    button("cancel").focus();
    act(() => button("cancel").click());
    expect(document.activeElement).toBe(button("opener"));
  });

  it("returns to the opener of a dialog that appeared after focus was lost", () => {
    act(() => root.render(h(Opener, { wait: true })));
    button("opener").focus();
    act(() => button("opener").click());
    button("opener").blur();
    act(() => button("answer").click());
    button("cancel").focus();
    act(() => button("cancel").click());
    expect(document.activeElement).toBe(button("opener"));
  });

  it("returns to an opener that is still disabled once it is enabled again", async () => {
    act(() => root.render(h(Opener)));
    button("opener").focus();
    act(() => button("opener").click());
    button("opener").disabled = true;
    button("cancel").focus();
    act(() => button("cancel").click());
    await act(async () => { button("opener").disabled = false; });
    expect(document.activeElement).toBe(button("opener"));
  });

  it.each([["focused", false], ["no longer focused", true]])("returns to the opener inside a drawer that stays open, %s when the dialog appears", (_, blurred) => {
    function Stacked() {
      const [open, setOpen] = useState(false);
      const [asked, setAsked] = useState<"no" | "waiting" | "yes">("no");
      return h("div", null,
        h("button", { id: "view", onClick: () => setOpen(true) }, "View job"),
        open && h(Dialog, { drawer: true, title: "Job", close: () => setOpen(false), children: h("div", null,
          h("button", { id: "retry", onClick: () => setAsked("waiting") }, "Retry"),
          h("button", { id: "answer", onClick: () => setAsked("yes") }, "Answer"),
          asked === "yes" && h(Dialog, { title: "Sure?", close: () => setAsked("no"),
            children: h("button", { id: "cancel", autoFocus: true, onClick: () => setAsked("no") }, "Cancel") })) }));
    }
    act(() => root.render(h(Stacked)));
    button("view").focus();
    act(() => button("view").click());
    button("retry").focus();
    act(() => button("retry").click());
    if (blurred) button("retry").blur();
    act(() => button("answer").click());
    button("cancel").focus();
    act(() => button("cancel").click());
    expect(document.activeElement).toBe(button("retry"));
  });

  it("leaves focus on the control an action-launched drawer already returned it to", () => {
    host.innerHTML = '<div class="admin-shell"><main><h1>Host</h1><button id="act">Restart</button></main></div>';
    button("act").focus();
    restoreJobsDrawerFocus(null, "0123abcd");
    expect(document.activeElement).toBe(button("act"));
    host.innerHTML = "";
  });

  it("goes to the new area's heading when a route change removed everything the drawer came from", () => {
    host.innerHTML = '<div class="admin-shell"><main><h1>Host</h1></main></div>';
    restoreJobsDrawerFocus(null, "0123abcd");
    expect(document.activeElement).toBe(host.querySelector("h1"));
    host.innerHTML = "";
  });
});
