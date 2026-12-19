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
