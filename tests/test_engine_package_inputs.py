"""Drive the image recipe with synthetic inputs and stop before Docker runs."""

import os
import subprocess
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
IMAGE_SCRIPT = ROOT / "scripts" / "build_ragon_serve_image.sh"
pytestmark = pytest.mark.skipif(sys.platform != "linux", reason="Spark image recipe needs Linux")


@pytest.fixture
def image_environment(tmp_path: Path) -> dict[str, str]:
    tools = tmp_path / "tools"
    tools.mkdir()
    glog = tmp_path / "libglog.so.1"
    glog.touch()
    for name, script in {
        "ldd": f'printf "libglog.so.1 => %s\\n" "{glog}"\n',
        "patchelf": "exit 0\n",
        "docker": "exit 86\n",
    }.items():
        tool = tools / name
        tool.write_text(f"#!/bin/bash\n{script}")
        tool.chmod(0o755)
    return {
        "HOME": os.environ["HOME"],
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "WORK": str(tmp_path / "work"),
        "DEPS": str(tmp_path / "deps"),
        "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
    }


def test_spark_image_stages_linked_xgrammar_notices(
    tmp_path: Path, image_environment: dict[str, str]
) -> None:
    texts = {
        "LICENSE": "XGrammar licence\n",
        "3rdparty/dlpack/LICENSE": "DLPack licence\n",
        "3rdparty/picojson/picojson.h": "/* picojson licence */\n#define FIXTURE 1\n",
    }
    source = Path(image_environment["DEPS"]) / "src" / "xgrammar"
    for name, contents in texts.items():
        path = source / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents)
    serve = tmp_path / "ragon-serve"
    serve.write_text("structured output on:\n")

    result = subprocess.run(
        ["bash", IMAGE_SCRIPT, "a" * 40, serve],
        env=image_environment,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 86:
        raise RuntimeError(f"image recipe did not reach Docker: {result.stderr}")

    context = Path(image_environment["WORK"]) / "context"
    notices = context / "licenses" / "xgrammar"
    assert {path.name: path.read_text() for path in notices.glob("*")} == {
        "LICENSE": texts["LICENSE"],
        "dlpack-LICENSE": texts["3rdparty/dlpack/LICENSE"],
        "picojson-LICENSE": "/* picojson licence */\n",
    }
    assert (
        "COPY licenses/xgrammar/ /usr/share/doc/ragon-serve/xgrammar/"
        in (context / "Dockerfile").read_text()
    )


def test_spark_source_build_refuses_a_proxygen_checkout_at_another_commit(
    image_environment: dict[str, str],
) -> None:
    prox = Path(image_environment["DEPS"]) / "src" / "proxygen"
    prox.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", prox], check=True)
    subprocess.run(
        [
            "git",
            "-C",
            prox,
            "-c",
            "user.name=fixture",
            "-c",
            "user.email=fixture",
            "commit",
            "-qm",
            "fixture",
            "--allow-empty",
        ],
        env=image_environment,
        check=True,
    )
    actual = subprocess.check_output(["git", "-C", prox, "rev-parse", "HEAD"], text=True).strip()
    engine_commit = "a" * 40
    source = Path(image_environment["WORK"]) / "src"
    source.mkdir(parents=True)
    (source / ".engine-commit").write_text(f"{engine_commit}\n")

    result = subprocess.run(
        ["bash", IMAGE_SCRIPT, engine_commit],
        env=image_environment,
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 1:
        raise RuntimeError(f"image recipe did not refuse the source build: {result.stderr}")

    assert f"proxygen checkout is {actual}, expected ef29c6c7f438e60e660e76fafc675c3ce8a4adf8" in (
        result.stderr
    )
    assert "no XGrammar at" not in result.stderr


def test_spark_source_build_refuses_a_changed_proxygen_checkout(
    tmp_path: Path, image_environment: dict[str, str]
) -> None:
    engine_commit = "a" * 40
    source = Path(image_environment["WORK"]) / "src"
    source.mkdir(parents=True)
    (source / ".engine-commit").write_text(f"{engine_commit}\n")
    git = tmp_path / "tools" / "git"
    git.write_text(
        '#!/bin/bash\ncase "$*" in\n'
        "*rev-parse*) echo ef29c6c7f438e60e660e76fafc675c3ce8a4adf8 ;;\n"
        '*"diff --quiet"*) exit 1 ;;\nesac\n'
    )
    git.chmod(0o755)
    result = subprocess.run(
        ["bash", IMAGE_SCRIPT, engine_commit],
        env=image_environment,
        capture_output=True,
        text=True,
        check=False,
    )
    assert result.returncode == 1
    assert "proxygen checkout has tracked changes" in result.stderr
