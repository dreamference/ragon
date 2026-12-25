// @vitest-environment happy-dom
// Unit tests for the McpServerAdd form component (DESKTOP §16 B34).
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { McpServerAdd } from "./McpServerAdd";
import { serverForm, type McpServerForm } from "./mcpservers";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
type AddProps = Parameters<typeof McpServerAdd>[0];

let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
});

function renderAdd(overrides: Partial<AddProps> = {}) {
  const props: AddProps = {
    form: serverForm(),
    setForm: vi.fn<(form: McpServerForm) => void>(),
    taken: vi.fn<(name: string) => boolean>(() => false),
    onAdd: vi.fn<() => void>(),
    onCancel: vi.fn<() => void>(),
    ...overrides,
  };
  act(() => root.render(<McpServerAdd {...props} />));
  return props;
}

function buttonByText(label: string): HTMLButtonElement {
  const found = Array.from(host.querySelectorAll("button")).find((btn) => btn.textContent?.trim() === label);
  if (!found) throw new Error(`Missing button: ${label}`);
  return found;
}

function changeField(label: string, value: string): void {
  const el = host.querySelector<HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement>(`[aria-label="${label}"]`);
  if (!el) throw new Error(`Missing field: ${label}`);
  const proto = el instanceof HTMLSelectElement ? HTMLSelectElement.prototype : el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
  act(() => {
    if (setter) setter.call(el, value);
    else el.value = value;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

describe("McpServerAdd", () => {
  it("renders command fields by default, hides empty-name status, and disables Add", () => {
    renderAdd();
    expect(host.querySelector(".mcp-add")).not.toBeNull();
    const kind = host.querySelector<HTMLSelectElement>('[aria-label="Server kind"]');
    expect(Array.from(kind?.options ?? []).map((o) => `${o.value}:${o.textContent}`)).toEqual(["command:a command", "url:a URL"]);
    expect(host.querySelector<HTMLInputElement>('[aria-label="Server command or URL"]')?.placeholder).toBe("npx");
    for (const l of ["Server arguments", "Environment variables", "Working folder"]) expect(host.querySelector(`[aria-label="${l}"]`)).not.toBeNull();
    for (const l of ["HTTP headers", "Bearer-token variable"]) expect(host.querySelector(`[aria-label="${l}"]`)).toBeNull();
    expect(host.querySelector('[role="status"]')).toBeNull();
    expect(buttonByText("Add").disabled).toBe(true);
  });

  it("renders URL fields and URL target placeholder when kind is url", () => {
    renderAdd({ form: serverForm({ kind: "url" }) });
    expect(host.querySelector<HTMLInputElement>('[aria-label="Server command or URL"]')?.placeholder).toMatch(/^http:\/\/.*\/mcp$/);
    for (const l of ["HTTP headers", "Bearer-token variable"]) expect(host.querySelector(`[aria-label="${l}"]`)).not.toBeNull();
    for (const l of ["Server arguments", "Environment variables", "Working folder"]) expect(host.querySelector(`[aria-label="${l}"]`)).toBeNull();
  });

  it("shows validation status once named, checks taken names, and enables Add when valid", () => {
    renderAdd({ form: serverForm({ name: "docs" }) });
    expect(host.querySelector('[role="status"]')?.textContent).toBe("The command to run.");
    expect(buttonByText("Add").disabled).toBe(true);
    const taken = vi.fn((name: string) => name === "docs");
    renderAdd({ form: serverForm({ name: "docs", target: "ragon-docs" }), taken });
    expect(taken).toHaveBeenCalledWith("docs");
    expect(host.querySelector('[role="status"]')?.textContent).toContain("in config.toml already");
    expect(buttonByText("Add").disabled).toBe(true);
    renderAdd({ form: serverForm({ name: "docs", target: "ragon-docs" }) });
    expect(host.querySelector('[role="status"]')).toBeNull();
    expect(buttonByText("Add").disabled).toBe(false);
  });

  it("updates each command and URL field via setForm while preserving sibling fields", () => {
    const base = serverForm({ name: "docs", target: "node", args: "--watch", env: "PORT=8080", cwd: "/srv/app" });
    const setForm = vi.fn<(form: McpServerForm) => void>();
    renderAdd({ form: base, setForm });
    const edits: Array<[string, string, Partial<McpServerForm>]> = [
      ["Server name", "notes", { name: "notes" }],
      ["Server kind", "url", { kind: "url" }],
      ["Server command or URL", "ragon-docs", { target: "ragon-docs" }],
      ["Server arguments", "--stdio", { args: "--stdio" }],
      ["Environment variables", "MODE=prod", { env: "MODE=prod" }],
      ["Working folder", "/opt/mcp", { cwd: "/opt/mcp" }],
    ];
    for (const [label, value, patch] of edits) {
      changeField(label, value);
      expect(setForm).toHaveBeenLastCalledWith({ ...base, ...patch });
    }
    const urlBase = serverForm({ name: "remote", kind: "url", target: "https://mcp.example/mcp" });
    renderAdd({ form: urlBase, setForm });
    changeField("HTTP headers", "X-Scope: read");
    expect(setForm).toHaveBeenLastCalledWith({ ...urlBase, headers: "X-Scope: read" });
    changeField("Bearer-token variable", "MCP_TOKEN");
    expect(setForm).toHaveBeenLastCalledWith({ ...urlBase, bearer: "MCP_TOKEN" });
  });

  it("invokes onCancel and invokes onAdd only when the form is valid", () => {
    const invalid = renderAdd({ form: serverForm({ name: "docs" }) });
    act(() => buttonByText("Add").click());
    act(() => buttonByText("Cancel").click());
    expect(invalid.onAdd).not.toHaveBeenCalled();
    expect(invalid.onCancel).toHaveBeenCalledTimes(1);
    const valid = renderAdd({ form: serverForm({ name: "remote", kind: "url", target: "https://mcp.example/mcp" }) });
    act(() => buttonByText("Add").click());
    expect(valid.onAdd).toHaveBeenCalledTimes(1);
  });
});
