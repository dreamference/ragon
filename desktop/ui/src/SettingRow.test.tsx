// SettingCard, SettingRow and SwitchRow: the settings page's one row shape.
import { isValidElement, type ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import { SettingCard, SettingRow, SwitchRow } from "./SettingRow";

type InputProps = { type: string; checked: boolean; disabled?: boolean; "aria-label": string; onChange: (event: { target: { checked: boolean } }) => void };

/** The checkbox element SwitchRow hands to SettingRow, found without a DOM. */
function switchInput(props: Parameters<typeof SwitchRow>[0]): ReactElement<InputProps> {
  let row!: ReactElement<{ children: unknown }>;
  // Called while something renders: SwitchRow names its note with a hook.
  const Probe = () => { row = SwitchRow(props) as typeof row; return null; };
  renderToStaticMarkup(<Probe />);
  expect(isValidElement(row)).toBe(true);
  const input = row.props.children as ReactElement<InputProps>;
  expect(isValidElement(input)).toBe(true);
  return input;
}

describe("SettingCard", () => {
  it("renders a labelled fieldset with a title and a custom class", () => {
    const html = renderToStaticMarkup(
      <SettingCard title="General" className="extra">
        <span>child</span>
      </SettingCard>,
    );
    expect(html).toContain('<fieldset class="setting-card extra" aria-label="General">');
    expect(html).toContain('<h4 class="setting-card-title">General</h4>');
    expect(html).toContain('<div class="setting-rows"><span>child</span></div>');
  });

  it("omits the heading, the label and the extra class when none are given", () => {
    const html = renderToStaticMarkup(<SettingCard>body</SettingCard>);
    expect(html).toContain('<fieldset class="setting-card">');
    expect(html).not.toContain("aria-label");
    expect(html).not.toContain("<h4");
  });
});

describe("SettingRow", () => {
  it("renders the title, the note and the control", () => {
    const html = renderToStaticMarkup(
      <SettingRow title="Theme" note="Pick one">
        <button type="button">go</button>
      </SettingRow>,
    );
    expect(html).toContain('<div class="setting-row">');
    expect(html).toContain('<span class="setting-title">Theme</span>');
    expect(html).toContain('<span class="setting-note">Pick one</span>');
    expect(html).toContain('<div class="setting-control"><button type="button">go</button></div>');
  });

  it("omits the note and the control wrapper when absent, and adds stacked", () => {
    const html = renderToStaticMarkup(<SettingRow title="Bare" stacked />);
    expect(html).toContain('<div class="setting-row stacked">');
    expect(html).not.toContain("setting-note");
    expect(html).not.toContain("setting-control");
  });
});

describe("SwitchRow", () => {
  it("renders a checkbox named by the title and reflects checked and disabled", () => {
    const html = renderToStaticMarkup(<SwitchRow title="Notify" note="Tell me" checked disabled onChange={() => {}} />);
    expect(html).toContain('type="checkbox"');
    expect(html).toContain('aria-label="Notify"');
    expect(html).toContain('checked=""');
    expect(html).toContain('disabled=""');
    const note = /<span id="([^"]+)" class="setting-note">Tell me<\/span>/.exec(html);
    expect(note).not.toBeNull();
    expect(html).toContain(`aria-describedby="${note![1]}"`);

    const off = renderToStaticMarkup(<SwitchRow title="Notify" checked={false} onChange={() => {}} />);
    expect(off).not.toContain("checked");
    expect(off).not.toContain("disabled");
    expect(off).not.toContain("aria-describedby");
  });

  it("forwards event.target.checked to onChange", () => {
    const onChange = vi.fn();
    const input = switchInput({ title: "Notify", checked: false, onChange });
    expect(input.props.type).toBe("checkbox");
    expect(input.props["aria-label"]).toBe("Notify");
    input.props.onChange({ target: { checked: true } });
    expect(onChange).toHaveBeenLastCalledWith(true);
    input.props.onChange({ target: { checked: false } });
    expect(onChange).toHaveBeenLastCalledWith(false);
    expect(onChange).toHaveBeenCalledTimes(2);
  });
});
