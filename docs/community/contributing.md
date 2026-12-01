# How to contribute

Contributions to Ragon go through pull requests on [GitHub](https://github.com/dreamference/ragon).

## Before your first pull request

1. **Sign the [Contributor License Agreement](https://github.com/dreamference/ragon/blob/main/CLA.md) once.** A check on each pull request asks for it, and a pull request cannot be merged until it is signed. You keep the copyright in what you write.
2. **Read [AGENTS.md](https://github.com/dreamference/ragon/blob/main/AGENTS.md).** It is the project guide: how to install from a checkout, how to run the tests and the rules the code follows.

!!! note
    The tests need no GPU and no Docker:

    ```bash
    .venv/bin/python -m pytest tests/ -q
    ```

## Where things are

| What | Where |
|---|---|
| The design | [`specs/`](https://github.com/dreamference/ragon/tree/main/specs) |
| Developer notes | [`docs/dev/`](https://github.com/dreamference/ragon/tree/main/docs/dev) |
| How decisions are made and releases are cut | [GOVERNANCE.md](https://github.com/dreamference/ragon/blob/main/GOVERNANCE.md) |
| Security reports | [SECURITY.md](https://github.com/dreamference/ragon/blob/main/SECURITY.md) |

## Issues

Bugs and ideas are welcome as [issues](https://github.com/dreamference/ragon/issues), with no agreement needed. Security problems go through the security policy instead.

## Next steps

- [Install from a checkout](../get-started/installation.md#1-install)
- [Feedback and help](feedback.md)
