// @vitest-environment happy-dom
// The web page of a browser whose stored account the node refuses (tracker #1058): <App /> on the web host. The
// chat stays open, and Admin offers a sign-in in the reader's language to whoever may be an admin.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const THREAD = {
  id: "thread-1", preview: "Audit", cwd: "/scratch/project", createdAt: 1, updatedAt: 1, name: "Audit", turns: [],
  status: { type: "idle" }, modelProvider: "ragon", source: "vscode",
};

interface Message { type: string; message?: { id?: number; method: string } }

let asked: string[];
let requests: string[];
let host: HTMLDivElement;
let root: Root;

const token = (role: string) =>
  `h.${btoa(JSON.stringify({ "https://api.openai.com/auth": { chatgpt_plan_type: role } })).replace(/=+$/, "")}.s`;

/** The app-server behind the web page's own bridge. */
function server(): void {
  const results: Record<string, unknown> = {
    "thread/list": { data: [THREAD], nextCursor: null }, "model/list": { data: [] }, "config/read": { config: {} },
    "permissionProfile/list": { data: [] }, "configRequirements/read": { requirements: null },
    "collaborationMode/list": { data: [] }, "project/list": { data: [] }, "fs/readDirectory": { entries: [] },
  };
  window.electronBridge = {
    sendMessageFromView: async (message: Message) => {
      switch (message.type) {
        case "work/start": return { served_model: "test-model", started: true, ask_root: "/scratch/ask" };
        case "work/target": return { cwd: "/scratch/project" };
        case "prefs/read": case "prefs/write": return { welcomed: true };
        case "window/state": return { self: "window-1", owners: {}, fallback: null };
        case "terminal/list": case "editors/list": case "git/repos": return [];
        case "env/list": return { found: [], problems: [] };
        case "night/list": return { tasks: [], reports: [] };
        case "work/send": {
          const { id, method } = message.message!;
          requests.push(method);
          if (id !== undefined) queueMicrotask(() => window.dispatchEvent(new MessageEvent("message", {
            data: { channel: "work://message", payload: { id, result: results[method] ?? {} } },
          })));
          return null;
        }
        default: return null;
      }
    },
  } as unknown as typeof window.electronBridge;
}

const settle = () => act(async () => { for (let turn = 0; turn < 40; turn++) await Promise.resolve(); });

async function open(role: string): Promise<void> {
  localStorage.setItem("ragon.account.token", token(role));
  localStorage.setItem("ragon.language", "fr");
  delete window.ragonWindowType;
  vi.resetModules();
  const { App } = await import("./App");
  await act(async () => root.render(<App />));
  await vi.waitFor(() => expect(requests).toContain("model/list"), 20_000);
  await vi.waitFor(() => expect(asked).toContain("/ragon/v1/users/me"), 20_000);
  await settle();
}

beforeEach(() => {
  localStorage.clear();
  asked = [];
  requests = [];
  window.location.hash = "#work";
  vi.stubGlobal("fetch", async (url: unknown) => {
    asked.push(String(url));
    return String(url) === "/ragon/v1/users/me"
      ? new Response(JSON.stringify({ error: { code: "invalid_token" } }), { status: 401 })
      : new Response("{}", { status: 404 });
  });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
  server();
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  delete window.electronBridge;
  window.history.replaceState(null, "", "/");
  localStorage.clear();
  vi.unstubAllGlobals();
});

const admin = () => document.querySelector<HTMLButtonElement>("button.admin-enter");
const chatShown = () => expect(document.body.textContent).toContain("Audit");

describe("a web account that the node refuses", () => {
  it("keeps the chat open and offers a former admin the sign-in in their language", async () => {
    await open("admin");
    chatShown();
    await act(async () => { admin()!.click(); });
    await vi.waitFor(() => expect(document.querySelector("main")?.lang).toBe("fr"), 20_000);
    const prompt = document.querySelector("main")!;
    expect(prompt.querySelector("h1")?.textContent).toBe("Se connecter");
    const link = prompt.querySelector("a")!;
    expect([link.getAttribute("href"), link.textContent]).toEqual(["/signin?reauth=1", "Se connecter avec votre compte Ragon"]);
    const back = prompt.querySelector("button")!;
    expect(back.textContent).toBe("Retour au chat");
    await act(async () => { back.click(); });
    await settle();
    chatShown();
  }, 120_000);

  it("shows no Admin to an account that was no admin's", async () => {
    await open("user");
    chatShown();
    expect(admin()).toBeNull();
  }, 120_000);
});
