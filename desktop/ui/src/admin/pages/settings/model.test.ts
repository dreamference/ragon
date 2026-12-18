import { describe, expect, it } from "vitest";
import { changes, rangeOf, refusal, type SettingField } from "./model";
import { settingsEn } from "./strings";

const intField: SettingField = { name: "numSchedulerSteps", kind: "int:1..64", value: 8, default: 8, help: "Steps.", restart: true };
const negativeField: SettingField = { name: "bias", kind: "int:-10..10", value: 0, default: 0, help: "Bias.", restart: false };
const boolField: SettingField = { name: "autofill", kind: "bool", value: false, default: false, help: "Autofill.", restart: false };

describe("rangeOf", () => {
  it("parses a positive int range", () => {
    expect(rangeOf("int:1..64")).toEqual([1, 64]);
  });

  it("parses a negative int range", () => {
    expect(rangeOf("int:-10..10")).toEqual([-10, 10]);
  });

  it("is null for bool", () => {
    expect(rangeOf("bool")).toBeNull();
  });
});

describe("refusal", () => {
  it("accepts valid booleans", () => {
    expect(refusal(boolField, true)).toBeNull();
    expect(refusal(boolField, false)).toBeNull();
  });

  it("accepts boundary integers", () => {
    expect(refusal(intField, 1)).toBeNull();
    expect(refusal(intField, 64)).toBeNull();
    expect(refusal(negativeField, -10)).toBeNull();
    expect(refusal(negativeField, 10)).toBeNull();
  });

  it("refuses floats", () => {
    expect(refusal(intField, 1.5)).toBe(settingsEn.outOfRange);
    expect(refusal(negativeField, -0.5)).toBe(settingsEn.outOfRange);
  });

  it("refuses out-of-range integers", () => {
    expect(refusal(intField, 0)).toBe(settingsEn.outOfRange);
    expect(refusal(intField, 65)).toBe(settingsEn.outOfRange);
    expect(refusal(negativeField, -11)).toBe(settingsEn.outOfRange);
    expect(refusal(negativeField, 11)).toBe(settingsEn.outOfRange);
  });

  it("refuses wrong types", () => {
    expect(refusal(intField, "8")).toBe(settingsEn.outOfRange);
    expect(refusal(intField, true)).toBe(settingsEn.outOfRange);
    expect(refusal(intField, null)).toBe(settingsEn.outOfRange);
    expect(refusal(boolField, 1)).toBe(settingsEn.outOfRange);
    expect(refusal(boolField, "yes")).toBe(settingsEn.outOfRange);
  });
});

describe("changes", () => {
  it("returns only modified fields", () => {
    expect(changes([intField, boolField], { numSchedulerSteps: 8, autofill: true, other: 1 })).toEqual({ autofill: true });
    expect(changes([intField, boolField], { numSchedulerSteps: 8, autofill: false })).toEqual({});
  });

  it("returns null when any draft is invalid", () => {
    expect(changes([intField, boolField], { numSchedulerSteps: 65, autofill: true })).toBeNull();
    expect(changes([intField, boolField], { numSchedulerSteps: 1, autofill: "yes" })).toBeNull();
    expect(changes([intField, negativeField], { numSchedulerSteps: 1, bias: 11 })).toBeNull();
  });
});
