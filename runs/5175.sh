#!/usr/bin/env bash
# est_minutes=1 needs=none platform=linux scope=shared kit=none
set -euo pipefail

source "${RUN_REPO:?}/runs/common.bash"
export RUSTC_WRAPPER=/fixture/bin/sccache
start_run 5175 'RUN-RESULT issue=%s result=%s platform=%s head=%s needs=none'
if ! bash -c 'test "$TMPDIR" = "$1" && test -z "${RUSTC_WRAPPER:-}"' -- "$fixture"; then
    echo 'The run fixture passed its disposable TMPDIR to a potential sccache launch' >&2
    exit 1
fi

check_ldd_pipefail() {
    local stage=$1 dir="$fixture/ldd-$1" rc=0
    mkdir -p "$dir/bin" "$dir/evidence" "$dir/fixture"
    local tool found
    for tool in awk bash cat chmod grep mkdir rm sed sh tail tee true; do
        found=$(command -v "$tool")
        ln -s "$found" "$dir/bin/$tool"
    done
    cat > "$dir/bin/ldd" <<'SH'
#!/bin/sh
exec awk 'BEGIN { print "\tlibmissing.so.0 => not found"; for (i = 0; i < 5000; i++) print "\tlibc.so.6 => /lib/libc.so.6 (0x00000000)" }'
SH
    chmod +x "$dir/bin/ldd"
    if [[ $stage == precheck ]]; then
        for tool in Xvfb xauth xvfb-run; do
            printf '#!/bin/sh\nexit 0\n' > "$dir/bin/$tool"
            chmod +x "$dir/bin/$tool"
        done
    else
        printf '#!/bin/sh\nprintf "  Candidate: 1.0\\n"\n' > "$dir/bin/apt-cache"
        cat > "$dir/bin/apt-get" <<'SH'
#!/bin/sh
if [ "$1" = "-s" ]; then printf 'Inst xvfb (1.0)\n'; exit 0; fi
if [ "$1" = "download" ]; then : > ./xvfb.deb; exit 0; fi
exit 1
SH
        printf '#!/bin/sh\nprintf "x86_64-linux-gnu\\n"\n' > "$dir/bin/dpkg-architecture"
        cat > "$dir/bin/dpkg-deb" <<'SH'
#!/bin/sh
mkdir -p "$3/usr/bin"
for tool in xvfb-run Xvfb xauth; do
    printf '#!/bin/sh\nexit 0\n' > "$3/usr/bin/$tool"
    chmod +x "$3/usr/bin/$tool"
done
SH
        chmod +x "$dir/bin/apt-cache" "$dir/bin/apt-get" "$dir/bin/dpkg-architecture" "$dir/bin/dpkg-deb"
    fi
    printf '#!/bin/sh\nexit 0\n' > "$dir/Ragon"
    chmod +x "$dir/Ragon"
    PATH="$dir/bin" RUN_EVIDENCE="$dir/evidence" \
        "$BASH" -eo pipefail -c 'source "$1"; fixture=$3 prepare_linux_desktop_runtime "$2"' \
        -- "$RUN_REPO/runs/common.bash" "$dir/Ragon" "$dir/fixture" > "$dir/out" 2>&1 || rc=$?
    [[ $rc == 1 ]] && grep -Fq 'libmissing.so.0 => not found' "$dir/out"
}

check_ldd_pipefail precheck
check_ldd_pipefail post_unpack
finish_run
