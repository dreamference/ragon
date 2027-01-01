#!/usr/bin/env bash
# The JetBrains plug-in's work package #4950: its core tests and its headless-IDE tests. No person is involved.
# Needs a JDK 21; Gradle fetches itself, the libraries and the IDE unless they are cached.
# `runs/4950.sh ide DIR [accept|decline]` instead prepares, in the empty folder DIR, the fixture of the run in a real IDE (owed by #1208
# and #4602): a project, and a stand-in `ragon` whose bridge asks for one file change. The same call once more, after
# its steps were done, checks whether the chosen decision reached the bridge (default: accept).
# est_minutes=20
set -u
repo=$(cd "$(dirname "$0")/.." && pwd)

platform=$(uname -s | tr '[:upper:]' '[:lower:]')-$(uname -m)
head=$(git -C "$repo" rev-parse HEAD)
finish() {
    echo "RUN-RESULT issue=4950 result=$1 platform=$platform head=$head needs=none${2:-}"
    [ "$1" = PASS ]
    exit
}

if [ "${1:-}" = ide ]; then
    decision=${3:-accept}
    case "$decision" in
        accept|decline) ;;
        *) echo "usage: $0 ide EMPTY_DIR [accept|decline]" >&2; finish FAIL " part=ide" ;;
    esac
    if [ -n "${2:-}" ] && [ -x "$2/ragon" ] && [ -d "$2/project" ]; then
        answers=$(grep -c '"id":7[,}]' "$2/sent" 2> /dev/null)
        matched=$(grep '"id":7[,}]' "$2/sent" 2> /dev/null | grep -c "\"decision\":\"$decision\"")
        echo "answers to the waiting change: ${answers:-0}, of them $decision: ${matched:-0}"
        [ "${answers:-0}" = 1 ] && [ "${matched:-0}" = 1 ] && finish PASS " part=ide"
        finish FAIL " part=ide"
    fi
    [ -n "${2:-}" ] && mkdir -p "$2" && [ -z "$(ls -A "$2")" ] || { echo "usage: $0 ide EMPTY_DIR [accept|decline]" >&2; finish FAIL " part=ide"; }
    dir=$(cd "$2" && pwd -P)
    mkdir "$dir/project"
    printf 'a\nb\n' > "$dir/project/a.txt"
    cat > "$dir/ragon" <<'BRIDGE'
#!/bin/sh
# Stands in for `ragon ide-bridge --stdio`: one waiting change of project/a.txt; what the plug-in sends is kept in `sent`.
here=$(cd "$(dirname "$0")" && pwd -P)
echo '{"__ragonIdeFeatures":{"jetbrains_plugin":true}}'
read -r line
id=$(printf '%s' "$line" | sed 's/.*"id":"\([^"]*\)".*/\1/')
echo '{"id":"'"$id"'","result":{"userAgent":"stand-in"}}'
read -r line
echo '{"method":"thread/started","params":{"thread":{"id":"t1","cwd":"'"$here"'/project"}}}'
printf '%s\n' '{"method":"item/started","params":{"threadId":"t1","turnId":"u1","item":{"type":"fileChange","id":"i1","status":"inProgress","changes":[{"path":"a.txt","kind":{"type":"update"},"diff":"@@ -1,2 +1,2 @@\n a\n-b\n+B\n"}]}}}'
echo '{"id":7,"method":"item/fileChange/requestApproval","params":{"threadId":"t1","turnId":"u1","itemId":"i1"}}'
cat > "$here/sent"
BRIDGE
    chmod +x "$dir/ragon"
    cat <<STEPS
1. (cd "$repo/ide/jetbrains" && ./gradlew --no-daemon :plugin:runIde)
2. In that IDE: open the project $dir/project, set the Ragon executable to $dir/ragon, open the Ragon tool window.
3. Press "Open diff" on the card. Expected: Accept and Decline with their words in the diff's toolbar (#4602).
4. Select all of a large file: the line above the message box names the line count and typing stays smooth (#1208).
5. Choose "$decision" in the diff window. Expected: both buttons go off, the card goes, and $dir/sent holds one answer "$decision".
6. $0 ide "$dir" "$decision"
7. Use a fresh project fixture to repeat with the other decision.
STEPS
    echo "prepared only: nothing has run yet, step 6 gives the result"
    finish FAIL " part=ide"
fi

java=${JAVA_HOME:+$JAVA_HOME/bin/}java
"$java" -version 2>&1 | grep -q 'version "21[."]' || { echo "a JDK 21 is needed (JAVA_HOME)" >&2; finish FAIL; }
cd "$repo/ide/jetbrains" || finish FAIL
./gradlew --no-daemon :core:test :plugin:test || finish FAIL
case $platform in
mingw* | msys* | cygwin*) ;;
*) echo "note: owed on Windows: the same run, where the child is a real .cmd (#4055, #4278, #4335)" ;;
esac
echo "note: owed in a real IDE: '$0 ide DIR' (#1208, #4602); this headless run does not stand for it"
finish PASS
