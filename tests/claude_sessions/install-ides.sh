#!/usr/bin/env bash
# install-ides.sh DIR: the two IDEs of tests/test_gate_claude_sessions.py with Claude Code's extension and
# plugin, at pinned releases for Linux, into DIR (about 6 GB unpacked; nothing is written outside it).
# Every download is checked before it is unpacked. The extension is the release that package.json pins:
# move them together. The sessions also need Xvfb, openbox and xdotool.
set -euo pipefail
target=${1:?usage: install-ides.sh DIR}
claude=2.1.355
case $(uname -m) in
x86_64)
    arch=x64 idea=idea-2025.3.tar.gz
    code_sum=57dbe7b9925a6b516205813a6e0818810403409877e0161f55198ce7678607ce
    extension_sum=9056d2ade6bbf96634217c71291433bcd9901e16bbeb66cbda0fddae75cf3e8c
    idea_sum=13f4174ba16c1cef04871cb261433536d002586c269a809392c20ee3f94959f5
    ;;
aarch64)
    arch=arm64 idea=idea-2025.3-aarch64.tar.gz
    code_sum=6c0bae93557e90846601cbedab5289bafda291222ee2908b5b53584c6953e388
    extension_sum=1f2a29938bb0871a72614b12f3a3e3d43dd7517f0e2c251503c0efe03ad9d6f5
    idea_sum=07c83a9d219fa8945b6accb7f3284658553e5c812053a97621b8f84bc031e57c
    ;;
*) echo "no pinned IDEs for $(uname -m)" >&2 && exit 1 ;;
esac
extension=https://open-vsx.org/api/Anthropic/claude-code/linux-$arch/$claude/file/Anthropic.claude-code-$claude@linux-$arch.vsix
mkdir -p "$target/code" "$target/idea" "$target/plugins"

fetch() { # URL FILE SHA256
    curl -fsSL --retry 3 -o "$target/$2" "$1"
    echo "$3  $target/$2" | sha256sum --check --quiet
}
unpack() { # FILE FOLDER
    tar -xzf "$target/$1" -C "$target/$2" --strip-components=1
    rm "$target/$1"
}
editor() {
    fetch "https://update.code.visualstudio.com/1.106.3/linux-$arch/stable" code.tar.gz "$code_sum"
    unpack code.tar.gz code
}
ide() {
    fetch "https://download.jetbrains.com/idea/$idea" idea.tar.gz "$idea_sum"
    unpack idea.tar.gz idea
}
plugins() {
    fetch "$extension" claude.vsix "$extension_sum"
    # Claude Code [Beta] 0.1.17-beta
    fetch "https://plugins.jetbrains.com/plugin/download?updateId=1239043" plugin.zip \
        7ab78827a6b925f97d415cd49e4c0a56c772401d43b2cdc5f030971eab6a4547
    python3 -I -m zipfile -e "$target/plugin.zip" "$target/plugins"
    rm "$target/plugin.zip"
}
editor &
one=$!
ide &
two=$!
plugins
wait "$one"
wait "$two"
