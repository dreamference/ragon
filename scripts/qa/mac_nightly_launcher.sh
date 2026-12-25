#!/usr/bin/env bash
# The nightly macOS build and test of the launcher on a project Mac (docs/dev/ci-runners.md, "The
# launcher's tests on a project Mac"). Runs ON the Mac, started by mac_nightly_launcher_drive.sh on
# the node; no sudo, nothing restarted, never cargo inside codex/ (the export is the build tree).
#
# What it does: updates a clean clone to origin/main, makes the Codex export (the builder's
# prepare_source and the prebuilt V8, as launcher-macos.yml does), then runs the workflow's own
# command, `cargo test --release -p ragon-launcher -p ragon-supervisor`, and the launcher's ignored
# Mac tests (`macos_qa.sh --box-proofs`), under a time limit. Then it builds every target of the newest
# engine line (`next/*` of ragon-engine) with Metal: no other automatic run compiles the engine's test
# targets on a Mac. A missing library is a failure with its name: CMake would leave its targets out.
#
# It skips itself (rc 3) when another run is going, or when mac-hold refuses a shared hold because a
# timing hold lives (a speed measurement owns the CPU). The hold is shared: it lets other shared work
# run beside it. At the time limit the build is stopped first, then the hold is dropped.
#
#   MAC_NIGHTLY_DIR      state (default ~/work/mac-nightly): clone/, venv/, logs/, lock/
#   MAC_NIGHTLY_MINUTES  time limit for the whole run (default 180)
#   MAC_NIGHTLY_JOBS     cargo jobs (default 6; the Mac has memory for it, the load stays moderate)
#   MAC_NIGHTLY_REPO     clone URL (default the public repository)
#   MAC_NIGHTLY_ENGINE_REPO  the engine's clone URL (default the public repository)
#
# The last line on standard output is always
#   MAC-NIGHTLY-RESULT status=pass|fail|skip commit=<sha8> seconds=<n> log=<path> detail=<text>
# and the exit code is 0 (pass), 1 (fail) or 3 (skip).
set -uo pipefail

DIR="${MAC_NIGHTLY_DIR:-$HOME/work/mac-nightly}"
MINUTES="${MAC_NIGHTLY_MINUTES:-180}"
JOBS="${MAC_NIGHTLY_JOBS:-6}"
REPO="${MAC_NIGHTLY_REPO:-https://github.com/dreamference/ragon.git}"
ENGINE_REPO="${MAC_NIGHTLY_ENGINE_REPO:-https://github.com/dreamference/ragon-engine.git}"
HOLD="${MAC_HOLD_BIN:-$HOME/bin/mac-hold}"
PERL=/usr/bin/perl
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export TZ=UTC
mkdir -p "$DIR/logs"
# The run's own log: a retry in the same minute must not read an earlier run's results.
STAMP="$(date -u +%Y%m%dT%H%M%S)-$$"
[ "${1:-}" != --build ] || STAMP="$MAC_NIGHTLY_RUN"   # started by the run below
LOG="$DIR/logs/run-$STAMP.log"
START=$(date +%s)
COMMIT="-"

result() { # status detail
    local secs=$(( $(date +%s) - START ))
    echo "MAC-NIGHTLY-RESULT status=$1 commit=$COMMIT seconds=$secs log=$LOG detail=$2"
}

inner() {
    cd "$DIR" || return 2
    if [ -d clone/.git ]; then
        git -C clone fetch -q origin main || { echo "git fetch failed"; return 2; }
    else
        git clone -q --no-checkout "$REPO" clone || { echo "git clone failed"; return 2; }
        git -C clone fetch -q origin main
    fi
    git -C clone checkout -q --force --detach origin/main || return 2
    git -C clone clean -fdq -e codex
    git -C clone submodule update --init --depth 1 codex || { echo "codex submodule failed"; return 2; }
    COMMIT="$(git -C clone rev-parse --short=8 HEAD)"
    echo "commit $COMMIT"

    # The export and V8 (the same two builder calls as the workflow), in the venv's Python 3.12.
    ENVF="$DIR/export-env.sh"
    PYTHONPATH="$DIR/clone" "$DIR/venv/bin/python" - "$ENVF" <<'PY' || { echo "the export failed"; return 2; }
import os, shlex, sys
from dreamference.runner.codex_branded_builder import BUILD_CACHE_DIR as C, CodexBrandedBuilder as B
src = os.path.join(C, "src")
if not B.prepare_source(src):
    raise SystemExit("the export failed")
v8 = B.fetch_rusty_v8(src)
if v8 is None:
    raise SystemExit("the prebuilt V8 failed")
env = dict(v8, RAGON_EXPORT=os.path.join(src, "codex-rs"), CARGO_TARGET_DIR=os.path.join(C, "target"),
           CARGO_PROFILE_RELEASE_DEBUG="none", CARGO_PROFILE_RELEASE_STRIP="debuginfo")
open(sys.argv[1], "w").write("".join(f"export {k}={shlex.quote(v)}\n" for k, v in env.items()))
PY
    # shellcheck disable=SC1090
    . "$ENVF"
    # ragon-rs/tests/pairing_live.rs runs the accounts service from the clone, in this venv.
    uv pip install --python "$DIR/venv/bin/python" rich requests toml pyyaml 'argon2-cffi>=23.1.0' 'cryptography>=42.0' \
        || { echo "the test Python failed"; return 2; }
    export RAGON_TEST_PYTHON="$DIR/venv/bin/python" RAGON_SOURCE_CHECKOUT="$DIR/clone"
    cd "$RAGON_EXPORT" || return 2
    echo "cargo test --release -p ragon-launcher -p ragon-supervisor -j $JOBS in $RAGON_EXPORT"
    # --no-fail-fast: every failing test is listed, not only the first binary's.
    nice -n 10 cargo test --release -p ragon-launcher -p ragon-supervisor -j "$JOBS" --no-fail-fast
    local tests=$?
    # Then the ignored tests that read the real Mac, by pinned name; a red suite does not hide them.
    # The venv's Python first: the system's is 3.9.
    PATH="$DIR/venv/bin:$PATH" CARGO_BUILD_JOBS="$JOBS" nice -n 10 bash "$DIR/clone/scripts/qa/macos_qa.sh" --box-proofs "$RAGON_EXPORT" || return 1
    return "$tests"
}

# Every target of the newest engine line. Its last line is "engine ok: ..." or "engine failed: ...".
engine() {
    local line="next/*" build="$DIR/engine-build" out="$DIR/logs/engine-$STAMP.log" prefixes="" name path targets err=""
    local build_targets=() program_paths=()
    bad() { echo "engine failed: $line: $1"; return 1; }
    cd "$DIR" || return 1
    PATH="$PATH:/opt/homebrew/bin"
    line="$(git ls-remote --heads "$ENGINE_REPO" 'refs/heads/next/*' | sed 's#.*refs/heads/##' | sort -V | tail -1)"
    [ -n "$line" ] || { line="next/*"; bad "no such branch could be read"; return 1; }
    [ -d engine/.git ] || git clone -q --no-checkout "$ENGINE_REPO" engine || { bad "git clone failed"; return 1; }
    # From the repository that was just asked, not from the clone's own origin.
    git -C engine fetch -q "$ENGINE_REPO" "refs/heads/$line" && git -C engine checkout -q --force --detach FETCH_HEAD \
        && git -C engine clean -fdqx || { bad "git fetch failed"; return 1; }
    line="$line $(git -C engine rev-parse --short=8 HEAD)"
    for name in cmake ninja pkg-config; do
        command -v "$name" >/dev/null || { bad "$name is not installed"; return 1; }
    done
    [ -x "$PERL" ] || { bad "$PERL is not installed"; return 1; }
    for name in openssl@3 nlohmann-json pcre2 icu4c; do
        path="$(brew --prefix --installed "$name" 2>/dev/null)" || { bad "the library $name is not installed"; return 1; }
        prefixes="$prefixes;$path"
    done
    # REQUIRE_FIND_PACKAGE: the engine asks for these two quietly and drops the link's targets without them.
    # codemodel-v2: CMake's own executable inventory, including EXCLUDE_FROM_ALL targets.
    rm -rf "$build"
    mkdir -p "$build/.cmake/api/v1/query"
    : >"$build/.cmake/api/v1/query/codemodel-v2"
    if ! cmake -S engine -B "$build" -G Ninja -DRAGON_BACKEND=metal -DCMAKE_BUILD_TYPE=Release \
        "-DCMAKE_PREFIX_PATH=${prefixes#;}" "-DPython3_EXECUTABLE=$DIR/venv/bin/python" \
        -DCMAKE_REQUIRE_FIND_PACKAGE_OpenSSL=ON -DCMAKE_REQUIRE_FIND_PACKAGE_Python3=ON >"$out" 2>&1; then
        tail -n 40 "$out"
        bad "$(grep -m1 -E 'Could NOT find|no XGrammar' "$out" | cut -c1-160 | grep . || echo "cmake could not configure it")"
        return 1
    fi
    if ! ninja -C "$build" -t targets all >"$build/ninja-targets" 2>>"$out"; then
        bad "ninja could not list the build targets"
        return 1
    fi
    # Compare CMake's executable inventory and Ninja's link targets against CTest's required programs.
    if ! err="$("$PERL" -e '
        use strict;
        use warnings;
        use File::Find qw(find);
        use JSON::PP qw(decode_json);

        my ($build, $real_build) = @ARGV;
        my $reply = "$build/.cmake/api/v1/reply";
        opendir(my $dh, $reply) or die "cmake wrote no target inventory\n";
        my ($cm_file) = sort grep { /^codemodel-v2-.*\.json$/ } readdir($dh);
        closedir($dh);
        die "cmake wrote no target inventory\n" unless defined $cm_file;

        my $slurp = sub {
            my ($p) = @_;
            open(my $fh, "<", $p) or die "could not read $p\n";
            local $/;
            return <$fh>;
        };

        my $cm = eval { decode_json($slurp->("$reply/$cm_file")) }
            or die "cmake wrote an unreadable target inventory\n";
        my (%exec_target, %other_target);
        for my $cfg (@{ $cm->{configurations} || [] }) {
            for my $t (@{ $cfg->{targets} || [] }) {
                my $jf = $t->{jsonFile};
                die "cmake target entry lacks jsonFile\n"
                    unless defined $jf && $jf !~ m{(?:^|/)\.\.(?:/|$)};
                my $tj = eval { decode_json($slurp->("$reply/$jf")) }
                    or die "cmake wrote an unreadable target file $jf\n";
                my $name = $tj->{name};
                my $type = $tj->{type} || "";
                next unless defined $name && length $name;
                for my $art (@{ $tj->{artifacts} || [] }) {
                    my $p = $art->{path};
                    next unless defined $p && length $p;
                    $p =~ s{^\./+}{};
                    if ($type eq "EXECUTABLE") {
                        $exec_target{$p} = $name;
                    } else {
                        $other_target{$p} = $type;
                    }
                }
            }
        }
        die "cmake listed no executable target\n" unless %exec_target;

        my %ninja_exec;
        open(my $nfh, "<", "$build/ninja-targets") or die "could not read ninja targets\n";
        while (my $line = <$nfh>) {
            chomp $line;
            if ($line =~ /^(.+?): ([A-Za-z0-9_.-]+)$/) {
                my ($out, $rule) = ($1, $2);
                $out =~ s{^\./+}{};
                $ninja_exec{$out} = 1 if $rule =~ /^(?:LINK|.*EXECUTABLE_LINKER.*)$/;
            }
        }
        close($nfh);

        my @ctest_files;
        if (-f "$build/CTestTestfile.cmake") {
            find(sub { push @ctest_files, $File::Find::name if $_ eq "CTestTestfile.cmake" }, $build);
        }
        die "cmake wrote no test list\n" unless @ctest_files;

        my @roots = ($build);
        push @roots, $real_build
            if defined $real_build && length $real_build && $real_build ne $build;
        s{/+$}{} for @roots;

        my $rel_under_build = sub {
            my ($val) = @_;
            for my $r (@roots) {
                if (index($val, "$r/") == 0) {
                    my $rel = substr($val, length($r) + 1);
                    $rel =~ s{^/+}{};
                    $rel =~ s{/+$}{};
                    return $rel if length $rel;
                }
            }
            return undef;
        };

        my $parse_cmake = sub {
            my ($txt) = @_;
            my @cmds;
            pos($txt) = 0;
            while (1) {
                $txt =~ /\G(?:\s+|#[^\n]*)*/gc;
                last if pos($txt) >= length($txt);
                if (!($txt =~ /\G([A-Za-z_][A-Za-z0-9_]*)\s*\(/gc)) {
                    $txt =~ /\G[^\n]*\n?/gc;
                    next;
                }
                my $cname = lc($1);
                my @toks;
                while (1) {
                    $txt =~ /\G(?:\s+|#[^\n]*)*/gc;
                    last if $txt =~ /\G\)/gc || pos($txt) >= length($txt);
                    if ($txt =~ /\G\[(=*)\[(.*?)\]\1\]/gcs) {
                        push @toks, $2;
                    } elsif ($txt =~ /\G"((?:\\.|[^"\\])*)"/gcs) {
                        my $q = $1;
                        $q =~ s/\\(.)/$1/g;
                        push @toks, $q;
                    } elsif ($txt =~ /\G([^\s()#"]+)/gc) {
                        push @toks, $1;
                    } else {
                        pos($txt) += 1;
                    }
                }
                push @cmds, [$cname, \@toks];
            }
            return @cmds;
        };

        my (%fixtures, @tests);
        for my $cf (sort @ctest_files) {
            for my $entry ($parse_cmake->($slurp->($cf))) {
                my ($cname, $toks) = @$entry;
                if ($cname eq "add_test" && @$toks >= 2) {
                    push @tests, $toks;
                } elsif ($cname eq "set_tests_properties") {
                    for (my $i = 0; $i < $#$toks; $i++) {
                        if ($toks->[$i] eq "FIXTURES_SETUP" || $toks->[$i] eq "FIXTURES_REQUIRED") {
                            $fixtures{$_} = 1 for split /;/, $toks->[$i + 1];
                        }
                    }
                }
            }
        }

        my %required;
        for my $t (@tests) {
            my ($tname, $cmd, @args) = @$t;
            my $cmd_rel = $rel_under_build->($cmd);
            $required{$cmd_rel} = 1 if defined $cmd_rel;
            for my $arg ($cmd, @args) {
                my @vals = ($arg);
                push @vals, $1 if $arg =~ /^[A-Za-z_][A-Za-z0-9_]*=(.+)$/s;
                for my $v (@vals) {
                    my $rel = $rel_under_build->($v);
                    next unless defined $rel;
                    if (exists $exec_target{$rel}) {
                        $required{$rel} = 1;
                    } elsif (!defined $cmd_rel) {
                        my ($top) = split m{/}, $rel;
                        next if exists $other_target{$rel} || $fixtures{$top} || $fixtures{$rel};
                        next if $top eq $tname || $rel eq $tname || -e "$build/$rel";
                        $required{$rel} = 1;
                    }
                }
            }
        }
        die "its test list names no program\n" unless %required;
        $required{"ragon-link-tests"} = 1;

        my (%targets, @paths);
        for my $rel (sort keys %required) {
            my $tname = $exec_target{$rel};
            die "cmake has no executable target for $rel\n" unless defined $tname;
            die "ninja has no target for $rel\n" unless $ninja_exec{$rel};
            $targets{$tname} = 1;
            push @paths, $rel;
        }
        my @ordered = ("ragon-link-tests", grep { $_ ne "ragon-link-tests" } @paths);

        open(my $tfh, ">", "$build/build-targets") or die "could not write build-targets\n";
        print $tfh "$_\n" for sort keys %targets;
        close($tfh);
        open(my $pfh, ">", "$build/program-paths") or die "could not write program-paths\n";
        print $pfh "$_\n" for @ordered;
        close($pfh);
    ' "$build" "$(cd "$build" && pwd -P)" 2>&1)"; then
        bad "${err%%$'\n'*}"
        return 1
    fi
    while IFS= read -r name; do
        [ -n "$name" ] && build_targets+=("$name")
    done <"$build/build-targets"
    while IFS= read -r name; do
        [ -n "$name" ] && program_paths+=("$name")
    done <"$build/program-paths"
    [ "${#build_targets[@]}" -gt 0 ] || { bad "its test list names no program"; return 1; }
    # -k 0: every target that does not build is listed, not only the first.
    if ! nice -n 10 cmake --build "$build" -j "$JOBS" --target all "${build_targets[@]}" -- -k 0 >>"$out" 2>&1; then
        grep -E '^FAILED|error:|ld: symbol|Undefined' "$out" | head -n 60
        bad "$(grep -m1 -E 'error:' "$out" | sed "s#$DIR/engine/##" | cut -c1-160 | grep . || echo "the build failed, see $out")"
        return 1
    fi
    for name in "${program_paths[@]}"; do
        [ -x "$build/$name" ] || { bad "the build left out $name"; return 1; }
    done
    targets="$(find "$build" -maxdepth 1 -type f -perm -100 | wc -l | tr -d ' ')"
    rm -rf "$build"
    echo "engine ok: $line, $targets programs built"
}

# The night's build, in the session the run below makes for it.
if [ "${1:-}" = --build ]; then
    inner
    irc=$?
    # The engine's build runs after a red launcher too: neither hides the other.
    engine
    echo "INNER-RC=$irc"
    exit
fi

BUILD="" ID="" OURS="" FOLDER="$(cd "$DIR" && pwd -P)"

# Sets OURS to the live process groups of the build. The build runs in a session of its own, which every
# process it starts is in from its first moment, whatever becomes of its parent and its process group (Ninja
# gives each command a group). One that opens another session is known by the mark in its environment, by its
# parent, by a group that was the build's at the last look, or as an orphan at work in the night's folder:
# macOS hides the environment of its own programs, but not their folder. A lock keeper of mac-hold is no such
# orphan: any job that took its hold from that folder leaves one there, and it holds the lock for all of them.
# This script's own group is never one.
look() {
    local now
    # shellcheck disable=SC2086
    until now="$($PERL -e '
        my ($root, $mark, $self, $folder, @known) = @ARGV;
        my $mac = $^O eq "darwin";
        my (%marked, %group, %mine, %out, %at, %command, @rows, $own, $more, $asked);
        $group{$_} = 1 for @known;
        for (split /\n/, $mac ? `ps -axEww -o pid=,command=` : `ps axeww -o pid=,command=`) {
            $marked{$1} = 1 if /^\s*(\d+) .* MAC_NIGHTLY_RUN=\Q$mark\E( |$)/;
        }
        for ($mac ? split(/\n/, `/usr/sbin/lsof -a -u $< -d cwd -Fpn 2>/dev/null`) : ()) {
            /^p(\d+)/ ? $asked = $1 : /^n(.*)/ && ($at{$asked} = $1);
        }
        for (split /\n/, `ps -axww -o pid=,ppid=,pgid=,sess=,stat=,command=`) {
            my ($pid, $parent, $pgid, $session, $state, $command) = split " ", $_, 6;
            $command{$pid} = $command;
            $own = $pgid if $pid == $self;
            next if $state =~ /^Z/;
            $session = syscall(310, $pid + 0) if $mac;   # getsid: ps on a Mac prints 0
            $mine{$pid} = 1 if $pid == $root || $session == $root || $marked{$pid} || $group{$pgid};
            $at{$pid} = readlink "/proc/$pid/cwd" if !$mac;
            push @rows, [$pid, $parent, $pgid];
        }
        for (@rows) {
            my ($pid, $parent) = @$_;
            my $orphan = $parent == 1 || $command{$parent} =~ m{^(\S*/)?systemd( |$)};
            next if $command{$pid} =~ m{/mac-hold _keep };
            $mine{$pid} = 1 if $orphan && index(($at{$pid} || "") . "/", "$folder/") == 0;
        }
        exit 1 unless defined $own;   # no answer from ps is not an empty list
        do {
            $more = 0;
            for (@rows) { $mine{$_->[0]} = $more = 1 if !$mine{$_->[0]} && $mine{$_->[1]} }
        } while $more;
        for (@rows) { $out{$_->[2]} = 1 if $mine{$_->[0]} && $_->[2] != $own }
        print join " ", sort keys %out;
        ' "$BUILD" "$STAMP" "$$" "$FOLDER" $OURS)"; do sleep 1; done
    OURS="$now"
}

signal_build() { # signal: to every group of the build
    local group
    for group in $OURS; do kill "-$1" -- "-$group" 2>/dev/null; done
}

# Stops every process of the build where it is, so that none starts another one unseen, then sends the signal.
halt_and() { # signal
    local before=none
    look
    while [ "$OURS" != "$before" ]; do
        before="$OURS"
        signal_build STOP
        look
    done
    signal_build "$1"
    signal_build CONT
}

# Ends the whole build and returns once nothing of it is left.
stop_build() {
    [ "$BUILD" != ended ] || return 0
    BUILD="${BUILD:-$(jobs -p)}"   # a signal can come before the line that notes it
    [ -n "$BUILD" ] || return 0
    local i
    # Until it has its session it is still in this script's group.
    while kill -0 "$BUILD" 2>/dev/null && [ "$(ps -o pgid= -p "$BUILD" | tr -d ' ')" != "$BUILD" ]; do sleep 0.1; done
    halt_and TERM
    for i in 1 2 3 4 5 6 7 8 9 10; do
        look
        [ -n "$OURS" ] || break
        sleep 0.5
    done
    while [ -n "$OURS" ]; do
        halt_and KILL
        sleep 0.2
        look
    done
    BUILD=ended
}

# The build first, then the hold.
end_build() {
    trap '' TERM INT HUP
    stop_build
    [ -z "$ID" ] || "$HOLD" release "$ID" >/dev/null 2>&1
    ID=""
}

# One run at a time: a lock directory with the pid; a dead pid's lock is taken over.
LOCK="$DIR/lock"
if ! mkdir "$LOCK" 2>/dev/null; then
    sleep 2   # the owner writes its pid just after mkdir
    if kill -0 "$(cat "$LOCK/pid" 2>/dev/null)" 2>/dev/null; then
        result skip "a previous run is still going (pid $(cat "$LOCK/pid"))"
        exit 3
    fi
    # That run was killed or the Mac went down: only its own hold, another folder's run may have one too.
    [ ! -s "$LOCK/hold" ] || "$HOLD" release "$(cat "$LOCK/hold")" >/dev/null 2>&1
    rm -rf "$LOCK"
    mkdir "$LOCK" || { result skip "lock busy"; exit 3; }
fi
echo $$ > "$LOCK/pid"
trap 'end_build; rm -rf "$LOCK"' EXIT
trap 'end_build; result fail "stopped by a signal"; exit 1' TERM INT HUP

# By hand: the engine's half alone, on standard output. It uses the night's checkout, so it takes the same lock.
if [ "${1:-}" = --engine ]; then
    engine
    exit
fi

"$PERL" -e 'exit 0' 2>/dev/null || { result fail "$PERL is not there: a build could not be stopped"; exit 1; }

# A shared mac-hold: refused (rc 75) while a timing hold lives. It ends when this script gives it back, once
# nothing of the build is left, or when this script is gone (owner, --pid), never by the clock. From /, as the
# keeper it may start serves other holds too and must not look like an orphan of this folder.
if [ -x "$HOLD" ]; then
    ID="$(cd / && "$HOLD" hold shared mac-nightly-launcher owner --pid $$ --note "until its build has ended" 2>"$LOG.hold")"
    hrc=$?
    if [ $hrc -eq 75 ]; then
        result skip "the Mac holds a timing hold (mac-hold refused a shared one)"
        exit 3
    fi
    [ -n "$ID" ] || { result skip "mac-hold gave no hold (rc $hrc), see $LOG.hold"; exit 3; }
    echo "$ID" > "$LOCK/hold"
fi

# shellcheck disable=SC2016
MAC_NIGHTLY_RUN="$STAMP" "$PERL" -MPOSIX -e 'POSIX::setsid() > 0 or die "setsid: $!"; exec @ARGV or die "exec: $!"' \
    "$BASH" "$0" --build </dev/null >>"$LOG" 2>&1 &
BUILD=$!
late=0
while kill -0 "$BUILD" 2>/dev/null; do
    if [ $(( $(date +%s) - START )) -ge $((MINUTES * 60)) ]; then
        late=1
        break
    fi
    look
    sleep 1
done
end_build   # also after a build that ended by itself: nothing it left behind outlives the hold
if [ $late = 1 ]; then
    result fail "time limit of $MINUTES minutes reached"
    exit 1
fi
[ -s "$LOG" ] || { result skip "no log was written"; exit 3; }
COMMIT="$(grep -m1 '^commit ' "$LOG" | cut -d' ' -f2)"; COMMIT="${COMMIT:--}"

irc="$(grep -a -m1 '^INNER-RC=' "$LOG" | cut -d= -f2)"
# The box proofs' own last line is asked for: a macos_qa.sh from before --box-proofs ignores the option,
# runs the old Mac's daily checks instead and exits 0.
proved=1
grep -a -q '^box proofs (mac): all passed$' "$LOG" || proved=0
engine="$(grep -a -E '^engine (ok|failed): ' "$LOG" | tail -1)"
[ -n "$engine" ] || engine="engine failed: its build did not run"
if [ "${irc:-}" = "0" ] && [ "$proved" = 1 ] && ! grep -a -q '^test result: FAILED' "$LOG" && grep -a -q '^test result: ok' "$LOG"; then
    passed=$(grep -a '^test result: ok' "$LOG" | sed -E 's/.* ([0-9]+) passed.*/\1/' | paste -sd+ - | bc)
    if [ "${engine#engine ok: }" != "$engine" ]; then
        result pass "$passed tests passed, engine ${engine#engine ok: }"
        exit 0
    fi
    result fail "$engine"
    exit 1
fi
# The first thing that failed: a test, else a compile error, else the step that stopped.
first="$(grep -a -m1 -E '^test .* \.\.\. FAILED' "$LOG" | sed -E 's/^test (.*) \.\.\. FAILED/\1/')"
[ -n "$first" ] && first="test $first"
[ -z "$first" ] && first="$(grep -a -m1 -E '^error(\[E[0-9]+\])?:' "$LOG" | cut -c1-160)"
[ -z "$first" ] && first="$(grep -a -m1 -E 'git .* failed|export failed|V8 failed|submodule failed|test Python failed' "$LOG" | cut -c1-120)"
[ -z "$first" ] && [ "${irc:-}" = "0" ] && [ "$proved" = 0 ] && first="the box proofs did not run"
[ -z "$first" ] && first="rc ${irc:-?}, see the log"
[ "${engine#engine failed: }" != "$engine" ] && first="$first; $engine"
result fail "$first"
exit 1
