#!/usr/bin/env bash
# Set up the guest OS only. Both nodes enter provisioning without prepared state or paired keys.
set -euo pipefail
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

node_user=node
if [[ ${1:-} == verify-updated ]]; then
    node_home=$(getent passwd "$node_user" | cut -d: -f6)
    version=$(cat "$node_home/.local/share/dreamference/ragon/VERSION")
    [[ "$version" == fixture-v2 ]] || { echo "Expected fixture-v2, got $version" >&2; exit 1; }
    exit 0
fi

useradd -m -s /bin/bash controller
groupadd docker
useradd -m -s /bin/bash "$node_user"
{ printf '%s:' "$node_user"; cat /run/fixture-password; } | chpasswd
node_home=$(getent passwd "$node_user" | cut -d: -f6)
install -d -m 755 /run/sshd /fixture /etc/avahi/services /var/lib/systemd/linger
touch /etc/dgx-release

# No systemd in the guest. Keep the systemd boundary small and let the real node prepare
# command manage Docker group membership and ownership of the Avahi service file.
cat > /usr/local/bin/loginctl <<'LOGINCTL'
#!/bin/bash
case "$1" in
    enable-linger) [[ $(id -u) == 0 && "$#" == 2 ]] && touch "/var/lib/systemd/linger/$2" ;;
    show-user) [[ -f "/var/lib/systemd/linger/$2" ]] && echo yes ;;
    *) exit 1 ;;
esac
LOGINCTL
cat > /usr/local/bin/docker <<'DOCKER'
#!/bin/bash
if [[ "$#" == 4 && "$1" == inspect && "$3" == '{{.State.Running}}' &&
      "$4" == dreamference-searxng ]]; then
    [[ -f "$HOME/.fixture-searxng-running" ]] && echo true || echo false
else
    exit 1
fi
DOCKER
chmod 755 /usr/local/bin/{loginctl,docker}

cat > /fixture/ragon-admin <<'ADMIN'
#!/usr/local/bin/python
import sys
from pathlib import Path

from dreamference.cli import main
from dreamference.vllm_server.host_safety_setup import HostSafetySetup
from dreamference.vllm_server.sandbox_prerequisite import SandboxPrerequisite

# No host kernel policy or GPU setup is involved in this transport test.
HostSafetySetup.steps = classmethod(lambda cls: [])
SandboxPrerequisite.fix_commands = classmethod(lambda cls: None)

if sys.argv[1:] == ["host", "check"]:
    from dreamference.node.node_prepare import NodePrepare

    sys.exit(bool(NodePrepare.steps("node")))

if sys.argv[1:3] == ["node", "provision"]:
    from dreamference.node.fleet_bundle import FleetBundle
    from dreamference.node.fleet_model_plan import FleetModelPlan

    FleetBundle.build = classmethod(lambda cls, source: Path("/fixture/active-bundle").resolve())
    FleetModelPlan.plan = classmethod(
        lambda cls, model: {
            "folders": ["models--fixture--tiny"],
            "copy_images": [],
            "pull_images": [],
            "image": None,
        }
    )

if sys.argv[1:] == ["searxng", "start"]:
    from dreamference.chat.searxng_sidecar import SearxngSidecar

    def start_fixture_search(cls, say=None):
        (Path.home() / ".fixture-searxng-running").touch()
        return True

    SearxngSidecar.start = classmethod(start_fixture_search)

main()
ADMIN
chmod 755 /fixture/ragon-admin
ln -s /fixture/ragon-admin /usr/local/bin/ragon-admin
venv_bin=$node_home/.local/share/dreamference/venv/bin
runuser -u "$node_user" -- mkdir -p "$venv_bin"
runuser -u "$node_user" -- ln -s /usr/local/bin/python "$venv_bin/python"

# Default sudo password checks stay enabled and successful authentication is never cached.
printf '%s\n' 'Defaults:node timestamp_timeout=0' \
    'Defaults:node env_keep += "PYTHONPATH PYTHONDONTWRITEBYTECODE"' \
    "node ALL=(root) $venv_bin/ragon-admin node prepare" > /etc/sudoers.d/node-provision
chmod 440 /etc/sudoers.d/node-provision
visudo -c -q
ssh-keygen -q -t ed25519 -N '' -f /fixture/host-key
/usr/sbin/sshd -f /dev/null -h /fixture/host-key -o UsePAM=no -o PasswordAuthentication=yes \
    -o KbdInteractiveAuthentication=no -o PermitRootLogin=no -o AllowUsers="$node_user" \
    -o "SetEnv=PYTHONPATH=/src PYTHONDONTWRITEBYTECODE=1 PATH=/usr/local/bin:/usr/bin:/bin COLUMNS=160"
