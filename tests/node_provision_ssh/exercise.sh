#!/usr/bin/env bash
set -euo pipefail

as_controller() { runuser -u controller -- "$@"; }
controller_home=$(getent passwd controller | cut -d: -f6)
node_home=$(getent passwd node | cut -d: -f6)
model=qwen3.8-27b-minima-nvfp4-dflash2
model_file=.cache/huggingface/hub/models--fixture--tiny/snapshots/fixture/weights
as_controller mkdir -p "$controller_home/${model_file%/*}"
as_controller bash -c 'echo synthetic-weights > "$1"' bash "$controller_home/$model_file"

# Use distinct directories as real checkout bundles do. Each bundle is transferred over rsync
# and installed into the same node-side paths that the production probe and commands use.
mkdir /fixture/bundle-this-a /fixture/bundle-this-b
cp /fixture/ragon-admin /fixture/bundle-this-a/
echo fixture-v1 > /fixture/bundle-this-a/VERSION
cat > /fixture/bundle-this-a/install.sh <<'INSTALLER'
#!/usr/bin/env bash
set -euo pipefail
[[ "$#" == 7 && "$1" == --from && "$3" == --role && "$4" == node &&
   "$5" == --no-advertise && "$6" == --no-host-setup && "$7" == --no-model ]]
install -D -m 755 "$2/ragon-admin" "$HOME/.local/share/dreamference/venv/bin/ragon-admin"
install -D -m 644 "$2/VERSION" "$HOME/.local/share/dreamference/ragon/VERSION"
mkdir -p "$HOME/.local/bin"
ln -sf "$HOME/.local/share/dreamference/venv/bin/ragon-admin" "$HOME/.local/bin/ragon-admin"
INSTALLER
cp /fixture/bundle-this-a/{ragon-admin,install.sh} /fixture/bundle-this-b/
echo fixture-v2 > /fixture/bundle-this-b/VERSION
ln -s /fixture/bundle-this-a /fixture/active-bundle

# Two distinct targets use FleetAskpass for password-only bootstrap and sudo -S for preparation.
options=(--no-start --no-forge --model-source copy --model "$model")
as_controller ragon-admin node provision "$@" --user node "${options[@]}" < /run/fixture-password
test "$(cat "$node_home/.local/share/dreamference/ragon/VERSION")" = fixture-v1
test -f /var/lib/systemd/linger/node
id -nG node | tr ' ' '\n' | grep -qx docker
test -f "$node_home/.fixture-searxng-running"
cmp "$controller_home/$model_file" "$node_home/$model_file"
node_id=$(cat "$node_home/.config/dreamference/node-id")
test -n "$node_id"
grep -Fq "$node_id" /etc/avahi/services/ragon-node.service
test "$(stat -c %U /etc/avahi/services/ragon-node.service)" = node

# The controller keeps its default model. Status for each node must read the assigned model
# from that node, in a new CLI process authenticated with the paired key.
as_controller python - "$model" "$node_id" <<'PYTHON'
import subprocess
import sys

from dreamference.node.node_pairing import NodePairing

model, local_node_id = sys.argv[1:]
records = NodePairing.paired()
assert len(records) == 2, records
assert local_node_id in {record["node"] for record in records}
for record in records:
    status = subprocess.run(
        ["ragon-admin", "node", "status", record["node"]],
        check=True, capture_output=True, text=True, timeout=30,
    )
    assert "Hardware Status" in status.stdout, status.stdout
    assert model in status.stdout, status.stdout
    shell = subprocess.run(
        NodePairing.ssh_command(record, "echo unexpected-shell"),
        capture_output=True, text=True, timeout=30,
    )
    assert shell.returncode == 2, shell
    assert "this key may only ask for Ragon node operations" in shell.stderr, shell
    assert not shell.stdout, shell
print("PASS: paired status shows the assigned model and paired keys refuse shell commands")
PYTHON

ln -sfn /fixture/bundle-this-b /fixture/active-bundle
as_controller ragon-admin node provision --all "${options[@]}" < /run/fixture-password
