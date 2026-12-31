// @vitest-environment happy-dom
// F15a: the shared action form field: visible required marker, accepted range, help link, its own inline error, drafts kept.
import { act, createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { ActionForm, Field, fieldHint, fieldProblem, fixedChoices, formProblems, keepsDraft, numberInput } from "./ActionForm";
import { DeveloperField, DeveloperPage } from "./pages/developer/DeveloperPage";
import { connectAdmin } from "./production";
import { mockPrimary, type Session } from "./transport";

const session: Session = { reachable: true, accounts: true, local: false, signedIn: true, user: "sample-admin", role: "admin", apiKey: false };
const noop = () => {};

describe("F15a shared action form field", () => {
  it("reports an unknown outcome after losing an accepted reply (bug #6336)", async () => {
    const accepted: string[] = [];
    let refuse = true;
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online", hasSource: true, sources: { codex: true, desktop: false } }] } };
      }
      if (message.type === "admin/catalogue") {
        return { status: 200, body: { actions: { "codex.test": { risk: "change" } } } };
      }
      if (message.type === "admin/run" && message.action === "codex.test") {
        if (refuse) return { status: 403, body: { error: "Refused by the node." } };
        accepted.push(String((message.inputs as Record<string, unknown>).filter));
        return { status: 0, body: null, lost: true };
      }
      return { status: 200, body: {} };
    }, true);
    const node = transport.nodes[0];
    const action = transport.catalogue(node.id).find(entry => entry.id === "codex.test")!;
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const environment = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    const previous = environment.IS_REACT_ACT_ENVIRONMENT;
    environment.IS_REACT_ACT_ENVIRONMENT = true;
    try {
      await act(async () => root.render(h(ActionForm, { action, node, session, transport, openJob: noop })));
      const filter = host.querySelector<HTMLInputElement>('[data-field$="-filter"] input')!;
      await act(async () => {
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(filter, "test_parser");
        filter.dispatchEvent(new Event("input", { bubbles: true }));
      });
      const submit = () => act(async () => {
        filter.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      await submit();
      expect(host.textContent).toContain("Not done");
      expect(accepted).toEqual([]);
      refuse = false;
      await submit();
      expect(accepted).toEqual(["test_parser"]);
      expect(filter.value).toBe("test_parser");
      expect(host.textContent).toContain("The action may have run. Check Jobs before submitting again.");
      expect(host.textContent).not.toContain("Not done");
    } finally {
      await act(async () => root.unmount());
      host.remove();
      environment.IS_REACT_ACT_ENVIRONMENT = previous;
    }
  });

  it("says an action the app never sent was not done, with its reason (bug #6336)", async () => {
    const reason = "The app is not connected to a primary.";
    const transport = await connectAdmin(async message => {
      if (message.type === "admin/nodes") {
        return { status: 200, body: { primary: "primary", nodes: [{ id: "primary", name: "Primary", state: "online", hasSource: true, sources: { codex: true, desktop: false } }] } };
      }
      if (message.type === "admin/catalogue") {
        return { status: 200, body: { actions: { "codex.test": { risk: "change" } } } };
      }
      // What the bridge throws for a refusal in the main process: a plain Error with its words.
      if (message.type === "admin/run") throw new Error(reason);
      return { status: 200, body: {} };
    }, true);
    const node = transport.nodes[0];
    const action = transport.catalogue(node.id).find(entry => entry.id === "codex.test")!;
    const host = document.body.appendChild(document.createElement("div"));
    const root = createRoot(host);
    const environment = globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean };
    const previous = environment.IS_REACT_ACT_ENVIRONMENT;
    environment.IS_REACT_ACT_ENVIRONMENT = true;
    try {
      await act(async () => root.render(h(ActionForm, { action, node, session, transport, openJob: noop })));
      await act(async () => {
        host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
      });
      expect(host.textContent).toContain(reason);
      expect(host.textContent).toContain("Not done");
      expect(host.textContent).not.toContain("may have run");
    } finally {
      await act(async () => root.unmount());
      host.remove();
      environment.IS_REACT_ACT_ENVIRONMENT = previous;
    }
  });

  it("states the accepted range or format from the field's kind", () => {
    expect(fieldHint("int:1..64?")).toBe("Whole number from 1 to 64.");
    expect(fieldHint("port?")).toBe("Port number from 1024 to 65535.");
    expect(fieldHint("time")).toBe("Time as HH:MM, 24-hour clock.");
    expect(fieldHint("text:160")).toBe("Up to 160 characters.");
    expect(fieldHint("upload:json:4096")).toBe("A file of at most 4096 bytes.");
    expect(fieldHint("pick:node.list")).toBeUndefined();
  });

  it("names one problem per field and passes valid or empty optional drafts", () => {
    expect(fieldProblem("int:1..64?", "Build jobs", undefined)).toBeUndefined();
    expect(fieldProblem("int:1..64?", "Build jobs", 65)).toBe("Enter a whole number from 1 to 64.");
    expect(fieldProblem("int:1..64?", "Build jobs", Number.NaN)).toBe("Enter a whole number from 1 to 64.");
    expect(fieldProblem("int:1..64?", "Build jobs", 8)).toBeUndefined();
    expect(fieldProblem("pick:node.list", "Node", undefined)).toBe("Choose Node.");
    expect(fieldProblem("name", "Account", "")).toBe("Enter Account.");
    expect(fieldProblem("time", "At (UTC)", "25:00")).toBe("Enter the time as HH:MM, for example 02:30.");
    expect(fieldProblem("text:3", "Tag", "four")).toBe("Use at most 3 characters.");
    expect(fieldProblem("bool", "Force", undefined)).toBeUndefined();
    const stop = mockPrimary().catalogue("primary").find(action => action.id === "server.stop")!;
    expect(formProblems(stop, { port: 80 })).toEqual({ port: "Enter a whole number from 1024 to 65535." });
    expect(formProblems(stop, {})).toEqual({});
  });

  it("renders the label, required marker, hint, help link and inline error tied to the control", () => {
    const html = render(h(Field, { id: "f", kind: "int:1..64", label: "Build jobs", value: 99, picks: () => [], update: noop,
      error: "Enter a whole number from 1 to 64.", help: h("p", { className: "admin-help" }, "help") }));
    expect(html).toContain('<label>Build jobs <span class="admin-required" aria-hidden="true">(required)</span>');
    expect(html).toContain('<p class="admin-help" id="f-hint">Whole number from 1 to 64.</p>');
    expect(html).toContain('aria-invalid="true"');
    expect(html).toContain('aria-describedby="f-hint f-error"');
    expect(html).toContain('<p class="admin-field-error" id="f-error" role="alert">Enter a whole number from 1 to 64.</p>');
    expect(html).toContain('value="99"');
    const optional = render(h(Field, { id: "g", kind: "int:1..64?", label: "Build jobs", value: undefined, picks: () => [], update: noop }));
    expect(optional).not.toContain("(required)");
    expect(optional).not.toContain("aria-invalid");
  });

  it("puts the catalogue's field help and docs link under the field and checks the form itself", () => {
    const transport = mockPrimary();
    const stop = transport.catalogue("primary").find(action => action.id === "server.stop")!;
    const html = render(h(ActionForm, { action: stop, node: transport.nodes[0], session, transport, openJob: noop }));
    expect(html).toContain("Stop only the server on this port.");
    expect(html).toContain('href="docs/admin/server.md#server-stop"');
    expect(html).toContain("Port number from 1024 to 65535.");
    expect(html).toMatch(/novalidate=""/i);
  });

  it("keeps the draft on a refusal and clears it only when the action was done", () => {
    expect(keepsDraft({ ok: false, summary: "refused" })).toBe(true);
    expect(keepsDraft({ ok: false, refused: "root_unavailable", summary: "x" })).toBe(true);
    expect(keepsDraft({ summary: "greyed", greyed: true })).toBe(true);
    expect(keepsDraft({ summary: "done", ok: true, job: "j1" })).toBe(false);
    expect(keepsDraft({ summary: "done" })).toBe(false);
  });

  it("Developer forms use the same field: range hint and required marker", () => {
    const transport = mockPrimary();
    const html = render(h(DeveloperPage, { node: transport.nodes[0], session, transport, openJob: noop, openArea: noop }));
    expect(html).toContain("Whole number from 1 to 64.");
    expect(html).toContain("Whole number from 0 to 120.");
    expect(html).toContain('class="admin-required"');
  });
  it("treats number text the browser cannot read as an error, not as an empty optional field", () => {
    expect(numberInput({ value: "", valueAsNumber: Number.NaN, validity: { badInput: true } })).toBeNaN();
    expect(numberInput({ value: "", valueAsNumber: Number.NaN, validity: { badInput: false } })).toBeUndefined();
    expect(numberInput({ value: "8", valueAsNumber: 8 })).toBe(8);
    expect(fieldProblem("int:1..64?", "Workers", numberInput({ value: "", valueAsNumber: Number.NaN, validity: { badInput: true } }))).toBeDefined();
  });

  it("offers and checks the closed choices of a one: field", () => {
    expect(fixedChoices("one:fast|safe?")).toEqual(["fast", "safe"]);
    expect(fixedChoices("pick:models")).toBeUndefined();
    const html = render(h(Field, { id: "f-mode", kind: "one:fast|safe", label: "Mode", value: undefined, picks: () => [], update: noop }));
    expect(html).toContain("<select");
    expect(html).toMatch(/<option[^>]*>fast<\/option>/);
    expect(html).toMatch(/<option[^>]*>safe<\/option>/);
    expect(fieldProblem("one:fast|safe", "Mode", "other")).toBeDefined();
    expect(fieldProblem(["a", "b"], "Mode", "c")).toBeDefined();
    expect(fieldProblem("one:fast|safe", "Mode", "safe")).toBeUndefined();
  });

  it("Developer list and checkbox fields carry the required marker, help and their own error", () => {
    const base = { actionId: "node.user.stop", area: "developer" as const, fieldKey: "name", label: "Models", value: undefined, rawText: "", picks: () => ["a", "b"], update: noop, updateRawText: noop };
    const list = render(h(DeveloperField, { ...base, kind: "list:pick:models", error: "Choose Models." }));
    expect(list).toContain('class="admin-required"');
    expect(list).toMatch(/role="alert"[^>]*>Choose Models\./);
    expect(list).toContain("The user account whose device, session or API key will be stopped.");
    const swe = render(h(DeveloperField, { ...base, fieldKey: "device", label: "Instances", kind: "list:sweInstance", error: "Enter Instances." }));
    expect(swe).toContain('class="admin-required"');
    expect(swe).toContain('aria-invalid="true"');
    expect(swe).toMatch(/role="alert"[^>]*>Enter Instances\./);
    const bool = render(h(DeveloperField, { ...base, fieldKey: "key", label: "Dry run", kind: "bool" }));
    expect(bool).toContain("The opaque account API key reference to revoke on the primary store.");
  });
});
