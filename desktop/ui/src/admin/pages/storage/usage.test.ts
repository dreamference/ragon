import { describe, expect, it } from "vitest";
import type { AdminTransport, Result, StepUpRequired } from "../../transport";
import { cleanKinds, cleanRequest, formatBytes, parseUsage, readUsage, usageKinds, warningFor, type Usage } from "./usage";

const GB = 1e9;
const usage = (freeBytes: number, totalBytes: number): Usage =>
  ({ kinds: { models: 1, caches: 1, logs: 1, indexes: 1, sessions: 1 }, freeBytes, totalBytes });
const fieldsOf = (fields: Record<string, unknown>) => ({ summary: "ok", fields }) as Result;

describe("parseUsage", () => {
  it("reads a complete answer", () => {
    const parsed = parseUsage(fieldsOf({
      kinds: { models: 120 * GB, caches: 8 * GB, logs: 2 * GB, indexes: 5 * GB, sessions: 3 * GB },
      freeBytes: 400 * GB,
      totalBytes: 1000 * GB,
    }));
    expect(parsed).toEqual({
      kinds: { models: 120 * GB, caches: 8 * GB, logs: 2 * GB, indexes: 5 * GB, sessions: 3 * GB },
      freeBytes: 400 * GB,
      totalBytes: 1000 * GB,
    });
  });

  it("keeps the home reading when the system pair is partial or malformed", () => {
    const home = { kinds: usage(0, 0).kinds, freeBytes: 400 * GB, totalBytes: 1000 * GB };
    for (const pair of [
      { systemFreeBytes: 4 * GB },
      { systemTotalBytes: 100 * GB },
      { systemFreeBytes: "4 GB", systemTotalBytes: 100 * GB },
      { systemFreeBytes: 200 * GB, systemTotalBytes: 100 * GB },
    ]) expect(parseUsage(fieldsOf({ ...home, ...pair }))).toStrictEqual(home);
  });

  it("refuses a missing kind", () => {
    for (const kind of usageKinds) {
      const kinds = { models: 1, caches: 1, logs: 1, indexes: 1, sessions: 1 };
      delete kinds[kind];
      expect(parseUsage(fieldsOf({ kinds, freeBytes: 100, totalBytes: 1000 }))).toBeUndefined();
    }
  });

  it("refuses negative or NaN sizes", () => {
    for (const bad of [-1, Number.NaN, Infinity, "8 GB", null]) {
      expect(parseUsage(fieldsOf({ kinds: { ...usage(100, 1000).kinds, models: bad }, freeBytes: 100, totalBytes: 1000 }))).toBeUndefined();
      expect(parseUsage(fieldsOf({ kinds: usage(100, 1000).kinds, freeBytes: bad, totalBytes: 1000 }))).toBeUndefined();
      expect(parseUsage(fieldsOf({ kinds: usage(100, 1000).kinds, freeBytes: 100, totalBytes: bad }))).toBeUndefined();
    }
  });

  it("refuses totalBytes === 0", () => {
    expect(parseUsage(fieldsOf({ kinds: usage(0, 0).kinds, freeBytes: 0, totalBytes: 0 }))).toBeUndefined();
  });

  it("refuses freeBytes > totalBytes", () => {
    expect(parseUsage(fieldsOf({ kinds: usage(0, 0).kinds, freeBytes: 1000, totalBytes: 100 }))).toBeUndefined();
  });
});

describe("warningFor", () => {
  it("is low at 5% or under, or 10 GB free or under", () => {
    expect(warningFor(usage(5 * GB, 100 * GB))).toBe("low");
    expect(warningFor(usage(0.5 * GB, 100 * GB))).toBe("low");
    expect(warningFor(usage(10 * GB, 100 * GB))).toBe("low");
    expect(warningFor(usage(10 * GB, 50 * GB))).toBe("low");
  });

  it("is near at 15% or under, or 50 GB free or under", () => {
    expect(warningFor(usage(15 * GB, 100 * GB))).toBe("near");
    expect(warningFor(usage(20 * GB, 100 * GB))).toBe("near");
    expect(warningFor(usage(30 * GB, 400 * GB))).toBe("near");
  });

  it("is none otherwise", () => {
    expect(warningFor(usage(300 * GB, 1000 * GB))).toBe("none");
  });
});

describe("formatBytes", () => {
  it("renders across B/KB/MB/GB/TB", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(999)).toBe("999 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(2.5e6)).toBe("2.5 MB");
    expect(formatBytes(3 * GB)).toBe("3.0 GB");
    expect(formatBytes(2e12)).toBe("2.0 TB");
    expect(formatBytes(5e15)).toBe("5000.0 TB");
  });
});

describe("cleanRequest", () => {
  it("builds one for each safe kind", () => {
    for (const kind of cleanKinds) {
      expect(cleanRequest("node-1", kind)).toEqual({ node: "node-1", action: "storage.clean", inputs: { node: "node-1", kind } });
    }
  });

  it("throws on every user-data kind", () => {
    for (const kind of usageKinds.filter(kind => !(cleanKinds as readonly string[]).includes(kind))) {
      expect(() => cleanRequest("node-1", kind as unknown as typeof cleanKinds[number])).toThrow("not a clean-up kind");
    }
    expect(() => cleanRequest("node-1", "user documents" as unknown as typeof cleanKinds[number])).toThrow("not a clean-up kind");
  });
});

describe("readUsage", () => {
  it("passes the usage request to the transport and parses the answer", async () => {
    const calls: unknown[] = [];
    const answer = fieldsOf({
      kinds: { models: 1, caches: 1, logs: 1, indexes: 1, sessions: 1 },
      freeBytes: 400 * GB,
      totalBytes: 1000 * GB,
    });
    const transport: AdminTransport = {
      ...({} as AdminTransport),
      async run(request) {
        calls.push(request);
        return answer;
      },
    } as AdminTransport;
    const used = await readUsage(transport, "node-1");
    expect(calls).toEqual([{ node: "node-1", action: "storage.usage", inputs: { node: "node-1" } }]);
    expect(used?.freeBytes).toBe(400 * GB);
  });

  it("returns undefined for a step-up answer", async () => {
    const stepUp = { stepUp: "required", risk: "risky" as const } as StepUpRequired;
    const transport = { run: async (): Promise<Result | StepUpRequired> => stepUp } as unknown as AdminTransport;
    expect(await readUsage(transport, "node-1")).toBeUndefined();
  });
});
