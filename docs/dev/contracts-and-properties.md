# Runtime contracts and property-based tests

The move is gradual (tracker #7362). A property is a test that states one invariant in one sentence and lets a
library (Hypothesis, fast-check, proptest) try many inputs against it. The libraries are development
dependencies only: nothing here ships in a release.

## When a property is required

- A repair of a bug in a function on the ranked list of #7362 adds a property that would have caught it, beside
  the regression test every repair carries.
- From 0.9.14: every new parser, state machine and normaliser carries one.
- Otherwise it is welcome wherever the inputs are too many to list: parse and render round trips, "the same
  answer for every spelling", "nothing else changes", "fail closed unless the answer is well formed".

## Where they are

| Language | File | Settings |
| --- | --- | --- |
| Python | `tests/test_properties*.py` | `tests/property_settings.py`: decorate each test with `PROPERTY` |
| TypeScript | none yet: fast-check waits for the dependency approval (`scripts/dependency_counts.py`) | a fixed seed, as below |
| Rust | `ragon-web-rs/tests/properties_*.rs` | its `config()` |

proptest goes only into a crate with its own lockfile that the Codex export does not build. A crate of
`ragon-rs/` would put the library into `codex-patches/Cargo.lock`; those crates wait until the owner asks for it.
Versions are pinned (`setup.py`'s `dev` extra, the lockfiles): the same seed gives the same inputs only with the
same version.

## The release run: same examples every time

A fixed seed and a bounded count: Hypothesis 100 examples with `derandomize`, fast-check 100 runs with seed 7362,
proptest 256 cases with seed 7362. No property may take more than a few seconds; one that does gets fewer
examples or cheaper inputs.

## The wide search

`RAGON_PROPERTY_SEARCH=wide` asks for new inputs on every run: Hypothesis 5000 examples, fast-check 5000 runs,
proptest 100,000 cases. It belongs to the nightly suite, not to the release suite.

## A nightly failure becomes a fixed case

1. Keep the failing input the run prints (Hypothesis: the falsifying example; fast-check: seed, path and
   counterexample; proptest: the minimal failing input).
2. Search the tracker, then file the fault with that input. Security faults follow the rules for security bugs.
3. Add the input to the test as a fixed case: `@example(...)` in Python, `examples` in fast-check's settings, a
   named `#[test]` in Rust. It then runs in every release run, whatever the seed.
4. Until the repair, mark it as [a failing test for an open bug](testing.md#a-failing-test-for-an-open-bug). If
   the rest of the property still holds, split it: the passing property leaves the faulty inputs out by a named
   filter, and a second, expected-to-fail one states the full invariant. The repair removes both the filter and
   the mark.

## Contracts: on the outside of the function

- A precondition or postcondition is syntax on the function, not an assertion in its body, so that a parser can
  strip every body and keep the specification: `@require` and `@ensure` in Python, `#[requires]` and
  `#[ensures]` in Rust, JSDoc `@requires` and `@ensures` with a validator at the boundary in TypeScript.
- What runs these forms (a library, or a small one of our own) is not chosen yet; #7362 evaluates it. Until then
  nothing is enforced in 0.9.13, and no contract library is added without the owner's decision.
- A check at a boundary (a file, the network, a command line, another process) is ordinary code that stays in
  release builds (Python's `-O` removes `assert`) and tells the user in a plain message what was wrong and what
  to do.
- A failed internal contract is a bug report, never the message a user is meant to act on.
- A contract never replaces a user-facing error, and never changes what a security check decides: fail closed.

## The ranked list

The twenty functions and boundaries that gain most, by the bugs filed against them in the 30 days before
2027-01-02 (the counts and the way a bug was linked to a function are in the job's report on #7362). The order
is a snapshot; a repair on any of them adds a property.

| # | Function or boundary | Where | Property |
| --- | --- | --- | --- |
| 1 | Update: version comparison and the update state machine | `ragon-rs/src/update.rs`, `ragon-rs/update-rollback/` | |
| 2 | The primary's address and node record | `node_locator.rs` (both copies) | yes |
| 3 | Served model, model server address and port | `ModelMatrixRegistry.key_for_served_id`, the launcher, `PortTransition` | served model |
| 4 | Text and approval framing of the messenger bridges | `ragon-rs/chat/`, `ragon-rs/signal/` | |
| 5 | Air-gap level and policy files | `AirgappedResolver`, `ragon-rs/airgapped/` | Python reader |
| 6 | `config.toml` read and rewrite | the launcher and its `hold_user_config` | |
| 7 | Release check suites: selection and verdict | `scripts/release_check_suites.py` | verdict |
| 8 | One spelling of a source address | `AccountsSource.address`, `ClusterDoor.address` | yes |
| 9 | Git status and diff parsing | `desktop/electron/src/git.ts` | |
| 10 | Automation TOML read and patch | `desktop/electron/src/automations.ts` | |
| 11 | One folder, one path key | `desktop/electron/src/platform.ts` | |
| 12 | Hand-off transfer file | `desktop/electron/src/handoff.ts` | |
| 13 | Quiet hours and schedule windows | `BackgroundQuietHours`, Admin | reader |
| 14 | The sign-in address rule (#6951) | accounts issuer checks | |
| 15 | Command-line pass-through to `ragon` | `ragon-rs/src/lib.rs`, `ragon-admin run` | |
| 16 | Web search and fetch addresses | `ragon-web-rs/` | |
| 17 | Model gate door line and routing | `ModelGateDoor.parse`, the router | door line |
| 18 | Admin job records | `dreamference/admin/jobs.py`, `job_units.py`, the native runner | |
| 19 | `dreamference.toml` load and save | `ConfigFileStorageManager` | yes |
| 20 | Redaction of secrets in logs | `LogRedactor`, `ragon-rs/masking/` | known token shapes |
