// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Action } from "../transport";
import { AskRagon, Help } from "./Help";
import { actionHelp, askPrompt, docsLink, fieldHelp, helpEn, type AskContext } from "./helpText";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const stopAction: Pick<Action, "id" | "area" | "label" | "inputs"> = {
  id: "server.stop",
  area: "server",
  label: "Stop server",
  inputs: { port: { label: "Port", kind: "port?" } },
};

const unknownAction: Pick<Action, "id" | "area"> = {
  id: "unknown.action",
  area: "server",
};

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

describe("Help", () => {
  it("renders action explanation text and docs link href from docsLink(area, id)", () => {
    const expectedText = actionHelp(stopAction);
    expect(expectedText).toBe(helpEn.actionHelp["server.stop"]);

    act(() => root.render(<Help action={stopAction} />));

    const paragraph = host.querySelector("p.admin-help");
    expect(paragraph).not.toBeNull();
    expect(paragraph?.textContent).toBe(`${expectedText} ${helpEn.docs}`);
    expect(paragraph?.textContent).not.toContain(fieldHelp(stopAction.id, "port")!);

    const link = paragraph?.querySelector("a");
    expect(link).not.toBeNull();
    expect(link?.getAttribute("href")).toBe(docsLink(stopAction.area, stopAction.id));
    expect(link?.getAttribute("href")).toBe("docs/admin/server.md#server-stop");
    expect(link?.textContent).toBe(helpEn.docs);
  });

  it("renders fieldHelp instead of actionHelp when field is given", () => {
    const expectedFieldText = fieldHelp(stopAction.id, "port");
    expect(expectedFieldText).toBe(helpEn.fieldHelp["server.stop.port"]);

    act(() => root.render(<Help action={stopAction} field="port" />));

    const paragraph = host.querySelector("p.admin-help");
    expect(paragraph).not.toBeNull();
    expect(paragraph?.textContent).toBe(`${expectedFieldText} ${helpEn.docs}`);
    expect(paragraph?.textContent).not.toContain(actionHelp(stopAction)!);

    const link = paragraph?.querySelector("a");
    expect(link?.getAttribute("href")).toBe(docsLink(stopAction.area, stopAction.id));
    expect(link?.textContent).toBe(helpEn.docs);
  });

  it("returns null and renders nothing for an unknown action without help text", () => {
    expect(Help({ action: unknownAction })).toBeNull();
    act(() => root.render(<Help action={unknownAction} />));
    expect(host.innerHTML).toBe("");
  });

  it("returns null and renders nothing for an unknown field on an action that has actionHelp", () => {
    expect(actionHelp(stopAction)).toBeDefined();
    expect(Help({ action: stopAction, field: "unknown_field" })).toBeNull();
    act(() => root.render(<Help action={stopAction} field="unknown_field" />));
    expect(host.innerHTML).toBe("");
  });
});

describe("AskRagon", () => {
  it("renders the ask button and passes formatted askPrompt(context) to open on click", () => {
    const context: AskContext = { area: "Server", node: "primary", action: stopAction };
    const open = vi.fn<(prompt: string) => void>();

    act(() => root.render(<AskRagon context={context} open={open} />));

    const button = host.querySelector<HTMLButtonElement>("button.admin-ask-ragon");
    expect(button).not.toBeNull();
    expect(button?.getAttribute("type")).toBe("button");
    expect(button?.getAttribute("title")).toBe(helpEn.askHint);
    expect(button?.textContent).toBe(helpEn.ask);
    expect(open).not.toHaveBeenCalled();

    act(() => button!.click());
    expect(open).toHaveBeenCalledExactlyOnceWith(askPrompt(context));
  });

  it("passes page-level askPrompt(context) when no action is selected", () => {
    const context: AskContext = { area: "Dashboard", node: "primary" };
    const open = vi.fn<(prompt: string) => void>();

    act(() => root.render(<AskRagon context={context} open={open} />));

    const button = host.querySelector<HTMLButtonElement>("button.admin-ask-ragon");
    expect(button).not.toBeNull();
    act(() => button!.click());
    expect(open).toHaveBeenCalledExactlyOnceWith(askPrompt(context));
  });
});
