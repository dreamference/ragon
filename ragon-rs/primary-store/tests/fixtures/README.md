These are hand-written stores with fictitious accounts and unusable credentials.

- `0.9.12-account` and `0.9.12-key` have the recorded primary and one entry.
- `0.9.11.1-single` has the single-entry format still accepted by that release.
- `0.9.11.1-two` has a selected entry and another primary, as written by the old switcher.
- `0.9.11.1-key` has a key under the selected primary. The key itself names no primary.

Tests copy these files into temporary homes. A test that needs a pin sets its own
file time and uses a stand-in for the proof, with no network or working credential.
