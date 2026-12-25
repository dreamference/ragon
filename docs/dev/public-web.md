# The page on the internet: developer note

The user's page is [nodes/public-page.md](../nodes/public-page.md). The specification is
`specs/DREAMFERENCE_RAGON_PUBLIC_WEB.md`.

## Where the code is

- `dreamference/remote/remote_public_*.py`: the commands, the relay box's route, the tunnel, the
  certificate, the renewal timer and the notices.
- `ragon-rs/web/src/public*.rs`: the public listeners, the sign-in in front of the server and the
  certificate warning.

## The switch

`[features] public_web` in the user's `config.toml`, off by default
(`NodeSettings.public_web()`). `setup` and `enable` refuse without it. Turning it off does not close
a page that is on; `disable` does. Windows alone reads it again when the web server starts
(`ragon-rs/web/src/public_restart.rs`).

## The acceptance

`PublicWebFirstNotice.record_line` stores one hash over both texts, `RISK_PARAGRAPH` and
`CERTIFICATE_RISK`. A change to either one asks the admin again. `disable --forget` keeps it.

Both texts are quoted word for word on the user's page; `tests/test_public_web_docs.py` fails when
they differ.
