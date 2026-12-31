// Settings › Profile and Personalization (DESKTOP_PARITY §2.15): statistics read from scratch session
// files, never the real ones, and the personal AGENTS.md.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { describe, expect, it, vi } from "vitest";

import { skipWithoutLinks } from "./symlink-support";
import { insights, lastTotal, readPersonal, startedAt, streaks, writePersonal } from "./insights";

const token = (total: number) => JSON.stringify({ type: "event_msg", payload: { type: "token_count", info: { total_token_usage: { input_tokens: total, total_tokens: total } } } });

function session(home: string, day: string, time: string, totals: number[], minutes: number): void {
  const [y, m, d] = day.split("-");
  const dir = path.join(home, "sessions", y, m, d);
  fs.mkdirSync(dir, { recursive: true });
  const file = path.join(dir, `rollout-${day}T${time}-0199aaaa-bbbb.jsonl`);
  fs.writeFileSync(file, totals.map(token).join("\n") + "\n");
  const start = startedAt(path.basename(file)) as number;
  fs.utimesSync(file, new Date(start + minutes * 60_000), new Date(start + minutes * 60_000));
}

describe("the profile's statistics", () => {
  it("count sessions, tokens, the peak day, streaks and the longest session from the files' ends", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-insights-"));
    session(home, "2015-10-14", "09-00-00", [100, 1500], 30);
    session(home, "2015-10-15", "10-00-00", [4000], 95);
    session(home, "2015-10-16", "11-00-00", [200], 5);
    session(home, "2015-10-16", "15-00-00", [300], 10);
    session(home, "2015-10-01", "08-00-00", [50], 1);
    const result = insights(home, Date.parse("2015-10-16T18:00:00"));
    expect(result).toMatchObject({ sessions: 5, days: 4, lifetimeTokens: 6050, peakDay: { day: "2015-10-15", tokens: 4000 }, currentStreak: 3, longestStreak: 3 });
    expect(result.longestSession?.minutes).toBe(95);
    expect(lastTotal(`${token(7)}\n${token(9)}\n`)).toBe(9);
    expect(streaks(["2015-10-10", "2015-10-11"], "2015-10-12")).toEqual({ current: 2, longest: 2 });
    expect(streaks(["2015-10-10"], "2015-10-12")).toEqual({ current: 0, longest: 1 });
    expect(insights(path.join(home, "none")).sessions).toBe(0);
  });

  it("received_handoff_and_native_rollout_use_correct_local_day (bug #5809)", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-insights-handoff-"));
    vi.stubEnv("TZ", "Etc/GMT+8");
    try {
      session(home, "2026-01-01", "22-00-00", [100], 5);
      const dir = path.join(home, "sessions", "2026", "01", "02");
      fs.mkdirSync(dir, { recursive: true });
      const name = "rollout-2026-01-02T07-55-00-12345678-9abc-4def-8123-456789abcdef.jsonl";
      const file = path.join(dir, name);
      fs.writeFileSync(file, token(900) + "\n");
      const finished = new Date("2026-01-02T08:05:00Z");
      fs.utimesSync(file, finished, finished);
      expect(insights(home, finished.getTime())).toMatchObject({
        sessions: 2,
        days: 1,
        peakDay: { day: "2026-01-01", tokens: 1000 },
        longestSession: { file: name, minutes: 10 },
      });
    } finally {
      vi.unstubAllEnvs();
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("#6350 reports an existing personal file that cannot be read", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-personal-unreadable-"));
    const file = path.join(home, "AGENTS.md");
    try {
      fs.mkdirSync(file);
      expect(() => readPersonal(home)).toThrow();
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("bug #6355: refuses to replace linked personal instructions", (context) => {
    skipWithoutLinks(context);
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-personal-link-"));
    const file = path.join(home, "AGENTS.md");
    const target = path.join(home, "instructions.md");
    try {
      fs.writeFileSync(target, "Existing instructions.\n");
      fs.symlinkSync(target, file);
      expect(() => writePersonal(home, "Replacement instructions.\n", readPersonal(home).version)).toThrow("symbolic link");
      expect(fs.lstatSync(file).isSymbolicLink()).toBe(true);
      expect(fs.readFileSync(target, "utf8")).toBe("Existing instructions.\n");
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  it("read and write the personal AGENTS.md", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-personal-"));
    const none = readPersonal(home);
    expect(none.text).toBe("");
    expect(writePersonal(home, "Answer in British English.\n", none.version)).toBeNull();
    expect(readPersonal(home).text).toBe("Answer in British English.\n");
    expect(() => writePersonal(home, 42, readPersonal(home).version)).toThrow("at most 256 KB");
  });

  it("bug #6543: refuse a save over a file made, removed or changed in bytes the text does not show", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-personal-changed-"));
    const file = path.join(home, "AGENTS.md");
    try {
      const none = readPersonal(home);
      fs.writeFileSync(file, Buffer.from([0x61, 0xff]));
      expect(writePersonal(home, "Edited.\n", none.version)).toBe("changed");
      const shown = readPersonal(home);
      fs.writeFileSync(file, Buffer.from([0x61, 0xfe]));
      expect(readPersonal(home).text).toBe(shown.text);
      expect(writePersonal(home, "Edited.\n", shown.version)).toBe("changed");
      expect([...fs.readFileSync(file)]).toEqual([0x61, 0xfe]);
      fs.rmSync(file);
      expect(writePersonal(home, "Edited.\n", shown.version)).toBe("changed");
      expect(fs.readdirSync(home)).toEqual([]);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("the profile's token count against a real rollout", () => {
  const fixture = path.resolve(__dirname, "../../../ragon-rs/vectors/desktop/rollout-token-count.jsonl");
  const real = fs.readFileSync(fixture, "utf8");

  it("reads the last total of the real lines, also from a tail that starts inside a line", () => {
    const [first, second, last] = real.trimEnd().split("\n");
    expect(lastTotal(real)).toBe(144);
    expect(lastTotal(first + "\n")).toBe(47);
    expect(lastTotal(second.slice(40) + "\n" + last + "\n")).toBe(144);
    expect(lastTotal("")).toBe(0);
  });

  it("counts a real session whose latest usage has a nested breakdown before total_tokens", () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "ragon-insights-real-"));
    try {
      const dir = path.join(home, "sessions", "2026", "12", "22");
      fs.mkdirSync(dir, { recursive: true });
      const lines = real.trimEnd().split("\n");
      const event = JSON.parse(lines[lines.length - 1]);
      event.payload.info.total_token_usage = {
        breakdown: { cached: 0 },
        ...event.payload.info.total_token_usage,
      };
      lines[lines.length - 1] = JSON.stringify(event);
      fs.writeFileSync(path.join(dir, "rollout-2026-12-22T02-29-00-fixture.jsonl"), lines.join("\n") + "\n");
      expect(insights(home, Date.parse("2026-12-22T12:00:00")).lifetimeTokens).toBe(144);
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });
});
