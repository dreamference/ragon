#!/bin/bash
# Builds ragon-serve's image (docker/ragon-serve/Dockerfile) from one ragon-engine commit, on an aarch64
# machine that has the engine's build dependencies (the engine's development machine). No GPU is
# used: the build runs at the lowest priority beside whatever holds the GPU.
#
#   scripts/build_ragon_serve_image.sh COMMIT [BINARY]
#   scripts/build_ragon_serve_image.sh --check-image IMAGE     (the anonymity check alone, on any image)
#   scripts/build_ragon_serve_image.sh --platform hip COMMIT [BINARY]   (AMD Strix Halo on Linux, below)
#   scripts/build_ragon_serve_image.sh --advisor-program COMMIT   (the DGX Spark advisor's program, below)
#
# COMMIT is the full ragon-engine commit. Without BINARY, the Release binary is built from a `git
# archive` of ENGINE_REPO at COMMIT with this recipe (cmake Release with Ninja, `ninja
# ragon-serve`); with BINARY, that already-built binary is used, and its build must have been that
# recipe at that commit. The image is tagged IMAGE:<first 12 of COMMIT>; publish it with `docker push`,
# then pin the pushed digest in QWEN38_RAGON_IMAGE (dreamference/hardware/model_matrix_registry.py)
# and the commit in QWEN38_RAGON_ENGINE_COMMIT.
#
# Nothing of the build machine may reach the public image. Compilers write their source and build
# paths into a binary (__FILE__ in folly's and glog's checks, DWARF from the RelWithDebInfo
# dependencies, nvcc's -lineinfo, the linker's RUNPATH), and a build under a home directory once
# published that directory (those images were deleted). So:
# - the dependencies and the engine are built under neutral paths outside any home: DEPS
#   (/opt/ragon-deps) and WORK (/opt/ragon-engine/COMMIT); the script refuses a path under /home/;
# - every compile maps those paths away: the engine with -ffile-prefix-map/-fdebug-prefix-map
#   (WORK's source to /build, DEPS to /deps), the dependencies with the same flags (DEPS to /build)
#   given to getdeps through CFLAGS and CXXFLAGS. nvcc's device line info is not mapped, so it reads
#   the neutral WORK path;
# - the staged binary's RUNPATH loses every entry under DEPS or a home directory and gets
#   $ORIGIN/../lib/ragon-serve instead (patchelf), and libglog.so.1's likewise;
# - after the build, the anonymity check runs `strings -a` over every file of the image's
#   filesystem and over its configuration (labels, history), and fails the build on any hit for
#   /home/, the build machine's login name and home directory name, every entry of the anonymity
#   denylist (~/.config/dreamference/anonymity-denylist.txt, required; never printed) and "gx10". A hit in a file that is byte-for-byte the pinned base image's, a distribution
#   package's file matching its dpkg md5sum, or Python bytecode compiled from such a file with the
#   same hit (copyright files naming other people, /etc/passwd's ubuntu user, NVIDIA's own build
#   paths, stdlib docstrings) is third-party content: listed, not fatal. On a hit
#   the check prints the file and the count, never the matched text.
#
# The dependencies (proxygen with folly, fizz, wangle, mvfst, glog, ...; ragon-engine docs/V0.md),
# built once per machine, in a proxygen checkout at DEPS/src/proxygen. Check out PROXYGEN_SHA
# below with git checkout --detach before building the dependencies:
#
#   M="-ffile-prefix-map=/opt/ragon-deps=/build -fdebug-prefix-map=/opt/ragon-deps=/build"
#   HOME=/opt/ragon-deps/home CCACHE_DISABLE=1 CFLAGS="$M" CXXFLAGS="$M" nice -n 19 \
#     python3 build/fbcode_builder/getdeps.py build --no-tests --allow-system-packages \
#     --scratch-path /opt/ragon-deps/scratch --install-prefix /opt/ragon-deps/proxygen proxygen
#
# (/opt/ragon-deps made by root and given to the build user; ccache off so that no object compiled
# under another path comes back from its cache.)
#
# Structured output: the engine is built with -DRAGON_GRAMMAR=ON on both platforms (its grammar library; structured
# output is then on by default in ragon-serve, RAGON_STRUCTURED=0 turns it off) against the XGrammar
# prebuilt at DEPS/xgrammar (static, linked into the binary, so the image needs no library for it).
# The lanes' prebuilt (~/ragon-deps/xgrammar, ragon-engine scripts/build_xgrammar.sh) was compiled
# under a home directory and carries that path in its assertion strings, so it is not used: the same
# pinned source (v0.2.8, 97787376, dlpack its only submodule) is copied to DEPS/src/xgrammar and built
# once per machine, offline, with ragon-engine's scripts/build_xgrammar.sh recipe (its config.cmake)
# and the paths mapped away:
#
#   M="-ffile-prefix-map=/opt/ragon-deps=/build -fdebug-prefix-map=/opt/ragon-deps=/build"
#   cmake -S /opt/ragon-deps/src/xgrammar -B /opt/ragon-deps/src/xgrammar/build-ragon -DCMAKE_BUILD_TYPE=Release \
#     -DCMAKE_C_COMPILER=gcc -DCMAKE_CXX_COMPILER=g++ -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
#     -DCMAKE_C_FLAGS="-fno-lto $M" -DCMAKE_CXX_FLAGS="-fno-lto $M" -DCMAKE_INSTALL_PREFIX=/opt/ragon-deps/xgrammar
#   cmake --build ... -j 8 && cmake --install ...
#
# (build_xgrammar.sh itself fetches and sets CMAKE_CXX_FLAGS, which drops CXXFLAGS' maps). The
# script refuses an archive that names /home/ before it configures.
#
# Vision: a ragon-serve built with vision
# starts with `--vision on` by default and then needs libpng16-16t64, libwebp7 and libjpeg-turbo8
# in the image (libnvjpeg optional), or it does not start. Add them to docker/ragon-serve/Dockerfile's
# apt list with that engine, and check the image's ldd output again.
#
# --platform hip: ragon-serve-hip's image (docker/ragon-serve-hip/Dockerfile, linux/amd64) for AMD
# Strix Halo (gfx1151) on Linux. An optional HIP BINARY must be in the complete build directory
# beside ragon-run, the test executables and CTestTestfile.cmake. Build on x86-64 Ubuntu 24.04 with the engine's apt
# dependencies and a TheRock dist directory (ROCM, required; the engine's HIP Linux recipe,
# scripts/hip_linux_compile_check.sh in ragon-engine). The engine is built from a `git archive` of
# ENGINE_REPO at COMMIT under WORK (neutral, as above) with TheRock's clang for gfx1151, both WORK's
# source and ROCM mapped away (-ffile-prefix-map to /build and /opt/rocm) and no RUNPATH; the image
# finds TheRock's libraries through LD_LIBRARY_PATH=/opt/rocm/lib. The TheRock libraries staged are the
# binary's `ldd` closure under ROCM, copied in TheRock's layout (their RUNPATHs are $ORIGIN-relative), plus ROCr's dlopened AQLprofile,
# with libdrm_amdgpu's amdgpu.ids and the licence files of HIP, ROCr, Comgr, rocprofiler-register,
# rocm-core and TheRock's NOTICES.txt. The HIP build has no proxygen or glog, so neither is staged or
# required; it links the grammar library against the same XGrammar prebuilt as the CUDA build (DEPS/xgrammar,
# built on the x86-64 machine with the recipe above: gcc's libstdc++ is the one TheRock's clang links), and
# XGrammar's licence texts (with dlpack's and picojson's) are staged beside TheRock's. A file under /opt/rocm that is byte-for-byte ROCM's own is third-party
# content for the anonymity check (TheRock's build paths). Two builds of one COMMIT at the same WORK
# give the same ragon-serve bytes (its sha256 is the image's ai.dreamference.ragon-serve.sha256
# label); at two WORK paths they differ in the HIP compilation-unit ids (__hip_cuid_*), which clang
# hashes from each source file's path, so reproduce a build at its WORK.
#
# --advisor-program: ragon-glm53-pair, which runs on a DGX Spark itself and not in a container, as
# the file a release carries (WORK/ragon-glm53-pair-aarch64-unknown-linux-gnu.gz). The source, flags and
# mapped paths are the CUDA image's. A node needs neither the CUDA toolkit nor developer packages, so the
# CUDA runtime, PCRE2 and ICU are linked in statically, there is no RUNPATH, and the build fails on a
# library outside Ubuntu 24.04's base system. The driver's libcuda.so.1 is loaded at run time. The
# program gets the image's anonymity check. The last two lines printed are the SHA-256 sums for
# .github/release-advisor-spark.json; nvcc names its symbols anew in every build, so the pinned file is the
# one that is staged, not a second build.
set -euo pipefail
ENGINE_REPO=${ENGINE_REPO:-$HOME/ragon-engine}
DEPS=${DEPS:-/opt/ragon-deps}
PROXYGEN_SHA=ef29c6c7f438e60e660e76fafc675c3ce8a4adf8
DENYLIST=${DENYLIST:-$HOME/.config/dreamference/anonymity-denylist.txt}
HERE=$(cd "$(dirname "$0")/.." && pwd)
PLATFORM=cuda
if [ "${1:-}" = "--platform" ]; then
    PLATFORM=${2:?usage: build_ragon_serve_image.sh --platform cuda|hip ...}
    shift 2
fi
ADVISOR=
if [ "${1:-}" = "--advisor-program" ]; then
    [ "$PLATFORM" = cuda ] || { echo "--advisor-program is for --platform cuda" >&2; exit 2; }
    ADVISOR=1
    shift
fi
case "$PLATFORM" in
    cuda) DOCKERDIR=$HERE/docker/ragon-serve; BASE_ARG=CUDA_BASE; IMAGE=${IMAGE:-ghcr.io/dreamference/ragon-serve} ;;
    hip) DOCKERDIR=$HERE/docker/ragon-serve-hip; BASE_ARG=UBUNTU_BASE; IMAGE=${IMAGE:-ghcr.io/dreamference/ragon-serve-hip} ;;
    *) echo "--platform is cuda or hip" >&2; exit 2 ;;
esac
BASE=$(sed -n "s/^ARG $BASE_ARG=//p" "$DOCKERDIR/Dockerfile")
ROCM=${ROCM:-}

# One PCRE, case-insensitive: the denylist's entries (Python-style regular expressions) and the
# login and home names of this machine, each as a whole word as tests/test_anonymity.py matches
# them (no letter or digit directly before or after), then the internal machine names and /home/
# anywhere.
identity_pattern() {
    { { grep -v '^[[:space:]]*#' "$DENYLIST" | grep -v '^[[:space:]]*$'; id -un; basename "$HOME"; } \
        | sed 's/.*/(?<![A-Za-z0-9])(?:&)(?![A-Za-z0-9])/'
        printf '%s\n' gx10 /home/; } | paste -sd'|'
}

# The anonymity check: every file of IMAGE's filesystem and its configuration, `strings -a`, against
# the patterns above. Returns non-zero on a hit outside third-party content. SCAN is a scratch
# directory (removed afterwards).
check_image() {
    local image=$1 scan=$2 pat files hits=0 third=0 f n rc src
    [ -s "$DENYLIST" ] || { echo "anonymity check: the denylist $DENYLIST is missing" >&2; return 1; }
    rm -rf "$scan"; mkdir -p "$scan/image" "$scan/base"
    pat=$(identity_pattern)
    # A pattern grep cannot compile would make every count fail, which must not read as clean.
    rc=0; printf 'probe\n' | grep -q -i -P -e "$pat" || rc=$?
    [ "$rc" -le 1 ] || { echo "anonymity check: the patterns do not compile" >&2; return 1; }
    export_fs() {  # image dir
        local cid; cid=$(docker create "$1" true)
        docker export "$cid" | tar -x -C "$2" --no-same-owner --no-same-permissions 2>/dev/null || true
        docker rm "$cid" > /dev/null
        chmod -R u+rX "$2" 2>/dev/null || true
    }
    export_fs "$image" "$scan/image"
    export_fs "$BASE" "$scan/base"
    # md5sums of the distribution packages installed in the image (path without its leading /).
    cat "$scan"/image/var/lib/dpkg/info/*.md5sums 2>/dev/null | awk '{print $2" "$1}' | sort -u > "$scan/dpkg.md5" || true
    files=$(cd "$scan/image" && find . -type f | sed 's|^\./||' | sort)
    while IFS= read -r f; do
        [ -n "$f" ] || continue
        n=$(strings -a "$scan/image/$f" | grep -c -i -P -e "$pat" || true)
        [ "$n" -gt 0 ] || continue
        if [ -f "$scan/base/$f" ] && cmp -s "$scan/image/$f" "$scan/base/$f"; then
            echo "  third-party (base image): /$f ($n)" >&2; third=$((third + 1)); continue
        fi
        if [ -n "$ROCM" ] && [[ "$f" == opt/rocm/* ]] && cmp -s "$scan/image/$f" "$ROCM/${f#opt/rocm/}"; then
            echo "  third-party (TheRock file, identical to ROCM's): /$f ($n)" >&2; third=$((third + 1)); continue
        fi
        if grep -q -F -x "$f $(md5sum < "$scan/image/$f" | cut -d' ' -f1)" "$scan/dpkg.md5"; then
            echo "  third-party (package file, md5 verified): /$f ($n)" >&2; third=$((third + 1)); continue
        fi
        # Bytecode python3's postinst compiled from a package's source that has the same hit.
        src=$(sed -n 's|^\(.*\)/__pycache__/\([^.]*\)\.cpython-[0-9]*\.pyc$|\1/\2.py|p' <<< "$f")
        if [ -n "$src" ] && [ -f "$scan/image/$src" ] \
            && grep -q -F -x "$src $(md5sum < "$scan/image/$src" | cut -d' ' -f1)" "$scan/dpkg.md5" \
            && strings -a "$scan/image/$src" | grep -q -i -P -e "$pat"; then
            echo "  third-party (compiled from package file /$src): /$f ($n)" >&2; third=$((third + 1)); continue
        fi
        echo "  HIT: /$f ($n strings)" >&2; hits=$((hits + 1))
    done <<< "$files"
    n=$( { docker image inspect "$image"; docker history --no-trunc "$image"; } | grep -c -i -P -e "$pat" || true)
    [ "$n" -gt 0 ] && { echo "  HIT: the image's configuration or history ($n lines)" >&2; hits=$((hits + 1)); }
    echo "anonymity check of $image: $(wc -l <<< "$files") files, $hits with hits, $third third-party" >&2
    rm -rf "$scan"
    [ "$hits" -eq 0 ]
}

if [ "${1:-}" = "--check-image" ]; then
    check_image "${2:?usage: build_ragon_serve_image.sh --check-image IMAGE}" "${SCAN:-/tmp/ragon-serve-scan-$$}"
    exit
fi

COMMIT=${1:?usage: build_ragon_serve_image.sh COMMIT [BINARY]}
BINARY=${2:-}
WORK=${WORK:-/opt/ragon-engine/$COMMIT}
[[ "$COMMIT" =~ ^[0-9a-f]{40}$ ]] || { echo "COMMIT must be the full 40-character commit" >&2; exit 2; }
for d in "$WORK" "$DEPS"; do
    case "$d/" in /home/*|"$HOME"/*) echo "$d is under a home directory: build under a neutral path (see above)" >&2; exit 2 ;; esac
done
mkdir -p "$WORK/context"
log() { echo "$(date -u +%FT%TZ) $*" | tee -a "$WORK/build.log" >&2; }
# The XGrammar prebuilt both platforms' engine builds link (see above): under DEPS, never under a home directory.
require_xgrammar() {
    XGRAMMAR=$DEPS/xgrammar
    [ -f "$XGRAMMAR/lib/libxgrammar.a" ] || { log "no XGrammar at $XGRAMMAR (see above)"; exit 1; }
    if strings -a "$XGRAMMAR/lib/libxgrammar.a" | grep -q -e /home/ -e "$HOME"; then
        log "$XGRAMMAR/lib/libxgrammar.a names a home directory: rebuild it with the paths mapped (see above)"; exit 1
    fi
}
# XGrammar is linked statically on both platforms, including these bundled headers.
stage_xgrammar_licenses() {
    local dest=$1 xsrc=$DEPS/src/xgrammar notice
    mkdir -p "$dest"
    cp "$xsrc/LICENSE" "$dest/LICENSE"
    cp "$xsrc/3rdparty/dlpack/LICENSE" "$dest/dlpack-LICENSE"
    sed '/\*\//q' "$xsrc/3rdparty/picojson/picojson.h" > "$dest/picojson-LICENSE"
    for notice in LICENSE dlpack-LICENSE picojson-LICENSE; do
        [ -s "$dest/$notice" ] || { log "empty XGrammar notice: $notice"; exit 1; }
    done
}
# A build without the grammar library serves no structured output, on either platform: refuse it (its startup
# line is compiled in only with RAGON_GRAMMAR).
require_grammar() {
    grep -q -a -F "structured output on:" "$BINARY" || { log "$BINARY was built without -DRAGON_GRAMMAR=ON"; exit 1; }
}

if [ "$PLATFORM" = hip ]; then
    [ -n "$ROCM" ] && [ -x "$ROCM/llvm/bin/clang++" ] || { log "ROCM must name a TheRock dist directory"; exit 1; }
    ROCM=$(cd "$ROCM" && pwd)
    export LD_LIBRARY_PATH=$ROCM/lib
    if [ -z "$BINARY" ]; then
        if [ ! -d "$WORK/src" ]; then
            git -C "$ENGINE_REPO" fetch -q origin || true
            mkdir -p "$WORK/src"
            git -C "$ENGINE_REPO" archive "$COMMIT" | tar -x -C "$WORK/src"
            echo "$COMMIT" > "$WORK/src/.engine-commit"
        fi
        [ "$(cat "$WORK/src/.engine-commit")" = "$COMMIT" ] || { log "$WORK/src is not $COMMIT"; exit 1; }
        MAPS="-ffile-prefix-map=$WORK/src=/build -ffile-prefix-map=$ROCM=/opt/rocm"
        require_xgrammar
        log "configure $COMMIT (HIP, gfx1151, TheRock $(cat "$ROCM/.info/version" 2>/dev/null || echo unknown))"
        PATH=$ROCM/bin:$PATH cmake -S "$WORK/src" -B "$WORK/src/build" -G Ninja -DRAGON_BACKEND=hip -DCMAKE_BUILD_TYPE=Release \
            -DCMAKE_HIP_COMPILER="$ROCM/llvm/bin/clang++" -DCMAKE_CXX_COMPILER="$ROCM/llvm/bin/clang++" \
            -DCMAKE_C_COMPILER="$ROCM/llvm/bin/clang" -DCMAKE_PREFIX_PATH="$ROCM" \
            -DCMAKE_HIP_ARCHITECTURES=gfx1151 -DCMAKE_CXX_SCAN_FOR_MODULES=OFF -DCMAKE_SKIP_RPATH=ON \
            -DRAGON_GRAMMAR=ON -DRAGON_XGRAMMAR_PREFIX="$XGRAMMAR" \
            -DCMAKE_C_FLAGS="$MAPS" -DCMAKE_CXX_FLAGS="$MAPS" -DCMAKE_HIP_FLAGS="$MAPS"
        log "build"
        PATH=$ROCM/bin:$PATH nice -n 19 ninja -C "$WORK/src/build"
        BINARY=$WORK/src/build/ragon-serve
    fi
    require_grammar
    ! readelf -d "$BINARY" | grep -q -E 'RPATH|RUNPATH' || { log "$BINARY has a RUNPATH: build it with -DCMAKE_SKIP_RPATH=ON"; exit 1; }
    rm -rf "$WORK/context"; mkdir -p "$WORK/context/rocm" "$WORK/context/licenses"
    build=$(cd "$(dirname "$BINARY")" && pwd)
    cp "$BINARY" "$WORK/context/ragon-serve"
    cp "$build/ragon-run" "$WORK/context/"
    mkdir -p "$WORK/context/build"
    cp "$build"/ragon-*-tests "$WORK/context/build/"
    # CTest records absolute paths. Relocate the manifest with the test executables.
    sed "s|$build|/opt/ragon/build|g" "$build/CTestTestfile.cmake" > "$WORK/context/build/CTestTestfile.cmake"
    mkdir -p "$WORK/context/rocm/lib"
    cp -L "$ROCM/lib/libhsa-amd-aqlprofile64.so" "$WORK/context/rocm/lib/"
    # TheRock's part of the binary's closure, each file under its soname in TheRock's layout.
    if ldd "$BINARY" | grep -q "not found"; then ldd "$BINARY" | grep "not found" >&2; log "a library is missing on this machine"; exit 1; fi
    ldd "$BINARY" | awk -v r="$ROCM/" 'index($3, r) == 1 {print $3}' | while IFS= read -r lib; do
        mkdir -p "$WORK/context/rocm/$(dirname "${lib#"$ROCM"/}")"
        cp -L "$lib" "$WORK/context/rocm/${lib#"$ROCM"/}"
    done
    mkdir -p "$WORK/context/rocm/lib/rocm_sysdeps/share/libdrm"
    cp "$ROCM/lib/rocm_sysdeps/share/libdrm/amdgpu.ids" "$WORK/context/rocm/lib/rocm_sysdeps/share/libdrm/"
    for c in hip rocr hsa-amd-aqlprofile amd_comgr rocprofiler-register rocm-core; do
        mkdir -p "$WORK/context/licenses/$c"
        cp "$ROCM"/share/doc/"$c"/LICENSE* "$WORK/context/licenses/$c/"
    done
    cp "$ROCM/share/doc/NOTICES.txt" "$WORK/context/licenses/NOTICES.txt"
    cp "$DOCKERDIR/THIRD_PARTY_LICENSES.md" "$WORK/context/licenses/"
    # XGrammar is linked in statically: its licence, dlpack's and picojson's (the comment that opens its header).
    stage_xgrammar_licenses "$WORK/context/licenses/xgrammar"
    # Every staged TheRock file is named, with its licence, in THIRD_PARTY_LICENSES.md.
    unlisted=$(cd "$WORK/context/rocm/lib" && find . -type f | sed 's|^\./||' | while IFS= read -r f; do
        grep -q -F "| $f |" "$DOCKERDIR/THIRD_PARTY_LICENSES.md" || echo "$f"; done)
    [ -z "$unlisted" ] || { log "not in THIRD_PARTY_LICENSES.md (add it with its licence): $unlisted"; exit 1; }
    SHA=$(sha256sum "$WORK/context/ragon-serve" | cut -d' ' -f1)
    cp "$DOCKERDIR/Dockerfile" "$WORK/context/Dockerfile"
    TAG="$IMAGE:${COMMIT:0:12}"
    log "image $TAG from ragon-serve $SHA ($(find "$WORK/context/rocm" -name '*.so*' | wc -l) TheRock libraries)"
    nice -n 19 docker build --pull=false --platform linux/amd64 \
        --build-arg ENGINE_COMMIT="$COMMIT" --build-arg BINARY_SHA256="$SHA" \
        --build-arg CREATED="$(date -u +%FT%TZ)" -t "$TAG" "$WORK/context"
    # Every library resolves in the image, and the binary prints its usage (exit 2 without --model)
    # without a GPU device.
    if docker run --rm --entrypoint sh "$TAG" -c 'ldd /usr/local/bin/ragon-serve | grep -q "not found"'; then
        docker run --rm --entrypoint ldd "$TAG" /usr/local/bin/ragon-serve | grep "not found" >&2
        log "a library is missing in the image"; exit 1
    fi
    usage=$(docker run --rm "$TAG" ragon-serve 2>&1 || true)
    [[ "$usage" == "usage: ragon-serve"* ]] || { log "ragon-serve does not run in the image: $usage"; exit 1; }
    log "anonymity check"
    check_image "$TAG" "$WORK/scan" || { log "the image carries an identifier of the build machine: not publishable"; exit 1; }
    log "built $TAG (ragon-serve $SHA, commit $COMMIT)"
    echo "$TAG"
    exit 0
fi

# The CUDA engine's source at COMMIT, configured in the build directory $1 with the cmake arguments after it.
configure_cuda() {
    local build=$1 proxygen=$DEPS/src/proxygen proxygen_head
    shift
    if ! proxygen_head=$(git -C "$proxygen" rev-parse --verify HEAD 2>/dev/null); then
        log "no proxygen checkout at $proxygen (expected $PROXYGEN_SHA)"; exit 1
    fi
    if [ "$proxygen_head" != "$PROXYGEN_SHA" ]; then
        log "proxygen checkout is $proxygen_head, expected $PROXYGEN_SHA"; exit 1
    fi
    if ! git -C "$proxygen" diff --quiet HEAD --; then
        log "proxygen checkout has tracked changes; expected clean $PROXYGEN_SHA"; exit 1
    fi
    if [ ! -d "$WORK/src" ]; then
        git -C "$ENGINE_REPO" fetch -q origin || true
        mkdir -p "$WORK/src"
        git -C "$ENGINE_REPO" archive "$COMMIT" | tar -x -C "$WORK/src"
        echo "$COMMIT" > "$WORK/src/.engine-commit"
    fi
    [ "$(cat "$WORK/src/.engine-commit")" = "$COMMIT" ] || { log "$WORK/src is not $COMMIT"; exit 1; }
    export PATH=/usr/local/cuda/bin:$PATH
    MAPS="-ffile-prefix-map=$WORK/src=/build -fdebug-prefix-map=$WORK/src=/build -ffile-prefix-map=$DEPS=/deps -fdebug-prefix-map=$DEPS=/deps"
    require_xgrammar
    log "configure $COMMIT"
    cmake -S "$WORK/src" -B "$build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DRAGON_PROXYGEN_PREFIX="$DEPS/proxygen" \
        -DRAGON_GRAMMAR=ON -DRAGON_XGRAMMAR_PREFIX="$XGRAMMAR" \
        -DRAGON_FBCODE_CMAKE="$DEPS/src/proxygen/build/fbcode_builder/CMake" \
        -DCMAKE_CXX_FLAGS="$MAPS" -DCMAKE_CUDA_FLAGS="-Xcompiler=${MAPS// /,}" "$@"
}

if [ -n "$ADVISOR" ]; then
    name=ragon-glm53-pair
    build=$WORK/src/build-advisor
    libs=/usr/lib/aarch64-linux-gnu
    cudart=$(readlink -f /usr/local/cuda)/targets/sbsa-linux/lib/libcudart_static.a
    for lib in "$cudart" "$libs/libicuuc.a" "$libs/libicudata.a" "$libs/libpcre2-8.a"; do
        [ -f "$lib" ] || { log "no static library $lib"; exit 1; }
    done
    configure_cuda "$build" -DCMAKE_SKIP_RPATH=ON -DCUDA_cudart_LIBRARY="$cudart" \
        -DICU_UC_LIBRARY_RELEASE="$libs/libicuuc.a" -DCMAKE_CXX_STANDARD_LIBRARIES="$libs/libicudata.a" \
        -Dpkgcfg_lib_PCRE2_pcre2-8="$libs/libpcre2-8.a" >&2
    log "build $name"
    nice -n 19 ninja -C "$build" -j 4 "$name" >&2
    dynamic=$(readelf -d "$build/$name")
    ! grep -q -E 'RPATH|RUNPATH' <<< "$dynamic" || { log "$name has a RUNPATH"; exit 1; }
    extra=$(sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' <<< "$dynamic" | grep -v -x -E \
        'lib(ssl|crypto)\.so\.3|libstdc\+\+\.so\.6|libgcc_s\.so\.1|lib[cm]\.so\.6|ld-linux-aarch64\.so\.1' || true)
    [ -z "$extra" ] || { log "$name needs libraries a node may lack: $extra"; exit 1; }
    usage=$(CUDA_VISIBLE_DEVICES='' "$build/$name" --help 2>&1 || true)
    [[ "$usage" == "usage: $name"* ]] || { log "$name does not run: $usage"; exit 1; }
    [ -s "$DENYLIST" ] || { log "anonymity check: the denylist $DENYLIST is missing"; exit 1; }
    rc=0
    hits=$(strings -a "$build/$name" | grep -c -i -P -e "$(identity_pattern)") || rc=$?
    [ "$rc" = 1 ] || { log "anonymity check of $name: ${hits:-no} hits, grep exit $rc: not publishable"; exit 1; }
    out=$WORK/$name-aarch64-unknown-linux-gnu.gz
    gzip -9 -n < "$build/$name" > "$out"
    log "built $out (commit $COMMIT)"
    echo "file_sha256 $(sha256sum "$out" | cut -d' ' -f1)"
    echo "program_sha256 $(sha256sum "$build/$name" | cut -d' ' -f1)"
    exit 0
fi

if [ -z "$BINARY" ]; then
    configure_cuda "$WORK/src/build"
    log "build"
    nice -n 19 ninja -C "$WORK/src/build" -j 4 ragon-serve
    BINARY=$WORK/src/build/ragon-serve
fi
require_grammar
stage_xgrammar_licenses "$WORK/context/licenses/xgrammar"
GLOG=$(ldd "$BINARY" | awk '/libglog/ {print $3}')
[ -n "$GLOG" ] && [ -f "$GLOG" ] || { log "libglog.so.1 not found by ldd (is $DEPS built?)"; exit 1; }
cp "$BINARY" "$WORK/context/ragon-serve"
cp -L "$GLOG" "$WORK/context/libglog.so.1"
chmod u+w "$WORK/context/libglog.so.1"
# RUNPATH: the build machine's dependency and home directories out, the image's library directory in.
neutral_rpath() {  # file [first entry]
    local keep
    keep=$(patchelf --print-rpath "$1" | tr ':' '\n' | grep -v -e "^$DEPS" -e "^/home/" -e "^$HOME" -e '^$' | paste -sd: || true)
    keep=${2:-}${2:+${keep:+:}}$keep
    if [ -n "$keep" ]; then patchelf --set-rpath "$keep" "$1"; else patchelf --remove-rpath "$1"; fi
}
neutral_rpath "$WORK/context/ragon-serve" '$ORIGIN/../lib/ragon-serve'
neutral_rpath "$WORK/context/libglog.so.1"
SHA=$(sha256sum "$WORK/context/ragon-serve" | cut -d' ' -f1)
cp "$DOCKERDIR/Dockerfile" "$WORK/context/Dockerfile"
TAG="$IMAGE:${COMMIT:0:12}"
log "image $TAG from ragon-serve $SHA"
nice -n 19 docker build --pull=false \
    --build-arg ENGINE_COMMIT="$COMMIT" --build-arg BINARY_SHA256="$SHA" \
    --build-arg CREATED="$(date -u +%FT%TZ)" -t "$TAG" "$WORK/context"
# The image must load the binary: every library resolves (libcuda.so.1 comes from the container
# toolkit at run time), and it prints its usage (exit 2 without --model) without touching the GPU.
if docker run --rm --entrypoint sh "$TAG" -c 'ldd /usr/local/bin/ragon-serve | grep -v libcuda.so | grep -q "not found"'; then
    docker run --rm --entrypoint ldd "$TAG" /usr/local/bin/ragon-serve | grep "not found" >&2
    log "a library is missing in the image"; exit 1
fi
usage=$(docker run --rm --gpus all "$TAG" ragon-serve 2>&1 || true)
[[ "$usage" == "usage: ragon-serve"* ]] || { log "ragon-serve does not run in the image: $usage"; exit 1; }
log "anonymity check"
check_image "$TAG" "$WORK/scan" || { log "the image carries an identifier of the build machine: not publishable"; exit 1; }
log "built $TAG (ragon-serve $SHA, commit $COMMIT)"
echo "$TAG"
