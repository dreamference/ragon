// @vitest-environment happy-dom
// Settings › Appearance, "Theme file" (test gap #3183): a theme written to a file and read back, in the whole
// window. Stood in for are the main process, which keeps the preferences, and the browser's end of a download.
import { ACCOUNT_FREE_NODE } from "./desktopMain.testkit";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// App.tsx reads the kind of window once, when it is loaded.
vi.hoisted(() => { window.ragonWindowType = "electron"; });
import { App } from "./App";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Message = { type: string; message?: { id?: number; method?: string }; values?: Record<string, unknown> };

let host: HTMLDivElement;
let root: Root;
/** What the main process keeps. */
let kept: Record<string, unknown>;
/** The files the browser was given: each name with its content. */
let files: [string, Blob | undefined][];

const LISTS = ["thread/list", "permissionProfile/list", "model/list", "collaborationMode/list"];
function bridge() {
  return {
    sendMessageFromView: async (message: Message) => {
      const id = message.message?.id, method = message.message?.method ?? "";
      if (message.type === "work/send" && id !== undefined) {
        const result = LISTS.includes(method) ? { data: [], nextCursor: null } : method === "config/read" ? { config: {} } : {};
        queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", { data: { channel: "work://message", payload: { id, result } } })));
        return undefined;
      }
      switch (message.type) {
        case "account/state": return ACCOUNT_FREE_NODE;
        case "work/start": return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        case "work/target": return { cwd: "/work/project", thread: null };
        case "prefs/read": return structuredClone(kept);
        case "prefs/write": kept = { ...kept, ...structuredClone(message.values) }; return structuredClone(kept);
        case "editors/list": return [];
        case "env/list": return { found: [], problems: [] };
        case "night/list": return { tasks: [], reports: [] };
        case "night/status": return { timer: "off", window: null };
        default: return null;
      }
    },
  } as unknown as typeof window.electronBridge;
}

/** Opens the window on `appearance` and goes to Settings › Appearance. */
async function openAppearance(appearance: Record<string, unknown>): Promise<void> {
  kept = { welcomed: true, theme: "light", appearance };
  root = createRoot(host);
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(host.querySelector(".composer textarea")).not.toBeNull(), { timeout: 5000 });
  await act(async () => { document.body.dispatchEvent(new KeyboardEvent("keydown", { key: ",", ctrlKey: true, bubbles: true, cancelable: true })); });
  const page = await vi.waitFor(() => {
    const found = [...host.querySelectorAll("button")].find((each) => each.textContent === "Appearance");
    expect(found).toBeDefined();
    return found!;
  });
  await act(async () => page.click());
  await vi.waitFor(() => expect(named("Copy to a file")).not.toBeNull());
}
const named = (label: string) => host.querySelector<HTMLButtonElement>(`.theme-tools button[aria-label="${label}"]`);
/** Picks `file` in the chooser that the Import button opens. */
async function importFile(file: File): Promise<void> {
  const input = host.querySelector<HTMLInputElement>('input[type="file"][aria-label="Import a theme file"]')!;
  const opened = vi.fn();
  input.addEventListener("click", opened, { once: true });
  await act(async () => named("Import")!.click());
  expect(opened).toHaveBeenCalledTimes(1);
  Object.defineProperty(input, "files", { configurable: true, value: [file] });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
}
const drawn = () => Object.fromEntries(TOKENS.map((token) => [token, document.documentElement.style.getPropertyValue(token)]));
const swatches = () => [...host.querySelectorAll<HTMLInputElement>('.colour-pill input[type="color"]')].map((each) => each.value);

beforeEach(() => {
  localStorage.clear();
  vi.stubGlobal("fetch", async () => new Response("{}", { status: 404 }));
  window.ragonWindowType = "electron";
  window.electronBridge = bridge();
  files = [];
  const blobs = new Map<string, Blob>();
  vi.spyOn(URL, "createObjectURL").mockImplementation((blob) => { const url = `blob:test/${blobs.size}`; blobs.set(url, blob as Blob); return url; });
  vi.spyOn(URL, "revokeObjectURL").mockImplementation((url) => { blobs.delete(url); });
  vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (this: HTMLAnchorElement) { files.push([this.download, blobs.get(this.href)]); });
  host = document.body.appendChild(document.createElement("div"));
});

afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  delete window.ragonWindowType;
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

const TOKENS = ["--accent", "--canvas", "--text", "--font-code"];
const THEME = { accent: "#123456", canvas: "#fff8e7", text: "#2b1d0e", fontCode: "Fira Code", dark: { accent: "#ffaa00", canvas: "#101820", text: "#f0f0f0" } };
const LIGHT = { "--accent": "#123456", "--canvas": "#fff8e7", "--text": "#2b1d0e", "--font-code": "Fira Code" };
const themeFile = (text: string) => new File([text], "sepia.json", { type: "application/json" });
/** The line the window says a failure in. */
const notice = () => host.querySelector(".notice, [role=alert]")?.textContent ?? "";

describe("a theme file (#3183)", () => {
  it("is drawn and kept as soon as it is imported, in place of the colours before it", async () => {
    await openAppearance({ accent: "#00ff00", fontUi: "Old Font" });
    expect(drawn()["--accent"]).toBe("#00ff00");
    await importFile(themeFile(JSON.stringify(THEME)));
    expect(drawn()).toEqual(LIGHT);
    expect(document.documentElement.style.getPropertyValue("--font-ui")).toBe("");
    expect(swatches()).toEqual(["#123456", "#fff8e7", "#2b1d0e"]);
    await vi.waitFor(() => expect(kept.appearance).toEqual(THEME));
  }, 20_000);

  it("gives the same theme back from the file the window saves, in another window", async () => {
    await openAppearance(THEME);
    await act(async () => named("Copy to a file")!.click());
    expect(files.map(([name]) => name)).toEqual(["ragon-theme.json"]);
    const saved = await files[0][1]!.text();
    expect(JSON.parse(saved)).toMatchObject(THEME);

    act(() => root.unmount());
    await openAppearance({});
    expect(drawn()).toEqual({ "--accent": "", "--canvas": "", "--text": "", "--font-code": "" });
    await importFile(themeFile(saved));
    expect(drawn()).toEqual(LIGHT);
    await vi.waitFor(() => expect(kept.appearance).toEqual(THEME));
  }, 20_000);

  it("takes no colour that is none, and leaves the theme alone when the file cannot be read, saying so", async () => {
    await openAppearance(THEME);
    await importFile(themeFile("{ not json"));
    expect(drawn()).toEqual(LIGHT);
    await vi.waitFor(() => expect(notice()).toContain("JSON"));
    expect(kept.appearance).toEqual(THEME);

    await importFile(themeFile(JSON.stringify({ accent: "red; background: url(https://example.test/x)", canvas: "#abcdef" })));
    expect(drawn()).toEqual({ "--accent": "", "--canvas": "#abcdef", "--text": "", "--font-code": "" });
    await vi.waitFor(() => expect(kept.appearance).toEqual({ canvas: "#abcdef" }));
  }, 20_000);
});
