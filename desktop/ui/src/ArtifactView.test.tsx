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

async function showEncodedTable(bytes: number[]) {
  const server = new ScriptedServer({
    "fs/readFile": () => ({ dataBase64: btoa(String.fromCharCode(...bytes)) }),
    "fs/watch": () => ({}),
    "fs/unwatch": () => ({}),
  });
  await act(async () => root.render(<ArtifactView path={PATH} line={null} root="/work/project" client={server.client} listen={server.listen}
    editor={null} notice={() => {}} onMention={() => {}} onOpenFile={() => {}} />));
}

describe("a table's encoding", () => {
  const text = "name,Amount\nKöln,12\nQuébec,31\n";
  const utf16 = (littleEndian: boolean) => {
    const bytes = new Uint8Array((text.length + 1) * 2);
    const view = new DataView(bytes.buffer);
    view.setUint16(0, 0xfeff, littleEndian);
    for (let index = 0; index < text.length; index++) {
      view.setUint16(2 * (index + 1), text.charCodeAt(index), littleEndian);
    }
    return [...bytes];
  };
  const expectedCells = ["Köln", "12", "Québec", "31"];

  it.fails("renders UTF-16LE with a BOM (#6508)", async () => {
    await showEncodedTable(utf16(true));
    expect(cells()).toEqual(expectedCells);
    expect(host.querySelectorAll("table tr")).toHaveLength(3);
  });

  it.fails("renders UTF-16BE with a BOM (#6508)", async () => {
    await showEncodedTable(utf16(false));
    expect(cells()).toEqual(expectedCells);
    expect(host.querySelectorAll("table tr")).toHaveLength(3);
  });

  it("renders UTF-8 with a BOM (#6508)", async () => {
    await showEncodedTable([0xef, 0xbb, 0xbf, ...new TextEncoder().encode(text)]);
    expect(cells()).toEqual(expectedCells);
    expect(host.querySelectorAll("table tr")).toHaveLength(3);
  });

  it.fails("reports an invalid table encoding instead of rendering replacement text (#6508)", async () => {
    await showEncodedTable([0xff, 0xfe, 0x61]);
    expect(host.querySelector('[role="alert"]')?.textContent).toContain("table encoding");
    expect(host.querySelector("table")).toBeNull();
  });
});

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

it("offers the PDF download when Safari 15.4 cannot preview it (#5860)", async () => {
  const agent = vi.spyOn(navigator, "userAgent", "get").mockReturnValue(
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/15.4 Safari/605.1.15",
  );
  const pdf = [
    "%PDF-1.4",
    "1 0 obj <</Type/Catalog/Pages 2 0 R>> endobj",
    "2 0 obj <</Type/Pages/Kids[3 0 R]/Count 1>> endobj",
    "3 0 obj <</Type/Page/Parent 2 0 R/MediaBox[0 0 300 200]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>> endobj",
    "4 0 obj <</Length 44>> stream",
    "BT /F1 24 Tf 40 100 Td (Hello PDF) Tj ET",
    "endstream endobj",
    "5 0 obj <</Type/Font/Subtype/Type1/BaseFont/Helvetica>> endobj",
    "trailer <</Root 1 0 R>>",
    "%%EOF",
    "",
  ].join("\n");
  const path = "/work/project/report.pdf";
  const server = new ScriptedServer({
    "fs/readFile": () => ({ dataBase64: btoa(pdf) }),
    "fs/watch": () => ({}),
    "fs/unwatch": () => ({}),
  });
  const createUrl = vi.spyOn(URL, "createObjectURL");
  try {
    await act(async () => root.render(<ArtifactView path={path} line={null} root="/work/project" client={server.client} listen={server.listen}
      editor={null} notice={() => {}} onMention={() => {}} onOpenFile={() => {}} />));
    expect(host.querySelector('[role="status"]')?.textContent ?? "").toContain("This browser cannot preview PDFs.");
    const link = host.querySelector<HTMLAnchorElement>("a[download]");
    expect(link?.download).toBe("report.pdf");
    expect(link?.href).toMatch(/^blob:/);
    const download = createUrl.mock.calls.map(([made]) => made as Blob).find((made) => made.type === "application/pdf")!;
    expect(await download.text()).toBe(pdf);
    expect(host.querySelector(".pdf-pages")).toBeNull();
  } finally {
    createUrl.mockRestore();
    agent.mockRestore();
  }
});
