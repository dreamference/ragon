# Public web (planned for 0.9.11)

Design: `specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md`. Nothing here changes 0.9.10.

## Where the code is

- `dreamference/remote/remote_public_web_first_notice.py`: the notice, its risk paragraph, the typed
  confirmation and the acceptance record (PW-54, PW-67, PW-68).
- `dreamference/remote/remote_public_web_admin.py`: `ragon-admin web public enable|disable|status|renew`.
- `dreamference/remote/remote_public_web_rules.py`: renewal, warning and expiry levels (PW-23, PW-24).
- `ragon-rs/web/src/public_*.rs`: the listener, sign-in, session store, limits and wiring.

## The text that is compared

`RISK_PARAGRAPH` and `CERTIFICATE_RISK` appear character for character in the spec (the first), the
notice and `docs/nodes/public-page.md`. `tests/test_public_web_docs.py` compares them; change all places
together. The acceptance file holds one hash over both texts (`PublicWebFirstNotice.digest`), so a change
of either one makes the next `enable` ask the admin again; `disable --forget` does not touch it.

## The owner's steps

These need the owner's accounts and boxes and are not done by code: the project's subdomain service and
domain, the relay box's deployment and its units, a live certificate, the Windows and macOS serving
paths on real machines, and the hard security review gate (PW13). Each is a later box row; the unit and
conformance tests run against stand-ins.
