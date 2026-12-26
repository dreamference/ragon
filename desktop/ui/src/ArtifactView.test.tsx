// @vitest-environment happy-dom
// The buttons of a file shown in the artifacts viewer (trackers #3616 and #3618), pressed on the real view
// over a server's stand-in. artifacts.test.ts has the viewer's pure helpers.
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ArtifactView } from "./ArtifactView";
import { ScriptedServer } from "./scripted-server";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const PATH = "/work/project/out/costs.csv";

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

/** The view of a table whose text on the server is `disk.text`; the server sends no change news of its own. */
async function showTable() {
  const disk = { text: "item,cost\ndesk,10\n" };
  const server = new ScriptedServer({
    "fs/readFile": () => ({ dataBase64: btoa(disk.text) }),
    "fs/watch": () => ({}),
    "fs/unwatch": () => ({}),
  });
  const onMention = vi.fn();
  await act(async () => root.render(<ArtifactView path={PATH} line={null} root="/work/project" client={server.client} listen={server.listen}
    editor={null} notice={() => {}} onMention={onMention} onOpenFile={() => {}} />));
  await vi.waitFor(() => expect(cells()).toEqual(["desk", "10"]));
  const reads = () => server.sent.filter((message) => message.method === "fs/readFile").map((message) => message.params);
  return { disk, reads, onMention };
}

const cells = () => Array.from(host.querySelectorAll(".table-artifact td"), (cell) => cell.textContent);

describe("a file shown in the artifacts viewer", () => {
  it("Reload the file reads it from the server again and shows what is there now (#3616)", async () => {
    const { disk, reads } = await showTable();
    disk.text = "item,cost\nchair,25\n";
    expect(reads()).toEqual([{ path: PATH }]);
    await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="Reload the file"]')!.click());
    await vi.waitFor(() => expect(cells()).toEqual(["chair", "25"]));
    expect(reads()).toEqual([{ path: PATH }, { path: PATH }]);
  });

  it("Mention names this file to the composer (#3618)", async () => {
    const { onMention } = await showTable();
    await act(async () => Array.from(host.querySelectorAll("button")).find((button) => button.textContent === "Mention")!.click());
    expect(onMention.mock.calls).toEqual([[PATH]]);
  });

  it("the header shows a Windows file's path relative to the checkout, as on Linux (#4336)", async () => {
    const server = new ScriptedServer({
      "fs/readFile": () => ({ dataBase64: btoa("item,cost\ndesk,10\n") }),
      "fs/watch": () => ({}),
      "fs/unwatch": () => ({}),
    });
    await act(async () => root.render(<ArtifactView path={"C:\\w\\app\\out\\costs.csv"} line={null} root={"C:\\w\\app"} client={server.client}
      listen={server.listen} editor={null} notice={() => {}} onMention={() => {}} onOpenFile={() => {}} />));
    await vi.waitFor(() => expect(cells()).toEqual(["desk", "10"]));
    expect(host.querySelector(".artifact-tools .file-path")?.textContent).toBe("out\\costs.csv");
  });
});

describe("an office file shown as pages", () => {
  afterEach(() => {
    delete window.electronBridge;
    delete window.ragonWindowType;
  });

  it("Convert it again asks the app for a fresh conversion and shows what that one says (#3616)", async () => {
    // The desktop app's converter stand-in: it cannot convert at first, and says why each time it is asked.
    const converter = { reason: "LibreOffice is not installed." };
    const asked: unknown[] = [];
    window.ragonWindowType = "electron";
    window.electronBridge = {
      sendMessageFromView: async (message: { type: string }) => {
        if (message.type !== "office/preview") return null;
        asked.push(message);
        return { unavailable: converter.reason };
      },
    } as unknown as typeof window.electronBridge;
    const server = new ScriptedServer({});
    const path = "/work/project/plan.docx";
    await act(async () => root.render(<ArtifactView path={path} line={null} root="/work/project" client={server.client} listen={server.listen}
      editor={null} notice={() => {}} onMention={() => {}} onOpenFile={() => {}} />));
    const status = () => host.querySelector('[role="status"]')?.textContent;
    await vi.waitFor(() => expect(status()).toBe("LibreOffice is not installed."));
    converter.reason = "LibreOffice could not convert this file.";
    await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label="Reload the file"]')!.click());
    await vi.waitFor(() => expect(status()).toBe("LibreOffice could not convert this file."));
    expect(asked).toEqual([{ type: "office/preview", path }, { type: "office/preview", path }]);
  });
});
