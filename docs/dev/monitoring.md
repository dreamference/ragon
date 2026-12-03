# Fleet monitoring: the messages

What the phone is told when a critical component of a node turns red, and how the words are kept. Spec: `specs/DREAMFERENCE_FLEET_MONITORING.md` (§4.4 the messages, §8 the rules, §10 languages, §13 and §14 privacy and tests). Code: `ragon-rs/node-monitor/`. The whole feature is behind `[monitor.fleet] enabled`, off by default.

## The table

`ragon-rs/node-monitor/messages/en.json` is the English table of the monitor's messages. Keys are `fleet.<kind>`, with `fleet.<kind>.<variant>` where a kind needs one. The rules in `src/alerts.rs` (row FM-02a) emit typed events and look the words up here; the other 19 languages follow as `messages/<language>.json` with the same keys.

| Kind | When | Keys |
|---|---|---|
| `red` | a critical component turns red, sent at once | `fleet.red` (first line), `.reason`, `.hint`, `.group` (several in 30 s: `3 red on 2 nodes`; `.one` for a single node) |
| `still_red` | one item of the morning message, with its day count | `fleet.still_red`, `.reason`, `.acked`, `.amber` (the amber lines), `.silenced` (a silence with its reason) |
| `morning_first` | the morning message's first line, naming the worst red | `fleet.morning_first`, `.more` (`+2 more`, the second line, since the first line has no room for it), `.amber`, `.green` |
| `green` | one line when a sent component recovers, with how long it was red | `fleet.green`, `.one` (a one-day red, singular) |
| `first_contact` | the first message a newly bound admin gets | `fleet.first_contact` |
| `phone_path` | no admin can be told (§5.12) | `fleet.phone_path`, `.reason`, `.hint` |

Placeholders: `{node}`, `{component}`, `{day}`, `{reason}`, plus `{count}` (a number of reds or ambers) and `{nodes}` (a number of nodes), which the spec's "3 red on 2 nodes" and "+2 more" need. `{day}` in `fleet.green` is the number of days the component was red.

## Rules the words keep

- **Fixed words only.** No path, address, host name, user name, log line or model output (LOGGING §12). Node names and component labels arrive through placeholders; `{reason}` is chosen from a fixed list of reasons in the rules, never free text.
- **The first line fits 60 characters** with a 16-character node name, a component label of at most 8 characters (`backup`, `disks`, `model`, `gate`, `units`, `versions`, `certs`, `power`, `clock`, `reach`, `clients`, `peer`, `phone`: the rules map each component to one such word, not to its long name) and two-digit counts. A new component label longer than 8 characters needs a shorter first line, not a longer limit.
- **Day counts**: day 1 is the calendar day the component turned red (§8.2), so the morning message of the next day says `day 2`.
- **Translations** keep every placeholder and every key; the check is in the translation row (FM-13).

The table is the Rust side's own copy; the UI's i18n table (`desktop/ui/i18n/`, spec §10) takes its keys from it when the translation rows land.

## Test

`tests/test_fleet_monitor_messages.py` checks the schema (every key, the allowed placeholders), the 60-character first lines with the worst-case sample, and that no message carries a path, address, host name or user name.
