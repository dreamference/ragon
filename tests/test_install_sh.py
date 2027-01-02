"""Public release discovery and the Spark stop boundary in install.sh."""

import shlex
import sys

import pytest

from tests.test_release_install import (
    KEYS,
    PUBLIC_REFUSALS,
    _public_release,
    binaries,
    node_release,
    run_install,
    sign,
)
from tests.test_release_install import (
    release_keys as release_keys,
)
from tests.test_release_install import (
    release_server as release_server,
)

pytestmark = pytest.mark.skipif(sys.platform == "win32", reason="install.sh requires POSIX")


def _public_install_sh(home, api, public, *args, origin=None):
    installer = home / "install.sh"
    installer.write_text(
        KEYS["installer"]
        .read_text(encoding="utf-8")
        .replace("https://api.github.com", api.url)
        .replace("https://github.com", origin or public.url),
        encoding="utf-8",
    )
    return run_install(
        home,
        api,
        *args,
        installer=installer,
        env_extra={"RAGON_RELEASE_API": "", "RAGON_RELEASE_REPO": "dreamference/ragon"},
    )


def test_a_public_release_installs_while_the_api_answers_403(tmp_path, release_server):
    assets = sign(binaries() | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, None)
    result = _public_install_sh(tmp_path, api, public, "--role", "client")
    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon").is_file()
    assert api.requests == []
    assert public.requests[0][0] == "/dreamference/ragon/releases/latest"
    assert not any("/releases/tag/" in path for path, _ in public.requests)


def test_public_install_uses_curlrc_without_following_the_latest_redirect(tmp_path, release_server):
    assets = sign(binaries() | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, None)
    port = public.url.rsplit(":", 1)[1]
    origin = f"http://release.invalid:{port}"
    public.public_location = f"{origin}/dreamference/ragon/releases/tag/v9.9.9"
    (tmp_path / ".curlrc").write_text(
        f'location\nresolve = "release.invalid:{port}:127.0.0.1"\n', encoding="utf-8"
    )

    result = _public_install_sh(tmp_path, api, public, "--role", "client", origin=origin)

    assert result.returncode == 0, result.stdout + result.stderr
    assert (tmp_path / ".local/bin/ragon").is_file()
    assert api.requests == []
    assert not any("/releases/tag/" in path for path, _ in public.requests)


@pytest.mark.parametrize("fault", PUBLIC_REFUSALS)
def test_a_refused_public_release_changes_no_node_program(tmp_path, release_server, fault):
    assets = sign(binaries(node_fit=True) | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, fault)
    installed = tmp_path / "installed"
    installed.mkdir()
    program = installed / "ragon"
    program.write_bytes(b"old release")
    result = _public_install_sh(tmp_path, api, public, "--role", "node")
    assert result.returncode != 0
    assert program.read_bytes() == b"old release"
    assert not (tmp_path / ".local/bin/ragon").exists()
    assert "retry" in result.stderr.lower(), result.stdout + result.stderr
    assert public.requests[0][0] == "/dreamference/ragon/releases/latest"
    assert not any("/releases/tag/" in path for path, _ in public.requests)


def test_spark_downloads_before_asking_for_a_model_server_stop(tmp_path, release_server):
    assets = {name: body for name, body in node_release().items() if not name.endswith(".whl")}
    assets = sign(assets | {"dreamference-9.9.9-py3-none-any.whl": b"wheel"})
    api, public = _public_release(release_server, assets, None)
    installer = tmp_path / "install.sh"
    installer.write_text(
        KEYS["installer"]
        .read_text(encoding="utf-8")
        .replace("https://api.github.com", api.url)
        .replace("https://github.com", public.url),
        encoding="utf-8",
    )
    old = tmp_path / ".local/share/dreamference/ragon/bin/ragon"
    old.parent.mkdir(parents=True)
    old.write_bytes(b"old release")
    (old.parent.parent / "VERSION").write_text("v9.9.8\n")
    options = {
        "RAGON_RELEASE_API": "",
        "RAGON_RELEASE_REPO": "dreamference/ragon",
        "TMPDIR": str(tmp_path),
        "FAKE_GROUPS": "tester docker",
        "FAKE_MODEL_RUNNING": "1",
    }
    args = ("--role", "node", "--no-app", "--no-advertise", "--no-host-setup")
    result = run_install(
        tmp_path, api, *args, gpu="NVIDIA GB10", env_extra=options, installer=installer
    )
    assert result.returncode != 0 and "ragon-admin server stop" in result.stdout, (
        result.stdout + result.stderr
    )
    assert old.read_bytes() == b"old release"
    assert public.requested_assets().index("dreamference-9.9.9-py3-none-any.whl") > (
        public.requested_assets().index("SHA256SUMS.sig")
    )
    assert "dreamference-9.9.9-py3-none-any.whl" in {
        item.name for item in tmp_path.glob("tmp.*/dreamference-*.whl")
    }
    assert api.requests == []
    # The command printed by the real installer can reuse the checked payload without
    # another release request, even after the stand-in stops answering.
    command = next(line for line in result.stdout.splitlines() if line.startswith("  bash "))
    _, cached_installer, *cached_args = shlex.split(command)
    (tmp_path / "model-stopped").touch()
    requests = list(public.requests)
    resumed = run_install(
        tmp_path,
        api,
        *cached_args,
        gpu="NVIDIA GB10",
        env_extra=options,
        installer=tmp_path.joinpath(cached_installer),
    )
    assert resumed.returncode == 0, resumed.stdout + resumed.stderr
    assert old.read_bytes() != b"old release"
    assert public.requests == requests and api.requests == []
