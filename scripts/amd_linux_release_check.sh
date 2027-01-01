#!/usr/bin/env bash
# The release check for the AMD Strix Halo Linux node, run by the release operator on each RC. A
# hosted runner has no AMD GPU and the box is a shared dual-boot machine, so there is no
# self-hosted runner: this script goes to the box over ssh and prints ONE line.
#
#   scripts/amd_linux_release_check.sh --host SSH_HOST --workdir DIR [options]
#
# On the box it, in order:
#   1. takes the GPU lock (flock; fails if a lane or night holds it),
#   2. pulls the pinned ragon-serve-hip image (the QWEN38_RAGON_HIP_IMAGE digest in the registry),
#   3. runs the engine's ctest inside it, with the AMD device set,
#   4. runs the 64-token BF16 smoke (p32k prompt, --max-context 66560, --sessions 1, sparse head,
#      --spec, --ids-out) and compares its ids with scripts/amd_linux_release_check.ids
#      (the common first 64 IDs of the 0.9.10 Windows HIP and GB10 BF16 reference runs),
#   5. runs the quick node checks that need no model: /dev/kfd, the video and render groups, the
#      gfx1151 KFD node, the GPU memory the installer's session fit reads, Docker.
# The output is `AMD_LINUX_RELEASE_CHECK PASS|FAIL ...` and the exit status is 0 only on PASS.
#
# Options:
#   --host H           ssh destination (required; never written into the repository)
#   --workdir DIR      on the box: DIR/models/{qwen3.8-27b-nvfp4,dflash2-scalesearch-2026-11-01,
#                      qwen3.8-27b-sparse-head} and DIR/data/p32k.jsonl
#   --image REF        image to check (default: the registry's pinned ragon-serve-hip digest)
#   --no-pull          require the image to be present in Docker on the remote host
#   --test-dir PATH    ctest directory inside the image (default /opt/ragon/build)
#   --ctest-exclude R  ctest -E regex, named in the output line (for a known, decided failure)
#   --bare DIR         before the image exists: use the engine build in DIR on the box instead of
#                      the image (ctest --no-tests=error --test-dir DIR, DIR/ragon-run), with --rocm DIR/lib on
#                      LD_LIBRARY_PATH. The output line says bare=1.
#   --rocm DIR         ROCm runtime lib directory for --bare
#   --gpu-lock FILE    on the box (default $HOME/.ling-gpu.lock)
#   --lock-wait S      seconds to wait for the GPU lock (default 60, or AMD_LINUX_LOCK_WAIT)
#   --install-from DIR the RC release directory on the box: install it into a fresh isolated HOME
#                      (install.sh --role node --from DIR, without host setup or model start), start
#                      the managed server (ragon-admin server start --port PORT of --engine-url) and
#                      require --expect-model in /v1/models and its right answer to one question
#                      with one exact answer. `server start` and `server stop` act on
#                      containers, user services and an advertisement that every node on the box
#                      shares, whatever the port or HOME. So the check REFUSES before it pulls or
#                      runs anything (install=FAIL(refused: ...), naming what to stop or remove)
#                      unless the box has none of them. Afterwards, also after a failure or
#                      INT/TERM/HUP, it stops and removes what the smoke started and looks again:
#                      anything left is a FAIL.
#   --expect-model ID  model id /v1/models must list after the managed server start
#   --engine-url URL   where the managed server answers: http://127.0.0.1:PORT (default port 8000)
#   --skip-install-smoke  run no install smoke; the output line says install=skipped. Without
#                      this and without --install-from the check FAILs: PASS needs the install proven.
#   --release-version V and --release-head SHA
#                      require the installed launcher to carry the candidate's V+g<short SHA>
#                      stamp and emit the receipt used by release.yml. Requires an install smoke.
#   --expect FILE      expected ids file (default scripts/amd_linux_release_check.ids)
# Environment: AMD_LINUX_SSH names the ssh command (default ssh), AMD_LINUX_LOCK_WAIT, AMD_LINUX_FS a root prefix for /dev
# and /sys and AMD_LINUX_GROUPS the group list, so the tests can stand in for the box.
set -uo pipefail

self="${BASH_SOURCE[0]:-}"
here="$(cd "$(dirname "${self:-.}")" && pwd)"
repo="$(dirname "$here")"

mode=local
local_only=()
lock_wait="${AMD_LINUX_LOCK_WAIT:-60}"
release_version="" release_head=""
install_from="" expect_model="" engine_url=http://127.0.0.1:8000 skip_install=0
host="" workdir="" image="" testdir=/opt/ragon/build exclude="" bare="" rocm="" lock='$HOME/.ling-gpu.lock'
expect="$here/amd_linux_release_check.ids"
while [ $# -gt 0 ]; do
  case "$1" in
    --remote) mode=remote ;;
    --host) host="$2"; shift ;;
    --workdir) workdir="$2"; shift ;;
    --no-pull) local_only=(--no-pull) ;;
    --image) image="$2"; shift ;;
    --test-dir) testdir="$2"; shift ;;
    --ctest-exclude) exclude="$2"; shift ;;
    --install-from) install_from="$2"; shift ;;
    --expect-model) expect_model="$2"; shift ;;
    --engine-url) engine_url="$2"; shift ;;
    --release-version) release_version="${2:-}"; shift ;;
    --release-head) release_head="${2:-}"; shift ;;
    --skip-install-smoke) skip_install=1 ;;
    --bare) bare="$2"; shift ;;
    --rocm) rocm="$2"; shift ;;
    --gpu-lock) lock="$2"; shift ;;
    --expect) expect="$2"; shift ;;
    --expect-ids) expect_ids="$2"; shift ;;
    --lock-wait) lock_wait="$2"; shift ;;
    *) echo "AMD_LINUX_RELEASE_CHECK FAIL unknown argument $1"; exit 2 ;;
  esac
  shift
done
if [[ -n "$release_version$release_head" ]] && {
    ! [[ "$release_version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(\.[0-9]+)?(-[0-9A-Za-z.]+)?$ &&
         "$release_head" =~ ^[0-9a-f]{40}$ && "$skip_install" == 0 &&
         -n "$install_from" && -n "$expect_model" ]];
}; then
  echo "AMD_LINUX_RELEASE_CHECK FAIL a release receipt needs a version, full head, and install smoke"
  exit 2
fi
if [ "$mode" = remote ]; then
  for v in workdir bare rocm expect_ids install_from; do
    case "${!v:-}" in "~"|"~/"*) printf -v "$v" %s "$HOME${!v#\~}" ;; esac
  done
fi

if [ "$mode" = local ]; then
  [ -n "$host" ] && [ -n "$workdir" ] || { echo "AMD_LINUX_RELEASE_CHECK FAIL --host and --workdir are required"; exit 2; }
  if [ -z "$image" ] && [ -z "$bare" ]; then
    image="$(grep -hoE 'ghcr\.io/dreamference/ragon-serve-hip@sha256:[0-9a-f]{64}' \
      "$repo/dreamference/hardware/model_matrix_registry.py" | head -1)"
  fi
  if [ -z "$bare" ]; then
    case "$image" in
      "") echo "AMD_LINUX_RELEASE_CHECK FAIL no ragon-serve-hip image pinned in the registry"; exit 1 ;;
      *@sha256:0000000000000000000000000000000000000000000000000000000000000000)
        echo "AMD_LINUX_RELEASE_CHECK FAIL the registry still holds the placeholder digest (image not built)"; exit 1 ;;
    esac
  fi
  [ -r "$expect" ] || { echo "AMD_LINUX_RELEASE_CHECK FAIL no expected ids at $expect"; exit 2; }
  ids="$(tr -d '\r\n ' < "$expect")"
  ssh_cmd="${AMD_LINUX_SSH:-ssh}"
  q() { printf '%q ' "$@"; }
  args="$(q --remote ${local_only[@]+"${local_only[@]}"} --workdir "$workdir" --image "$image" --test-dir "$testdir" --ctest-exclude "$exclude" \
    --bare "$bare" --rocm "$rocm" --install-from "$install_from" --expect-model "$expect_model" --engine-url "$engine_url" --release-version "$release_version" --release-head "$release_head" $([ "$skip_install" = 1 ] && echo --skip-install-smoke) --gpu-lock "$lock" --lock-wait "$lock_wait" --expect-ids "$ids")"
  # The script itself is the remote program: no file is copied to the box.
  $ssh_cmd "$host" "bash -s -- $args" < "$self"
  exit $?
fi

# ---- on the box ----
eval "lock=$lock"
fails=()
res_pull=skip res_ctest=skip res_smoke=skip res_quick=skip

exec 9>"$lock" || { echo "AMD_LINUX_RELEASE_CHECK FAIL cannot open the GPU lock"; exit 1; }
if ! flock -w "$lock_wait" 9; then
  echo "AMD_LINUX_RELEASE_CHECK FAIL the GPU lock is held (a lane or a night has the box)"; exit 1
fi

fs="${AMD_LINUX_FS:-}"
amd_args=(--device /dev/kfd --device /dev/dri)
if gid=$(stat -Lc %g -- "$fs/dev/kfd" 2>/dev/null); then
  groups=("$gid")
  for node in "$fs"/dev/dri/renderD*; do
    gid=$(stat -Lc %g -- "$node" 2>/dev/null) || continue
    [[ " ${groups[*]} " == *" $gid "* ]] || groups+=("$gid")
  done
else
  groups=(video render)
fi
for gid in "${groups[@]}"; do amd_args+=(--group-add "$gid"); done
amd_args+=(--security-opt seccomp=unconfined --ipc=host --ulimit memlock=-1)
engine_env=(-e RAGON_NOLOG=1 -e RAGON_PROBE_SKIP=1)
# Inside the image the two directories are mounted at /models and /data; bare, they are read in place.
if [ -z "$bare" ]; then mp=/models dp=/data; else mp="$workdir/models" dp="$workdir/data"; fi
smoke_args=(--model "$mp/qwen3.8-27b-nvfp4" --max-context 66560 --sessions 1
  --draft "$mp/dflash2-scalesearch-2026-11-01" --sparse-head-dir "$mp/qwen3.8-27b-sparse-head"
  --spec --ids-out --prompts-file "$dp/p32k.jsonl" --max-tokens 64)

# ---- the install smoke's one rule (#2159): the box holds nothing of a node before, and nothing after ----
advert="$fs/etc/avahi/services/ragon-node.service"
# What `server start` creates under names of its own, besides the server and its gate.
smoke_network=dreamference-sidecars smoke_volume=dreamference-stt-cache
# The user services `server start` and `server stop` stop, start or restart.
node_units=(ragon-psi-guard.service ragon-accounts.service ragon-gate-web.service ragon-app-server.service
  ragon-web.service 'ragon-cluster-node*' 'ragon-index-*.scope')

# The port as `ragon-admin` reads it, and the two that the product derives from it (ModelGate.engine_port, link_port).
case "$engine_url" in http://127.0.0.1:*|http://localhost:*) port="${engine_url#http://*:}"; port="${port%/}" ;; *) port="" ;; esac
[[ "$port" =~ ^[1-9][0-9]{0,4}$ ]] && [ "$port" -le 65535 ] || port=""
beside() { if [ $((port + $1)) -le 65535 ]; then echo $((port + $1)); else echo $((port - $1)); fi; }

# One line for each thing of a node the box holds, or that cannot be looked at; nothing when it is free.
box_holds() {
  local p out published
  [ -n "$port" ] || { echo "--engine-url must be http://127.0.0.1:PORT with a plain decimal port, not $engine_url"; return; }
  for p in "$port" "$(beside 10000)" "$(beside 10200)"; do
    out="$(ss -H -ltnp "sport = :$p" 2>&1)" || { echo "ss cannot list the listeners on port $p"; continue; }
    [ -n "$out" ] || continue
    published="$(docker ps --filter "publish=$p" --format '{{.Names}}' 2>/dev/null | paste -sd, -)"
    echo "port $p is held: $(awk '{ i = index($0, "users:")
      print $4, (i ? substr($0, i) : "by another user (sudo ss -ltnp names the process)") }' <<< "$out" | paste -sd, -)${published:+, container $published}"
  done
  if out="$(docker ps -a --format '{{.Names}}' 2>/dev/null)"; then
    grep '^dreamference-' <<< "$out" | sed 's/^/container /; s/$/ exists (docker rm -f)/'
  else echo "docker cannot list containers"; fi
  if out="$(docker network ls --format '{{.Name}}' 2>/dev/null)"; then
    grep -qx "$smoke_network" <<< "$out" && echo "network $smoke_network exists (docker network rm)"
  else echo "docker cannot list networks"; fi
  if out="$(docker volume ls --format '{{.Name}}' 2>/dev/null)"; then
    grep -qx "$smoke_volume" <<< "$out" && echo "volume $smoke_volume exists (docker volume rm)"
  else echo "docker cannot list volumes"; fi
  # list-unit-files exits 1 when nothing matches, so list-units says whether systemd answers.
  if out="$(systemctl --user list-units --all --plain --no-legend "${node_units[@]}" 2>/dev/null)"; then
    { echo "$out"; systemctl --user list-unit-files --plain --no-legend "${node_units[@]}" 2>/dev/null; } \
      | awk 'NF { print $1 }' | sort -u | sed 's/^/user service /; s/$/ exists (stop it and remove its unit file)/'
  else echo "systemctl --user cannot list the services"; fi
  [ ! -e "$advert" ] || echo "the box is advertised as a node: $advert (ragon-admin node disable)"
}
box_holds_line() { box_holds | paste -sd'|' - | sed 's/|/; /g'; }

# A signal waits for the running step (bash runs a trap only then), so no step outlives the clean-up.
# The clean-up itself, and the start it undoes, ignore signals: they always finish.
log="" iso="" started=0 left="" cancelled=0
clean_up() {
  trap '' INT TERM HUP PIPE
  if [ "$started" = 1 ]; then
    started=0
    ( export HOME="$iso"; "$admin" server stop --port "$port" ) < /dev/null >> "$log/install" 2>&1 || left="server stop rc $?"
    # `server stop` leaves its containers. The box had none of these names just before the start.
    docker rm -f "dreamference-vllm-$port" "dreamference-gate-$port" \
      dreamference-gmail dreamference-image-search dreamference-stt >> "$log/install" 2>&1
    docker network rm "$smoke_network" >> "$log/install" 2>&1
    docker volume rm "$smoke_volume" >> "$log/install" 2>&1
    local held; held="$(box_holds_line)"
    [ -z "$held" ] || left="${left:+$left; }$held"
  fi
  if [ -z "$left" ] && [ -n "$iso" ]; then
    rm -rf "$iso" 2>> "$log/install" || left="$iso cannot be removed (sudo rm -rf)"
    iso=""
  fi
}
finish() {
  clean_up
  [ "$cancelled" = 0 ] || echo "AMD_LINUX_RELEASE_CHECK FAIL cancelled by a signal${left:+, NOT cleaned up: $left}"
  if [ -n "$left" ]; then
    echo "The install smoke is not cleaned up: $left. Its log and HOME are kept in $log; remove it when that is done." >&2
  elif [ -n "$log" ]; then rm -rf "$log"; fi
}
trap finish EXIT
trap 'cancelled=1; exit 130' INT TERM HUP

install_smoke=0
if [ "$skip_install" = 0 ] && [ -n "$install_from" ] && [ -n "$expect_model" ]; then
  install_smoke=1
  busy="$(box_holds_line)"
  if [ -n "$busy" ]; then
    echo "AMD_LINUX_RELEASE_CHECK FAIL pull=skip ctest=skip smoke=skip install=FAIL(refused: $busy) quick=skip"
    exit 1
  fi
fi

log="$(trap '' INT TERM HUP; mktemp -d)" && [ -n "$log" ] || { echo "AMD_LINUX_RELEASE_CHECK FAIL no temporary directory"; exit 1; }

if [ -n "$bare" ]; then
  res_pull=bare
elif [ "${#local_only[@]}" -gt 0 ]; then
  amd_args+=(--pull=never)
  if docker image inspect --format '{{.Id}}' "$image" > "$log/pull" 2>&1; then res_pull=local; else res_pull=FAIL; fails+=(pull); fi
else
  if docker pull -q "$image" > "$log/pull" 2>&1; then res_pull=ok; else res_pull=FAIL; fails+=(pull); fi
fi

if [ "$res_pull" != FAIL ]; then
  ctest_x=()
  [ -n "$exclude" ] && ctest_x=(-E "$exclude")
  if [ -z "$bare" ]; then
    docker run --rm "${amd_args[@]}" "$image" ctest --no-tests=error --test-dir "$testdir" --output-on-failure "${ctest_x[@]}" \
      > "$log/ctest" 2>&1
  else
    LD_LIBRARY_PATH="$rocm" ctest --no-tests=error --test-dir "$bare" --output-on-failure "${ctest_x[@]}" > "$log/ctest" 2>&1
  fi
  ctest_rc=$?
  sumline="$(grep -E 'tests passed' "$log/ctest" | tail -1 | sed -E 's/.*, ([0-9]+) tests failed out of ([0-9]+).*/\1 \2/' | awk 'NF==2{print "passed " ($2-$1) "/" $2}')"
  [ -n "$sumline" ] || sumline="no summary"
  ctest_total="$(printf '%s' "$sumline" | sed -nE 's|.*/([0-9]+)$|\1|p')"
  min_ctest="${AMD_LINUX_MIN_CTEST:-25}"
  if [ $ctest_rc -eq 0 ] && [ "${ctest_total:-0}" -lt "$min_ctest" ]; then
    # ctest exits 0 when it ran one test: the documented engine suite is at least 25 (docs/dev/amd-linux-node.md).
    res_ctest="FAIL(${sumline}, fewer than $min_ctest tests)"; fails+=(ctest)
  elif [ $ctest_rc -eq 0 ]; then res_ctest="ok($sumline${exclude:+, excluding $exclude})"; else res_ctest="FAIL($sumline)"; fails+=(ctest); fi

  if [ -z "$bare" ]; then
    docker run --rm "${amd_args[@]}" "${engine_env[@]}" -v "$workdir/models:/models:ro" -v "$workdir/data:/data:ro" \
      "$image" ragon-run "${smoke_args[@]}" > "$log/smoke.out" 2> "$log/smoke.err"
  else
    LD_LIBRARY_PATH="$rocm" RAGON_NOLOG=1 RAGON_PROBE_SKIP=1 "$bare/ragon-run" \
      "${smoke_args[@]}" > "$log/smoke.out" 2> "$log/smoke.err"
  fi
  smoke_rc=$?
  got="$(tr -d '\r\n ' < "$log/smoke.out")"
  if [ $smoke_rc -ne 0 ]; then
    res_smoke="FAIL(rc $smoke_rc)"; fails+=(smoke)
  elif [ "$got" != "$expect_ids" ]; then
    first=$(printf '%s\n' "$got" | tr ',' '\n' | paste -d' ' - <(printf '%s\n' "$expect_ids" | tr ',' '\n') | awk '$1!=$2{print NR; exit}')
    res_smoke="FAIL(ids differ at ${first:-length})"; fails+=(smoke)
  elif ! grep -q 'drafter head: sparse' "$log/smoke.err"; then
    res_smoke="FAIL(no sparse head)"; fails+=(smoke)
  else
    res_smoke="ok(64 ids)"
  fi
fi

# Install smoke: the RC installed as a node into an isolated HOME, the managed server started,
# the expected model listed and asked one question. A check that only ran ragon-run could PASS with
# a broken installer, and one that only read the list with a model that answers nothing.
if [ "$skip_install" = 1 ]; then res_install=skipped
elif [ "$install_smoke" = 0 ]; then
  res_install="FAIL(--install-from and --expect-model are required, or --skip-install-smoke)"; fails+=(install)
else
  iso="$log/home"
  admin="$iso/.local/bin/ragon-admin"   # only the RC-installed executable counts, never one on the operator's PATH
  # --no-model: without it the installer starts a server itself, on port 8000. --no-host-setup: the box's
  # groups, services and packages stay as they are; the quick checks below read them.
  if ! ( mkdir "$iso" && export HOME="$iso" \
      && bash "$install_from/install.sh" --role node --from "$install_from" --no-app --no-advertise --no-host-setup --no-model \
      && { [ -x "$admin" ] || { echo "the RC install left no $admin"; exit 1; }; } \
      && { if [[ -n "$release_head" ]]; then
        installed="$("$iso/.local/bin/ragon" --version)" &&
          [[ "${installed##* }" == "$release_version+g${release_head:0:12}" ]] ||
          { echo "the RC install did not carry the requested version and head"; exit 1; }
      fi; } ) < /dev/null > "$log/install" 2>&1; then
    res_install="FAIL(the RC did not install)"
  elif busy="$(box_holds_line)"; [ -n "$busy" ]; then
    # Minutes have passed since the first look; `server start` would replace what came up since.
    res_install="FAIL(refused: $busy)"
  else
    started=1
    ( trap '' INT TERM HUP; export HOME="$iso"
      "$admin" server start --port "$port" < /dev/null >> "$log/install" 2>&1 \
        && curl -fsS --noproxy '*' --max-time 10 "http://127.0.0.1:$port/v1/models" > "$log/models" 2>> "$log/install" \
        && python3 -c 'import json,sys; sys.exit(0 if sys.argv[1] in [m.get("id") for m in json.load(open(sys.argv[2])).get("data", [])] else 1)' "$expect_model" "$log/models" \
        && python3 -c 'import json,sys; json.dump({"model": sys.argv[1], "messages": [{"role": "user", "content": "What is 17 times 23? Answer with the number only."}], "max_tokens": 32, "temperature": 0, "chat_template_kwargs": {"enable_thinking": False}}, open(sys.argv[2], "w"))' "$expect_model" "$log/question" \
        && curl -fsS --noproxy '*' --max-time 120 -H 'Content-Type: application/json' -d "@$log/question" "http://127.0.0.1:$port/v1/chat/completions" > "$log/answer" 2>> "$log/install" \
        && python3 -c 'import json,re,sys; said=json.load(open(sys.argv[1]))["choices"][0]["message"]["content"]; answer=(said or "").strip().replace("**", ""); sys.exit(0 if re.fullmatch(r"(?:17\s*[*×x]\s*23\s*=\s*)?391\.?", answer) else f"asked for 17 times 23, the model said {said!r}, not 391")' "$log/answer" 2>> "$log/install" )
    inst_rc=$?
    if [ $inst_rc -eq 0 ]; then res_install="ok($expect_model)"; else res_install="FAIL(rc $inst_rc)"; fi
  fi
  clean_up
  [ -z "$left" ] || res_install="FAIL(not cleaned up: $left)"
  [[ "$res_install" == ok* ]] || fails+=(install)
fi

# Quick node checks: no model, no container.
quick_bad=()
groups_now="${AMD_LINUX_GROUPS:-$(id -nG)}"
[ -e "$fs/dev/kfd" ] || quick_bad+=(kfd)
[ -e "$fs/dev/dri" ] || quick_bad+=(dri)
for g in video render; do printf '%s\n' "$groups_now" | tr ' ' '\n' | grep -qx "$g" || quick_bad+=("group-$g"); done
grep -qs 'gfx_target_version 110501' "$fs"/sys/class/kfd/kfd/topology/nodes/*/properties || quick_bad+=(gfx1151)
vram="$(cat "$fs"/sys/class/drm/card*/device/mem_info_vram_total 2>/dev/null | sort -n | tail -1)"
gtt="$(cat "$fs"/sys/class/drm/card*/device/mem_info_gtt_total 2>/dev/null | sort -n | tail -1)"
# One session at 196,608 needs about 42.4 GB usable (VRAM, plus GTT where the kernel line grants it).
usable=$(( ${vram:-0} + ${gtt:-0} ))
[ "${vram:-0}" -ge 42400000000 ] || [ "$usable" -ge 42400000000 ] || quick_bad+=(gpu-memory)
docker info > /dev/null 2>&1 || quick_bad+=(docker)
if [ ${#quick_bad[@]} -eq 0 ]; then res_quick="ok(vram $((${vram:-0} / 1000000000)) GB, gtt $((${gtt:-0} / 1000000000)) GB)"
else res_quick="FAIL(${quick_bad[*]})"; fails+=(quick); fi

verdict=PASS; [ ${#fails[@]} -gt 0 ] && verdict=FAIL
echo "AMD_LINUX_RELEASE_CHECK $verdict pull=$res_pull ctest=$res_ctest smoke=$res_smoke install=$res_install quick=$res_quick image=${image:-none} bare=$([ -n "$bare" ] && echo 1 || echo 0) kernel=$(uname -r)"
if [ "$verdict" = FAIL ]; then
  for f in pull ctest smoke install; do [ -s "$log/$f" ] && tail -n 5 "$log/$f" >&2; done
  [ -s "$log/smoke.err" ] && tail -n 3 "$log/smoke.err" >&2
  exit 1
fi
if [[ -n "$release_head" ]]; then
  printf 'AMD_LINUX_RELEASE_RECEIPT PASS version=%s head=%s install=ok\n' "$release_version" "$release_head"
fi
exit 0
