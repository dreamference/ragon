// @vitest-environment happy-dom
// Safari 15.4 does not read range media queries (`width < 700px`): it answers "not all", so the shell
// kept the desktop sidebar at phone width (tracker #6397).
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Session } from "./transport";
import { AdminShell } from "./AdminShell";
import { en } from "./english";
import { mockFleet } from "./pages/dashboard/mockFleet";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const admin: Session = {
  reachable: true, accounts: true, local: false, signedIn: true, user: "sample-account", role: "admin", apiKey: false,
};

/** What a browser without the range syntax answers for a viewport of `width` pixels. */
function oldWebKit(query: string, width: number): boolean {
  if (/[<>]/.test(query)) return false;
  if (query.startsWith("not all and ")) return !oldWebKit(query.slice("not all and ".length), width);
  const bound = query.match(/^\((min|max)-width: (\d+(?:\.\d+)?)px\)$/);
  if (!bound) return false;
  return bound[1] === "min" ? width >= Number(bound[2]) : width <= Number(bound[2]);
}

let host: HTMLElement;
let root: Root;
beforeEach(() => {
  window.history.replaceState(null, "", "/");
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});

async function openAt(width: number) {
  vi.spyOn(window, "matchMedia").mockImplementation(query => ({
    matches: oldWebKit(query, width), media: query, onchange: null,
    addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {},
    dispatchEvent: () => false,
  }) as MediaQueryList);
  const { transport } = mockFleet(2);
  await act(async () => root.render(<AdminShell session={admin} transport={transport} modes={null} />));
  return [...host.querySelectorAll("button")].some(button => button.textContent === en.menu);
}

describe("Admin's narrow layout in Safari 15.4 (tracker #6397)", () => {
  it.fails("offers the Areas button at phone width", async () => {
    expect(await openAt(390)).toBe(true);
  });

  it("keeps the sidebar from 700 px", async () => {
    expect(await openAt(700)).toBe(false);
  });

  it.fails("has no range media query in Admin's stylesheets", () => {
    for (const name of ["admin.css", "ask/ask.css"]) {
      const css = readFileSync(resolve(process.cwd(), "src/admin", name), "utf8");
      expect(css.match(/@media[^{]*[<>][^{]*/g), name).toBeNull();
    }
  });
});
