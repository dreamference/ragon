// @vitest-environment happy-dom
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setAdminLocale } from "../../../i18n";
import { EnergyHistory } from "./EnergyPage";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let host: HTMLDivElement;
let root: Root;
beforeEach(() => { host = document.body.appendChild(document.createElement("div")); root = createRoot(host); });
afterEach(() => { act(() => root.unmount()); host.remove(); setAdminLocale("en"); });

const day = (iso: string) => Date.parse(`${iso}T00:00:00Z`) / 1000;

describe("the daily energy table sorted by day in a language that writes the day-month first", () => {
  it("orders the days by date, not by the text of the localised date", () => {
    setAdminLocale("de");
    const perDay = [day("2026-12-02"), day("2026-03-10"), day("2026-11-05")].map(d => ({ day: d, wh: 1 }));
    act(() => root.render(<EnergyHistory view={{ current: null, readings: [], perDay }} />));
    const button = host.querySelector<HTMLButtonElement>('[data-admin-control="energy-daily.sort.day"]')!;
    act(() => { button.click(); });
    const shown = [...host.querySelectorAll(".admin-energy-daily-table tbody th")].map(cell => cell.textContent);
    const expected = [day("2026-03-10"), day("2026-11-05"), day("2026-12-02")]
      .map(d => new Intl.DateTimeFormat("de", { dateStyle: "medium", timeZone: "UTC" }).format(new Date(d * 1000)));
    expect(shown).toEqual(expected);
  });
});
