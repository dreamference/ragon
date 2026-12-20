import { afterEach, describe, expect, it, vi } from "vitest";
import { downloadFile } from "./auditTransport";

describe("downloadFile", () => {
  afterEach(() => vi.unstubAllGlobals());

  function run(name: string) {
    const blobs: Blob[] = [];
    const link = { href: "", download: "", click: vi.fn() };
    vi.stubGlobal("URL", { createObjectURL: (blob: Blob) => { blobs.push(blob); return "blob:x"; }, revokeObjectURL: vi.fn() });
    vi.stubGlobal("document", { createElement: () => link });
    downloadFile(name, "a,b\n");
    return { blob: blobs[0], link };
  }

  it("labels a .csv export as CSV and any other export as NDJSON", () => {
    expect(run("audit.csv").blob.type).toBe("text/csv;charset=utf-8");
    expect(run("audit.ndjson").blob.type).toBe("application/x-ndjson");
  });

  it("names the download and clicks the link once", () => {
    const { link } = run("audit.csv");
    expect(link).toMatchObject({ href: "blob:x", download: "audit.csv" });
    expect(link.click).toHaveBeenCalledTimes(1);
  });
});
