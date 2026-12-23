"""Drill the Linux side of a forge transfer in an isolated home and container."""

import os
import shutil
import socket
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path


def free_port():
    with socket.socket() as sock:
        sock.bind(("localhost", 0))
        return sock.getsockname()[1]


def exercise(mode, bundle, scratch):
    # These modules derive several paths at import, after HOME is private.
    from dreamference.forge import (
        ForgeAccounts, ForgeAppIni, ForgeBackup, ForgeContainer, ForgeSettings,
    )
    from dreamference.node.node_identity import NodeIdentity

    name = f"forge-proof-{uuid.uuid4().hex}"
    ForgeContainer.name = ForgeContainer.network = name
    ForgeContainer.http_port = free_port()
    ForgeContainer.ssh_port = free_port()
    NodeIdentity.ensure()
    data = ForgeSettings.data_dir()
    if mode == "restore":
        (backup,) = bundle.glob("forge-????????-??????")
        manifest, _ = ForgeBackup.install_data(backup)
        if manifest is None or ForgeBackup.compare(manifest, data / "git/repositories"):
            raise RuntimeError("Backup failed the Linux install and ref comparison")
    else:
        ForgeAppIni.write(data, "localhost", "record")
    if not ForgeContainer.ensure_image() or not ForgeContainer.ensure_network():
        raise RuntimeError("Cannot prepare the pinned forge image and its private network")
    try:
        args = ForgeContainer.run_arguments(data, [])
        args.insert(2, "-d")
        subprocess.run(args, check=True, stdout=subprocess.DEVNULL)
        if not ForgeContainer.wait_until_answering():
            raise RuntimeError("Temporary forge did not start")
        if mode == "export" and not ForgeAccounts.ensure()[0]:
            raise RuntimeError("Temporary forge account setup failed")
        token = ForgeAccounts.admin_token()
        if not token:
            raise RuntimeError("Missing proof account credential")
        env = dict(os.environ, FORGE_PROOF_TOKEN=token, FORGE_PROOF_URL=ForgeContainer.base_url())
        subprocess.run(
            ["bash", str(Path(__file__).with_name("forge-check.sh")), "repository", mode, str(bundle)],
            cwd=scratch, env=env, check=True,
        )
        if mode == "export":
            backup = ForgeBackup.take()
            if backup is None or ForgeBackup.check(backup):
                raise RuntimeError("Linux backup or restore check failed")
            shutil.copytree(backup, bundle / backup.name)
    finally:
        ForgeContainer.docker(["rm", "-f", name])
        ForgeContainer.docker(["network", "rm", name])


if __name__ == "__main__":
    mode, bundle_path = sys.argv[1:]
    if mode not in ("export", "restore"):
        raise SystemExit("Expected export or restore")
    bundle = Path(bundle_path).resolve()
    sys.path.insert(0, str(Path(__file__).resolve().parents[3]))
    with tempfile.TemporaryDirectory(prefix="forge-proof-") as directory:
        os.environ["HOME"] = directory
        if mode == "export":
            # Keep partial exports out of subsequent restore drills.
            bundle.mkdir(mode=0o700)
            try:
                exercise(mode, bundle, directory)
            except BaseException:
                shutil.rmtree(bundle)
                raise
        else:
            exercise(mode, bundle, directory)
    print(f"PASS Linux {mode}")
