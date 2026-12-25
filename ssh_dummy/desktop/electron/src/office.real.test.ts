// TG28-1: exercise officePreview with real bubblewrap and LibreOffice on Linux.
// From desktop/electron: RAGON_REQUIRE_REAL=1 npx vitest run src/office.real.test.ts
// The opt-in requires both binaries on PATH and a working bubblewrap user namespace.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it } from "vitest";

import { findOffice, officePreview, onPath } from "./office";
import { requireReal } from "./real-ragon";

// A one-paragraph Word document (a zip of three parts), made once with Python's zipfile.
const DOCX = "UEsDBBQAAAAIAN0YlF3MVIwQ4AAAAJwBAAATAAAAW0NvbnRlbnRfVHlwZXNdLnhtbH2Qy07DMBBFf8XyFsUTukAIJekCyhJYlA+w7Eli4Zc8bil/z6QtXaDC0r6PM7rd+hC82GMhl2Ivb1UrBUaTrItTL9+3z829XA/d9isjCbZG6uVca34AIDNj0KRSxsjKmErQlZ9lgqzNh54QVm17BybFirE2demQQ/eEo975KjYH/j5hC3qS4vFkXFi91Dl7Z3RlHfbR/qI0Z4Li5NFDs8t0wwYJVwmL8jfgnHvlHYqzKN50qS86sAs+U7Fgk9kFTqr/a67cmcbRGbzkl7ZckkEiHjh4dVGCdvHnfjjOPXwDUEsDBBQAAAAIAN0YlF02V97cogAAABgBAAALAAAAX3JlbHMvLnJlbHONzzsOwjAMBuCrRN6pCwNCqGkXhNQVlQNEiZtGNA8l4XV7MjBQxMBo+/dnuekedmY3isl4x2Fd1cDISa+M0xzOw3G1g65tTjSLXBJpMiGxsuIShynnsEdMciIrUuUDuTIZfbQilzJqDEJehCbc1PUW46cBS5P1ikPs1RrY8Az0j+3H0Ug6eHm15PKPE1+JIouoKXO4+6hQvdtVYQHbBhcvti9QSwMEFAAAAAgA3RiUXa2Ln+mbAAAAzQAAABEAAAB3b3JkL2RvY3VtZW50LnhtbEWOzQ7CIBCEX4Vwt1QPxjT9ufkARh8AYduSFJYstNS3F+rByzfZzOxk2mG3C9uAgkHX8XNVcwZOoTZu6vjreT/d+NC3qdGoVgsuspx3oUkdn2P0jRBBzWBlqNCDy96IZGXMJ00iIWlPqCCEXGcXcanrq7DSOF4q36g/RX0BFcT+ISd0zBNsBhIbzR5XglYUq5AO+oO/d/Gf1n8BUEsBAhQDFAAAAAgA3RiUXcxUjBDgAAAAnAEAABMAAAAAAAAAAAAAAIABAAAAAFtDb250ZW50X1R5cGVzXS54bWxQSwECFAMUAAAACADdGJRdNlfe3KIAAAAYAQAACwAAAAAAAAAAAAAAgAERAQAAX3JlbHMvLnJlbHNQSwECFAMUAAAACADdGJRdrYuf6ZsAAADNAAAAEQAAAAAAAAAAAAAAgAHcAQAAd29yZC9kb2N1bWVudC54bWxQSwUGAAAAAAMAAwC5AAAApgIAAAAA";

describe.skipIf(!requireReal())("office previews with the real LibreOffice in the real bubblewrap", () => {
  it("converts a .docx to a PDF", async () => {
    // Pass only PATH so a stand-in from RAGON_SOFFICE cannot satisfy this test.
    const env = { PATH: process.env.PATH };
    if (process.platform !== "linux" || !findOffice(env) || !onPath(["bwrap"], env)) {
      throw new Error("Office preview QA requires Linux with LibreOffice and bubblewrap on PATH");
    }
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "office-real-"));
    const file = path.join(dir, "Report One.docx");
    try {
      fs.writeFileSync(file, Buffer.from(DOCX, "base64"));
      const answer = await officePreview(file, env);
      expect(answer, JSON.stringify(answer)).toHaveProperty("pdf");
      const pdf = Buffer.from((answer as { pdf: string }).pdf, "base64");
      expect(pdf.subarray(0, 5).toString()).toBe("%PDF-");
      expect(pdf.length).toBeGreaterThan(1000);
      expect(pdf.subarray(-1024).toString("latin1")).toContain("%%EOF");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }, 120_000);
});
