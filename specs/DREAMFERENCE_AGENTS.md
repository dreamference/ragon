# Ragon Agent Runtimes & Integration

> **Version:** 0.9.0
> **Subject:** the agent runner, Codex (`ragon`).
> **Checked against the code** (`dreamference/runner/`, `dreamference/config/dreamference_config.py`)

---

## Table of Contents

- [1. Agent Runtimes Overview](#1-agent-runtimes-overview)
- [2. Codex / `ragon` (Default)](#2-codex--ragon-default)
- [3. Removed runners](#3-removed-runners)
- [4. vLLM-Side Function Calling](#4-vllm-side-function-calling)
- [5. Failure Modes](#5-failure-modes)

---

## 1. Agent Runtimes Overview

The runner is chosen by `--agent`, then `DREAMFERENCE_AGENT` / `DREAMFERENCE_RUNNER`, then `agent_runner` in the config file, then the default **`codex`**.

**Choices:** `codex` only.

**How it is reached:**
- the interactive agent is the `ragon` binary itself, run directly;
- or `ragon-admin run "PROMPT"`. `ragon-admin chat` was removed.

**Waiting for vLLM:** the `ragon` launcher waits for the server itself.

**No container sandbox of Dreamference's own.** `ragon-admin`'s `--sandbox` option and `SandboxManager` (apptainer/podman/docker prefixes) were removed: Goose applied the prefixes and Aider read the setting, and once both were gone nothing used them. Codex has its own sandbox (`ragon -s/--sandbox` policy), which is unrelated.

---

## 2. Codex / `ragon` (Default)

- **Package:** `dreamference/runner/codex_runner.py`, `codex_installer.py`, `codex_branded_builder.py`.
- **Runtime:** the Ragon-branded Codex build (`~/.local/share/dreamference/ragon/bin/ragon`, linked at `~/.local/bin/ragon`), built from the `codex/` submodule plus `codex-patches/`. It never uses an upstream `codex` from PATH.
- **Session:** `CodexRunner.run_session()` builds `ragon` if needed and runs `ragon [args…] ["PROMPT"]`, passing `DREAMFERENCE_VLLM_HOST`, `DREAMFERENCE_RAGON_GMAIL` and, when `compat` (`--compat`) is given, `DREAMFERENCE_RAGON_COMPAT` along. With `--debug` it sets `RUST_LOG`.
- **Everything else happens in the launcher `ragon-rs/`:**
  - waiting for vLLM;
  - the model catalog and `config.toml` in `$CODEX_HOME`, which `ragon` sets to `~/.ragon` (never upstream's `~/.codex`);
  - the system prompt, with web access and optionally Gmail;
  - the `--oss --local-provider openai-custom --model <id>` options.

See `DREAMFERENCE_RAGON_CODEX.md` for the full description.

---

## 3. Removed runners

Ragon 0.9.13 removed the Cline, Continue and OpenHands runners (tracker #5069), with their installers and the Python wait for the server that only they used. The model server is an ordinary OpenAI-style endpoint, so another tool can still be pointed at it by hand.

- `--agent cline`, `continue` or `openhands` is refused, with a message that names the removal.
- A config file, `DREAMFERENCE_AGENT` or `DREAMFERENCE_RUNNER` that still names one is said once, and Ragon's own agent runs: on stderr by `ragon-admin` and by the native `ragon` start and its `server` and `node` commands, and in the summary of an Admin answer. The names and words are in `dreamference/config/removed_runners.py`, with a copy in `ragon-rs/src/removed_runners.rs`.
- No save removes such a choice from the config file; its owner does, and the message says how.
- Ragon does not read, write or remove the other program, its container, extension or settings files.

---

## 4. vLLM-Side Function Calling


`server start` passes `--enable-auto-tool-choice` plus the parser `VLLMServerManager.resolve_tool_call_parser(model, requested=None, engine=None)` resolves:
1. an explicit `--tool-call-parser` (`auto` counts as unset);
2. the model's `get_model_launch_overrides(model, engine)["tool_call_parser"]` (from the selected engine's recipe under `engine_recipes[engine]` when given, else `launch_overrides`);
3. a guess from the name: `mistral` → `mistral`, otherwise `hermes`.

The parser is not a per-family constant. Qwen 2.5 emits Hermes-style `<tool_call>` blocks, while Qwen 3.5/3.6 emit XML. The default model `qwen3.8-27b-nvfp4-dflash2` (served by `ragon-serve` by default, with SGLang available through `--engine sglang`; the matrix also holds two trial candidates, `qwen3.8-27b-minima-nvfp4-dflash2` and `qwen3.8-flash-next-nvfp4-mtp`) resolves to `qwen3_coder` with reasoning parser `qwen3`; the removed 122B and 35B vLLM recipes used `qwen3_xml`, and a Qwen 2.5 Coder name outside the matrix resolves to `hermes`.


## 5. Failure Modes

| Failure | Signal | Recovery |
| :------ | :----- | :------- |
| `ragon` not built (Codex) | Build fails or is missing | `ragon-admin codex build` |

---

## See Also

- **[DREAMFERENCE_RAGON_CODEX.md](./DREAMFERENCE_RAGON_CODEX.md):** the default agent, `ragon`
- **[DREAMFERENCE_INFERENCE.md](./DREAMFERENCE_INFERENCE.md):** vLLM launch and configuration
- **[DREAMFERENCE_DOCKER.md](./DREAMFERENCE_DOCKER.md):** Docker architecture and images
- **[DREAMFERENCE_CLI.md](./DREAMFERENCE_CLI.md):** CLI commands and configuration
