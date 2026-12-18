// @vitest-environment happy-dom
// Unit tests for ElicitationCard: fields, validation, URL mode, airgapped notice, answers.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { openWebLink } from "./bridge";
import { ElicitationCard } from "./ElicitationCard";

vi.mock("./bridge", () => ({ openWebLink: vi.fn(() => Promise.resolve(null)) }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  vi.clearAllMocks();
});
function renderCard(params: Record<string, unknown>, airgappedOn = false) {
  const onAnswer = vi.fn();
  act(() => {
    root.render(<ElicitationCard params={params} airgappedOn={airgappedOn} onAnswer={onAnswer} />);
  });
  return onAnswer;
}
function button(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === label);
  if (!found) throw new Error(`Button not found: ${label}`);
  return found;
}

function click(element: HTMLElement) {
  act(() => element.dispatchEvent(new window.MouseEvent("click", { bubbles: true })));
}
function control<T extends HTMLElement>(label: string): T {
  const found = host.querySelector<T>(`[aria-label="${label}"]`);
  if (!found) throw new Error(`Control not found: ${label}`);
  return found;
}
function typeInto(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value")?.set;
  act(() => {
    setter?.call(input, value);
    input.dispatchEvent(new window.Event("input", { bubbles: true }));
  });
}
const schema = {
  type: "object",
  required: ["name"],
  properties: {
    name: { type: "string", title: "Name", description: "Display name" },
    age: { type: "integer", title: "Age" },
    agree: { type: "boolean", title: "Agree" },
    color: { type: "string", title: "Color", enum: ["red", "blue"] },
  },
};

describe("ElicitationCard form", () => {
  it("renders the server, message, fields and required marker", () => {
    renderCard({ serverName: "Demo", message: "Please fill in", requestedSchema: schema });
    expect(host.textContent).toContain("Demo asks");
    expect(host.textContent).toContain("Please fill in");
    expect(host.textContent).toContain("Name *");
    expect(host.textContent).toContain("Display name");
    expect(control<HTMLInputElement>("Agree").type).toBe("checkbox");
    expect(control<HTMLSelectElement>("Color").options.length).toBe(3);
  });

  it("blocks Send with an alert while a required field is empty", () => {
    const onAnswer = renderCard({ requestedSchema: schema });
    expect(host.textContent).toContain("An MCP server asks");
    click(button("Send"));
    expect(onAnswer).not.toHaveBeenCalled();
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("Name is required.");
  });

  it("sends typed content on accept", () => {
    const onAnswer = renderCard({ requestedSchema: schema });
    typeInto(control<HTMLInputElement>("Name"), "Ada");
    typeInto(control<HTMLInputElement>("Age"), "36");
    click(control<HTMLInputElement>("Agree"));
    click(button("Send"));
    expect(onAnswer).toHaveBeenCalledWith({ action: "accept", content: { name: "Ada", age: 36, agree: true }, _meta: null });
  });

  it("reports a non-integer age as a problem", () => {
    const onAnswer = renderCard({ requestedSchema: schema });
    typeInto(control<HTMLInputElement>("Name"), "Ada");
    typeInto(control<HTMLInputElement>("Age"), "1.5");
    click(button("Send"));
    expect(onAnswer).not.toHaveBeenCalled();
    expect(host.textContent).toContain("Age must be a whole number.");
  });

  it("answers decline and cancel without content", () => {
    const onAnswer = renderCard({ requestedSchema: schema });
    click(button("Decline"));
    click(button("Cancel"));
    expect(onAnswer).toHaveBeenNthCalledWith(1, { action: "decline", content: null, _meta: null });
    expect(onAnswer).toHaveBeenNthCalledWith(2, { action: "cancel", content: null, _meta: null });
  });
});

describe("ElicitationCard url mode", () => {
  const params = { mode: "url", url: "https://example.test/auth", message: "Sign in" };

  it("opens the link, shows the follow-up and accepts with Done", () => {
    const onAnswer = renderCard(params);
    expect(host.querySelector(".elicitation-url")?.textContent).toBe("https://example.test/auth");
    click(button("Open in the browser"));
    expect(openWebLink).toHaveBeenCalledWith("https://example.test/auth", null);
    expect(host.textContent).toContain("then come back and Accept");
    click(button("Done, continue"));
    expect(onAnswer).toHaveBeenCalledWith({ action: "accept", content: {}, _meta: null });
  });

  it("hides the open button and warns while airgapped is on", () => {
    renderCard(params, true);
    expect(host.textContent).toContain("Airgapped is on");
    expect(Array.from(host.querySelectorAll("button")).some((btn) => btn.textContent === "Open in the browser")).toBe(false);
  });
});
