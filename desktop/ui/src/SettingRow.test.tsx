// The settings row shape (U43-U61): the card, one row, and the switch row that is a checkbox
// named by its title. Rendered to strings (react-dom/server), since the suite runs in node.

import { describe, expect, it } from "vitest";
import { renderToStaticMarkup } from "react-dom/server";

import { SettingCard, SettingRow, SwitchRow } from "./SettingRow";

function markup(element: Parameters<typeof renderToStaticMarkup>[0]): string {
  return renderToStaticMarkup(element);
}

describe("SettingCard", () => {
  it("renders a fieldset named by its title, with the title as an h4", () => {
    const out = markup(
      <SettingCard title="General">
        <SettingRow title="A row" />
      </SettingCard>,
    );
    expect(out).toContain('<fieldset class="setting-card" aria-label="General">');
    expect(out).toContain('<h4 class="setting-card-title">General</h4>');
  });

  it("draws the card without a title heading when there is none", () => {
    const out = markup(
      <SettingCard>
        <SettingRow title="A row" />
      </SettingCard>,
    );
    expect(out).toContain('<fieldset class="setting-card">');
    expect(out).not.toContain("<h4");
    expect(out).not.toContain("aria-label");
  });

  it("keeps the card class and adds a custom one", () => {
    const out = markup(
      <SettingCard title="General" className="mine">
        <SettingRow title="A row" />
      </SettingCard>,
    );
    expect(out).toContain('<fieldset class="setting-card mine"');
  });

  it("draws just the card class when none is given", () => {
    const out = markup(
      <SettingCard title="General">
        <SettingRow title="A row" />
      </SettingCard>,
    );
    expect(out).toContain('<fieldset class="setting-card" aria-label="General">');
    expect(out).not.toContain('class="setting-card ');
  });
});

describe("SettingRow", () => {
  it("renders its title and a control", () => {
    const out = markup(
      <SettingRow title="Sound">
        <button>on</button>
      </SettingRow>,
    );
    expect(out).toContain('<div class="setting-row">');
    expect(out).toContain('<span class="setting-title">Sound</span>');
    expect(out).toContain('<div class="setting-control"><button>on</button></div>');
  });

  it("leaves out the note and the control when they are absent", () => {
    const out = markup(<SettingRow title="Sound" />);
    expect(out).not.toContain("setting-note");
    expect(out).not.toContain("setting-control");
  });

  it("shows the note next to the title", () => {
    const out = markup(<SettingRow title="Sound" note="Chimes on done" />);
    expect(out).toContain('<span class="setting-note">Chimes on done</span>');
  });

  it("adds the stacked class and keeps it off otherwise", () => {
    expect(markup(<SettingRow title="Sound" stacked />)).toContain('<div class="setting-row stacked">');
    expect(markup(<SettingRow title="Sound" />)).toContain('<div class="setting-row">');
  });
});

describe("SwitchRow", () => {
  it("renders a checkbox named by the title", () => {
    const out = markup(<SwitchRow title="Chime" checked={false} onChange={() => {}} />);
    expect(out).toContain('<input type="checkbox" class="switch" aria-label="Chime"');
  });

  it("reflects checked and disabled", () => {
    const on = markup(<SwitchRow title="Chime" checked disabled onChange={() => {}} />);
    expect(on).toContain('checked=""');
    expect(on).toContain("disabled");
    const off = markup(<SwitchRow title="Chime" checked={false} onChange={() => {}} />);
    expect(off).not.toContain('checked=""');
    expect(off).not.toContain("disabled");
  });

  it("draws its note beside the title", () => {
    const out = markup(<SwitchRow title="Chime" note="On finish" checked={false} onChange={() => {}} />);
    expect(out).toContain('<span class="setting-note">On finish</span>');
  });
});
