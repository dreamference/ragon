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

Admins on the primary read the company sign-in mode and the activation preview, and switch the mode. Switching needs the admin second step; going to required needs every activation condition met, going back needs an acknowledgement. An API key can read but never switch.

| Action | Risk | Key | Inputs |
| --- | --- | --- | --- |
| `node.sso.show` | read | yes | none |
| `node.sso.preview` | read | yes | none |
| `node.sso.mode` | danger | no | mode (`off`, `optional`, `required`), acknowledge |
