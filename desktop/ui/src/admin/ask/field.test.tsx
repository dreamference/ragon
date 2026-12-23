// A page-only field of the shell's confirmation (a secret or an upload the trusted page asks for) has no Ask anchor:
// `Field` takes `anchor` as optional, so such a field renders, and type-checks, without one (rel11/ask-ui-panel).
import { createElement as h } from "react";
import { renderToStaticMarkup as render } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Field } from "../ActionForm";

describe("Field", () => {
  it("renders without an Ask anchor", () => {
    const html = render(h(Field, { kind: "secret", label: "Passphrase", value: undefined, picks: () => [], update: () => undefined }));
    expect(html).toContain('type="password"');
    expect(html).not.toContain("data-ask-id");
  });

  it("keeps the anchor it is given", () => {
    const html = render(h(Field, { kind: "text", label: "Name", value: "ana", picks: () => [], update: () => undefined,
      anchor: { "data-ask-page": "accounts", "data-ask-id": "node.user.invite.name" } }));
    expect(html).toContain('data-ask-id="node.user.invite.name"');
  });
});
