# Logging vectors

One set, read by every writer: `components.txt`, `line.re`, `secrets.txt` and the cases under `redact/*.json`.
A case is `{ name, level, component, message, fields: [{ type, key, value }], env: { home, host, user, salt }, expected }`;
`expected` is the whole line without its timestamp.

Readers: the Python writer (`tests/test_logging_writer.py`) and the Rust crate (`ragon-rs/log/tests/logging_vectors.rs`)
run every case byte for byte; `tests/test_log_vectors.py`
and `ragon-rs/src/log_vectors.rs` check the shape of every file and every case against `line.re`.

`content-free.json` holds the lines while `[features] telemetry` is on: `fields`, cases as above without `env`, and
`lines`, each `allowed` or not. `tests/test_log_content_free.py` and `ragon-rs/log/tests/content_free.rs` run them.

`drop-reports.json` holds what a telemetry producer before the OTLP form tells the writer about the records it lost.
`totals` are whole reports and the `new` ones name no producer; the store (`ragon-rs/telemetry-store/tests/receiver_life.rs`)
counts both, and each of `refused` as one invalid record.

`telemetry-otlp-v1.json` holds the telemetry records as OTLP JSON. `records` and `dropped` are whole messages of a sender,
beside the record in the form it had before and the numbers of the report; a sender writes exactly these, a receiver reads
them in any order of keys, attributes and points and refuses each of `refused` (a payload that is text is sent as it
stands). `clamped` are records with a number over 2^63 - 1, the largest of OTLP, and the
message that a sender writes for them: that number is there instead. `lines` are lines of a stored file, a batch each.
Readers: `ragon-rs/log/tests/telemetry_otlp.rs`, and what each sender puts on its socket: the Rust producer
(`ragon-rs/log/tests/telemetry.rs`), the Python one (`tests/test_telemetry_producer.py`) and the desktop app's
(`desktop/electron/src/telemetry.test.ts`).

## Open: cases the writers do not yet agree with

An earlier draft of these cases pinned choices that the Python writer does not make, so they are left out until the
spec settles them: a value of the wrong type written `[invalid]` (the writer writes `[number]`, `[id]`, `[version]`);
a `path` outside Ragon's folders written `[path]`; a lone field over 4 KiB dropped whole; a credential after a header
name written as one `[secret]` including trailing text; a bare `ratio` kept as a number; and `size_of` fields.
