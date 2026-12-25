import { describe, expect, it } from "vitest";

import zlib from "node:zlib";

import { makeZip, manifestText } from "./test-zip";

interface Parsed {
  name: string;
  method: number;
  flags: number;
  size: number;
  mode: number;
}

function parse(zip: Buffer): { entries: Parsed[]; count: number; bodies: Buffer[] } {
  const end = zip.lastIndexOf(Buffer.from([0x50, 0x4b, 0x05, 0x06]));
  const count = zip.readUInt16LE(end + 10);
  let at = zip.readUInt32LE(end + 16);
  const entries: Parsed[] = [];
  const bodies: Buffer[] = [];
  for (let i = 0; i < count; i++) {
    expect(zip.readUInt32LE(at)).toBe(0x02014b50);
    const nameLength = zip.readUInt16LE(at + 28);
    const method = zip.readUInt16LE(at + 10);
    const packed = zip.readUInt32LE(at + 20);
    const local = zip.readUInt32LE(at + 42);
    const start = local + 30 + zip.readUInt16LE(local + 26);
    bodies.push(zip.subarray(start, start + packed));
    entries.push({
      name: zip.toString("utf8", at + 46, at + 46 + nameLength),
      method,
      flags: zip.readUInt16LE(at + 8),
      size: zip.readUInt32LE(at + 24),
      mode: zip.readUInt32LE(at + 38) >>> 16,
    });
    at += 46 + nameLength;
  }
  return { entries, count, bodies };
}

describe("makeZip", () => {
  it("writes an empty archive as only the end record", () => {
    const zip = makeZip([]);
    expect(zip.length).toBe(22);
    expect(parse(zip).count).toBe(0);
  });

  it("deflates files by default and round-trips the data", () => {
    const { entries, bodies } = parse(makeZip([{ name: "a.txt", data: "hello hello hello" }]));
    expect(entries[0]).toMatchObject({ name: "a.txt", method: 8, size: 17, mode: 0o100644 });
    expect(zlib.inflateRawSync(bodies[0]).toString()).toBe("hello hello hello");
  });

  it("stores the data when deflate is false", () => {
    const { entries, bodies } = parse(makeZip([{ name: "b.bin", data: Buffer.from([1, 2, 3]), deflate: false }]));
    expect(entries[0].method).toBe(0);
    expect([...bodies[0]]).toEqual([1, 2, 3]);
  });

  it("marks a folder name as a stored folder with directory mode", () => {
    const { entries, bodies } = parse(makeZip([{ name: "dir/" }]));
    expect(entries[0]).toMatchObject({ name: "dir/", method: 0, size: 0, mode: 0o040755 });
    expect(bodies[0].length).toBe(0);
  });

  it("sets the utf8 flag and keeps non-ascii names", () => {
    const { entries } = parse(makeZip([{ name: "dossier/é.txt", data: "x" }]));
    expect(entries[0].name).toBe("dossier/é.txt");
    expect(entries[0].flags & 0x800).toBe(0x800);
  });

  it("lets a test lie about mode, size, method and flags", () => {
    const { entries } = parse(makeZip([{ name: "l", mode: 0o120777, size: 999, method: 99, flags: 1 }]));
    expect(entries[0]).toMatchObject({ mode: 0o120777, size: 999, method: 99 });
    expect(entries[0].flags).toBe(0x801);
  });

  it("keeps the order and offsets of several entries", () => {
    const { entries, bodies } = parse(makeZip([{ name: "one", data: "1" }, { name: "two", data: "22" }]));
    expect(entries.map((e) => e.name)).toEqual(["one", "two"]);
    expect(zlib.inflateRawSync(bodies[1]).toString()).toBe("22");
  });

  it("appends the signature block after the archive", () => {
    const plain = makeZip([{ name: "a", data: "x" }]);
    const signed = makeZip([{ name: "a", data: "x" }], Buffer.from("sig"));
    expect(signed.subarray(0, plain.length).equals(plain)).toBe(true);
    const tail = signed.subarray(plain.length);
    expect(tail.toString("latin1", 0, 11)).toBe("MCPB_SIG_V1");
    expect(tail.readUInt32LE(11)).toBe(3);
    expect(tail.toString("latin1", 15, 18)).toBe("sig");
    expect(tail.toString("latin1", 18)).toBe("MCPB_SIG_END");
  });
});

describe("manifestText", () => {
  it("is JSON with a node server and user config", () => {
    const manifest = JSON.parse(manifestText()) as Record<string, unknown>;
    expect(manifest.manifest_version).toBe("0.3");
    expect(manifest.name).toBe("notes-search");
    expect(Object.keys(manifest.user_config as object)).toEqual(["root", "token", "limit"]);
  });

  it("merges extra keys over the defaults", () => {
    const manifest = JSON.parse(manifestText({ name: "other", extra_key: 1 })) as Record<string, unknown>;
    expect(manifest.name).toBe("other");
    expect(manifest.extra_key).toBe(1);
    expect(manifest.version).toBe("1.2.0");
  });
});
