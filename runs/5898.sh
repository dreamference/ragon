#!/usr/bin/env bash
# est_minutes=6 needs=none platform=linux,spark,mac scope=shared kit=none tools=npm,node,cargo,git,python3.11
# The editor's real listeners and the terminal's real client: the pinned Codex file with patch 0104, built alone.
set -euo pipefail
source "${RUN_REPO:?}/runs/common.bash" || exit 1
start_run 5898 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none' || exit 1
umask 022
copy_source .gitmodules ide/vscode desktop ragon-rs/web ragon-rs/vectors codex-patches/0111-ide-context-workspace-sockets.patch \
    dreamference/runner/codex_branded_builder.py || exit 1
select_run_python || exit 1

# Only the folder of the client comes from the pinned Codex release; the crate takes its versions from the workspace.
codex=$fixture/codex
tag=$(sed -n 's/^CODEX_RELEASE_TAG[^=]*= *"\([^"]*\)".*/\1/p' "$fixture/source/dreamference/runner/codex_branded_builder.py")
[[ -n $tag ]] || exit 1
git init -q "$codex" || exit 1
git -C "$codex" remote add origin "$(git config -f "$fixture/source/.gitmodules" submodule.codex.url)" || exit 1
git -C "$codex" fetch -q --depth 1 --filter=blob:none origin "refs/tags/$tag" || exit 1
git -C "$codex" checkout -q FETCH_HEAD -- codex-rs/tui/src/ide_context.rs codex-rs/tui/src/ide_context \
    codex-rs/Cargo.toml codex-rs/tui/Cargo.toml || exit 1
git -C "$codex" apply "$fixture/source/codex-patches/0111-ide-context-workspace-sockets.patch" || exit 1
mkdir -p "$fixture/client/src" || exit 1
cp -R "$codex/codex-rs/tui/src/ide_context" "$fixture/client/src/" || exit 1
# The prompt half needs the app server's types; the client does not use it.
sed -e '/^mod prompt;/d' -e '/^pub(crate) use prompt::/d' "$codex/codex-rs/tui/src/ide_context.rs" > "$fixture/client/src/ide_context.rs" || exit 1
"$RUN_PYTHON" - "$codex/codex-rs" "$fixture/client" <<'PYTHON' || exit 1
import json
import sys
import tomllib
from pathlib import Path

codex, client = map(Path, sys.argv[1:])
versions = tomllib.loads((codex / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["dependencies"]
tui = tomllib.loads((codex / "tui/Cargo.toml").read_text(encoding="utf-8"))
tui["dependencies"]["uuid"] = {"features": ["v4"]}  # other crates of the workspace turn it on


def line(name):
    given = versions[name]
    given = dict(given) if isinstance(given, dict) else {"version": given}
    given["features"] = given.get("features", []) + tui["dependencies"].get(name, {}).get("features", [])
    return f"{name} = {{ " + ", ".join(f"{key} = {json.dumps(value)}" for key, value in given.items()) + " }\n"


(client / "Cargo.toml").write_text(
    '[package]\nname = "ide-context-client"\nversion = "0.0.0"\nedition = "2024"\n\n[workspace]\n\n[dependencies]\n'
    + "".join(map(line, ("dunce", "libc", "serde", "serde_json", "sha2", "thiserror", "uuid")))
    + '\n[dev-dependencies]\n' + "".join(map(line, ("pretty_assertions", "tempfile"))),
    encoding="utf-8",
)
(client / "src/main.rs").write_text(
    """mod ide_context;

fn main() {
    let args: Vec<std::path::PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
    match ide_context::fetch_ide_context(&args[0], &args[1]) {
        Ok(context) => println!("{context:?}"),
        Err(error) => {
            eprintln!("{error}: {error:?}");
            std::process::exit(1);
        }
    }
}
""",
    encoding="utf-8",
)
PYTHON
unset CARGO_TARGET_DIR
export RUSTC_WRAPPER= # a compiler cache started here would outlive its temporary folder
# The tests run in a short folder: the fixture's own path can leave no room for a socket's name.
(cd "$fixture/client" && cargo build -j 4 && TMPDIR=/tmp cargo test -j 4 -- ide_context::ipc::tests::fetch_ide_context_prefers_the_requested_workspace) \
    > "$RUN_EVIDENCE/client.log" 2>&1 || exit 1
expect_cargo_pass "$RUN_EVIDENCE/client.log" ide_context::ipc::tests::fetch_ide_context_prefers_the_requested_workspace || exit 1

export RAGON_IDE_CONTEXT_CLIENT="$fixture/client/target/debug/ide-context-client"
cd "$fixture/source/ide/vscode" || exit 1
install_js > "$RUN_EVIDENCE/npm.log" 2>&1 || exit 1
TMPDIR=/tmp npm test -- src/ide-link.test.ts -t '#5898' --maxWorkers=2 --reporter=json --outputFile="$RUN_EVIDENCE/tests.json" > "$RUN_EVIDENCE/tests.log" 2>&1 || exit 1
expect_vitest_passes "$RUN_EVIDENCE/tests.json" 4 '#5898' || exit 1
finish_run
