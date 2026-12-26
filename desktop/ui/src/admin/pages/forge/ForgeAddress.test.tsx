// @vitest-environment happy-dom
// The forge address and its Copy button on the real card, with the shared clipboard code behind it:
// only what the browser itself provides (the clipboard and execCommand) is stood in for.
import { act, createElement as h } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { forgeText as text } from "./english";
import { trustedForgeAdminUrl, type ForgeStatus } from "./forge";
import { ForgeCardView } from "./ForgePage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const FIRST = "http://127.0.0.1:3100/forge/";
const SECOND = "http://127.0.0.1:3200/forge/";
const statusAt = (url: string): ForgeStatus => ({
  role: "record", running: true, repositories: [], frozen: false, backup: null, githubMirror: null,
  link: trustedForgeAdminUrl(url, undefined),
}) as unknown as ForgeStatus;

let host: HTMLDivElement;
let root: Root;
let clipboard: string | null;
let refuses: boolean;

const show = (url: string) => act(() => root.render(h(ForgeCardView, { node: "Primary", status: statusAt(url), storage: null })));
const details = () => host.querySelector(".admin-forge-address")!;
const said = () => details().querySelector("[role=status]")!.textContent;
async function copy(): Promise<void> {
  const button = details().querySelector<HTMLButtonElement>('[data-admin-control="forge-copy-address"]')!;
  expect(button.textContent).toBe(text.copyAddress);
  await act(async () => button.click());
}

beforeEach(() => {
  clipboard = null;
  refuses = false;
  vi.stubGlobal("navigator", { clipboard: { writeText: async (value: string) => {
    if (refuses) throw new Error("denied");
    clipboard = value;
  } } });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Reflect.deleteProperty(document, "execCommand");
  vi.unstubAllGlobals();
});

describe("Copy address on the Forge card", () => {
  it("puts the shown address on the clipboard and says so", async () => {
    show(FIRST);
    expect(details().querySelector("code")!.textContent).toBe(FIRST);
    expect(said()).toBe("");
    expect(clipboard).toBeNull();
    await copy();
    expect(clipboard).toBe(FIRST);
    expect(said()).toBe(text.addressCopied);
  });

  it("copies the new address after it changes, with no stale result before the click", async () => {
    show(FIRST);
    await copy();
    show(SECOND);
    expect(said()).toBe("");
    await copy();
    expect(clipboard).toBe(SECOND);
    expect(said()).toBe(text.addressCopied);
  });

  it("copies through the page where the browser has no clipboard, as over plain HTTP", async () => {
    vi.stubGlobal("navigator", {});
    let selected: string | undefined;
    Object.defineProperty(document, "execCommand", { configurable: true, value: (command: string) => {
      // As a browser does it: only the selected part of the field is copied.
      const field = document.querySelector("textarea");
      selected = command === "copy" && field ? field.value.slice(field.selectionStart, field.selectionEnd) : undefined;
      return true;
    } });
    show(FIRST);
    await copy();
    expect(selected).toBe(FIRST);
    expect(document.querySelector("textarea")).toBeNull();
    expect(said()).toBe(text.addressCopied);
  });

  it("says that copying failed when the browser refuses, and recovers on the next click", async () => {
    refuses = true;
    Object.defineProperty(document, "execCommand", { configurable: true, value: () => false });
    show(FIRST);
    await copy();
    expect(clipboard).toBeNull();
    expect(said()).toBe(text.copyFailed);
    refuses = false;
    await copy();
    expect(clipboard).toBe(FIRST);
    expect(said()).toBe(text.addressCopied);
  });
});
