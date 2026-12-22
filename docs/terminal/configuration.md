# Terminal configuration

Use Ragon's settings to choose how terminal sessions work and which node they use.

The default settings are enough to start. To see the current network policy without changing it, run:

```bash
ragon airgapped
```

## Settings files

| File | What it controls |
|---|---|
| `~/.ragon/config.toml` | Terminal preferences, such as the sandbox and MCP servers. If you set `CODEX_HOME`, Ragon uses that folder for this file and for its session data. |
| `~/.config/dreamference/config.toml` | Ragon-specific settings for your user account, such as `ragon_memories` and the model server address. |
| `dreamference.toml` | Project settings. A repository cannot choose the model server or loosen your air-gap policy. |

For Ragon-specific settings in the launcher, `DREAMFERENCE_CONFIG_PATH` selects a file explicitly. Otherwise, Ragon looks for `dreamference.toml` in the current folder and then for your user config. Some settings have separate safety rules. The stricter air-gap policy wins, and a model server address in repository config is ignored.

## Choose a node

Most clients discover a node on the local network or reconnect to a node they already know. To see your choices, run:

```bash
ragon node list
```

See [Connect from another computer](../nodes/connect.md) to choose a node. If an administrator gives you an explicit endpoint, use `DREAMFERENCE_VLLM_HOST` in your environment or `vllm_host` in your user settings. The environment value takes precedence.

## Make a private session

Run `ragon airgapped default on` in your shell and start a fresh session to block network access for commands in the agent's sandbox. On macOS, the setting takes effect when the session starts. See [Air-gapped sessions](../reference/privacy.md#air-gapped-sessions) for what the policy covers.
