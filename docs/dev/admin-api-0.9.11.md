# Messenger group actions in 0.9.11

The primary home owner can manage groups from the Messengers page. Select a messenger and use its stable group and member IDs. An API key cannot run these actions.

| Action | Risk | Key | Inputs |
| --- | --- | --- | --- |
| `chat.group.allow` | risky | no | messenger, group |
| `chat.group.disallow` | risky | no | messenger, group |
| `chat.group.list` | read | no | messenger |
| `chat.group.member-add` | risky | no | messenger, group, user |
| `chat.group.member-remove` | risky | no | messenger, group, user |
| `chat.group.member-list` | read | no | messenger, group |

# Company sign-in actions in 0.9.11

Admins on the primary set up company sign-in, read the mode and the activation preview, switch the mode, review links and deny records, clear sign-in locks, run the periodic re-check, rotate the signing key and read the password-policy report. `node.user.list` carries `locked` and `lockedFor` for each person. Every change needs the admin second step; going to required needs every activation condition met, going back needs an acknowledgement. The client secret is write-only, and a one-time password or test link is shown once. An API key can read but never change.

| Action | Risk | Key | Inputs |
| --- | --- | --- | --- |
| `node.sso.show` | read | yes | none |
| `node.sso.preview` | read | yes | none |
| `node.sso.mode` | danger | no | mode (`off`, `optional`, `required`), acknowledge |
| `node.sso.set` | danger | no | issuer, clientId, label, webOrigin (each optional) |
| `node.sso.secret` | danger | no | secret (write-only) |
| `node.sso.endpoints` | danger | no | none |
| `node.sso.approve` | danger | no | none |
| `node.sso.test` | danger | no | none |
| `node.sso.links` | read | yes | none |
| `node.sso.denied` | read | yes | none |
| `node.sso.temp-password` | danger | no | name |
| `node.sso.approve-link` | danger | no | name |
| `node.sso.clear-deny` | danger | no | name |
| `node.user.unlock` | danger | no | name |
| `node.sso.recheck.status` | read | yes | none |
| `node.sso.recheck.now` | danger | no | name (leave out for everyone) |
| `node.sso.recheck.interval` | danger | no | hours (1 to 24) |
| `node.sso.recheck.confirm` | danger | no | none |
| `node.sso.recheck.release` | danger | no | none |
| `node.sso.recheck.on` | danger | no | none |
| `node.sso.recheck.off` | danger | no | reason |
| `node.sso.password-policy` | read | yes | none |
| `node.signing-key.status` | read | yes | none |
| `node.signing-key.rotate` | danger | no | acknowledgeOldMembers |
| `node.signing-key.rotate-and-retire` | danger | no | acknowledgeOldMembers |
| `node.signing-key.auto` | danger | no | days (30 to 365 or `off`), reason |
