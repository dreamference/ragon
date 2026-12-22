#!/usr/bin/env bash
# Opt-in integration test. From the checkout, run bash tests/node_provision_ssh/run.sh.
# Image setup needs public package mirrors. The test container has only loopback networking,
# separate controller and node homes, and no host credentials, device or daemon socket mounts.
set -euo pipefail

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)
scratch=$(mktemp -d)
image="ragon-node-provision-test-$(basename "$scratch" | tr '[:upper:]' '[:lower:]')"
cleanup() {
    docker image rm "$image" >/dev/null 2>&1 || true
    rmdir "$scratch"
}
trap cleanup EXIT

docker build --pull=false -q -t "$image" - <<'DOCKERFILE'
FROM python:3.12-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
        avahi-daemon openssh-server rsync \
    && rm -rf /var/lib/apt/lists/* /etc/ssh/ssh_host_*_key*
RUN pip install --no-cache-dir argon2-cffi beautifulsoup4 cryptography numpy pillow pyyaml requests rich toml
DOCKERFILE

docker run --rm --init --pull=never --network none --pids-limit 128 --cpus 1 --memory 1g \
    --mount "type=bind,src=$root/dreamference,dst=/src/dreamference,readonly" \
    -e PYTHONPATH=/src -e PYTHONDONTWRITEBYTECODE=1 -i "$image" \
    bash -c 'script=$(cat); exec bash -e -c "$script" </dev/null' <<'CONTAINER'
set -euo pipefail
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
useradd -m -s /bin/bash controller
groupadd docker
useradd -m -s /bin/bash -G docker node
# Unlock this fixture account for public-key authentication. Password authentication stays off.
usermod -p '*' node
install -d -m 755 /run/sshd /fixture /etc/apparmor.d /etc/avahi/services /var/lib/systemd/linger
touch /etc/dgx-release /etc/apparmor.d/ragon-bwrap /var/lib/systemd/linger/node
install -o node -m 644 /dev/null /etc/avahi/services/ragon-node.service

# Run real CLI dispatch on both sides. Substitute a tiny bundle for release artifacts and a
# one-file model plan for GPU assets. The node starts with the host-preparation prerequisites.
cat > /fixture/ragon-admin <<'ADMIN'
#!/usr/local/bin/python
import sys
from pathlib import Path

from dreamference.cli import main

if sys.argv[1:] == ["host", "check"]:
    sys.exit(0)

if sys.argv[1:3] == ["node", "provision"]:
    from dreamference.node.fleet_bundle import FleetBundle
    from dreamference.node.fleet_model_plan import FleetModelPlan

    FleetBundle.build = classmethod(lambda cls, source: Path("/fixture/bundle"))
    FleetModelPlan.plan = classmethod(
        lambda cls, model: {
            "folders": ["models--fixture--tiny"],
            "copy_images": [],
            "pull_images": [],
            "image": None,
        }
    )

main()
ADMIN
chmod 755 /fixture/ragon-admin
ln -s /fixture/ragon-admin /usr/local/bin/ragon-admin

mkdir /fixture/bundle
echo fixture-v1 > /fixture/bundle/VERSION
# The installer and CLI are delivered through rsync. This installer only installs the fixture
# CLI and VERSION into the same node-side paths that the production probe and commands use.
cp /fixture/ragon-admin /fixture/bundle/
cat > /fixture/bundle/install.sh <<'INSTALLER'
#!/usr/bin/env bash
set -euo pipefail
[[ "$#" == 7 && "$1" == --from && "$3" == --role && "$4" == node &&
   "$5" == --no-advertise && "$6" == --no-host-setup && "$7" == --no-model ]]
install -D -m 755 "$2/ragon-admin" "$HOME/.local/share/dreamference/venv/bin/ragon-admin"
install -D -m 644 "$2/VERSION" "$HOME/.local/share/dreamference/ragon/VERSION"
mkdir -p "$HOME/.local/bin"
ln -s "$HOME/.local/share/dreamference/venv/bin/ragon-admin" "$HOME/.local/bin/ragon-admin"
INSTALLER
# Only the probe for a pre-existing search sidecar succeeds. No Docker daemon is available.
cat > /usr/local/bin/docker <<'DOCKER'
#!/bin/bash
if [[ "$#" == 4 && "$1" == inspect && "$4" == dreamference-searxng ]]; then
    echo true
else
    exit 1
fi
DOCKER
chmod 755 /usr/local/bin/docker

as_controller() { runuser -u controller -- "$@"; }
controller_home=$(getent passwd controller | cut -d: -f6)
node_home=$(getent passwd node | cut -d: -f6)
# The base image already has Python with venv support. Expose that interpreter to the probe.
venv_bin=$node_home/.local/share/dreamference/venv/bin
runuser -u node -- mkdir -p "$venv_bin"
runuser -u node -- ln -s /usr/local/bin/python "$venv_bin/python"
install -d -o controller -m 700 "$controller_home/.ssh"
install -d -o node -m 700 "$node_home/.ssh"
as_controller ssh-keygen -q -t ed25519 -N '' -f "$controller_home/.ssh/id_ed25519"
install -o node -m 600 "$controller_home/.ssh/id_ed25519.pub" "$node_home/.ssh/authorized_keys"
ssh-keygen -q -t ed25519 -N '' -f /fixture/host-key
/usr/sbin/sshd -f /dev/null -h /fixture/host-key -o UsePAM=no -o PasswordAuthentication=no \
    -o KbdInteractiveAuthentication=no -o PermitRootLogin=no -o AllowUsers=node \
    -o "SetEnv=PYTHONPATH=/src PYTHONDONTWRITEBYTECODE=1 PATH=/usr/local/bin:/usr/bin:/bin"

# Simulate overlay DNS with the container's own hostname and loopback. Provision by DNS name,
# then issue status in a new CLI process so it must resolve and authenticate again.
overlay=$(python -c 'from dreamference.remote.remote_settings import OVERLAY_DOMAIN; print(OVERLAY_DOMAIN)')
target="$(hostname).$overlay"
loopback=$(python -c 'import ipaddress; print(ipaddress.IPv4Address(0x7f000001))')
printf '%s %s\n' "$loopback" "$target" >> /etc/hosts

model_file=.cache/huggingface/hub/models--fixture--tiny/snapshots/fixture/weights
as_controller mkdir -p "$controller_home/${model_file%/*}"
as_controller bash -c 'echo synthetic-weights > "$1"' bash "$controller_home/$model_file"
as_controller ragon-admin node provision "$target" --user node --no-start --no-forge --model-source copy
test "$(cat "$node_home/.local/share/dreamference/ragon/VERSION")" = fixture-v1
cmp "$controller_home/$model_file" "$node_home/$model_file"
node_id=$(cat "$node_home/.config/dreamference/node-id")
test -n "$node_id"
grep -Fq "$node_id" /etc/avahi/services/ragon-node.service

# Keep only the key that provisioning authorized. Status must use the forced-command pairing
# rather than getting through with the original login key.
grep -Fvx -f "$controller_home/.ssh/id_ed25519.pub" "$node_home/.ssh/authorized_keys" \
    > /fixture/paired_keys
install -o node -m 600 /fixture/paired_keys "$node_home/.ssh/authorized_keys"
if ! status=$(as_controller ragon-admin node status "$node_id") ||
    ! grep -Fq 'Hardware Status' <<< "$status"; then
    printf '%s\n' "$status" >&2
    exit 1
fi
echo 'PASS: provisioned over OpenSSH and received paired node status'
CONTAINER
