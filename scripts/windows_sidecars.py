"""Put the Windows node's sidecar archive together (.github/workflows/windows-sidecars.yml).

`fetch` downloads a sidecar's model, each file against its pinned size and SHA-256. `assemble` lays the
built parts out as the archive holds them (`ragon-rs/node-package`): `bin`, `models` and `notices`. It
takes the four sidecars of a Windows node and refuses when a program or a model that a descriptor names
is not there: `ragon-node-package pack` packs what it is given. Only the standard library.
"""

import argparse
import hashlib
import json
import shutil
import sys
import time
import urllib.request
from collections.abc import Callable
from pathlib import Path
from typing import Final

ROOT: Final = Path(__file__).resolve().parent.parent
DESCRIPTORS: Final = ROOT / "ragon-rs" / "supervisor" / "sidecars"
SIGLIP: Final = ROOT / "ragon-rs" / "image-search" / "model.json"
SIDECARS: Final = ("search", "voice", "image-search", "forge")
MODELS: Final = "{models}/"
VOICE_MODEL: Final = {
    "url": "https://huggingface.co/ggerganov/whisper.cpp/resolve/"
    "5359861c739e955e79d9a303bcbc70fb988958b1/ggml-small.bin",
    "name": "ggml-small.bin",
    "bytes": 487601967,
    "sha256": "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
}
# The licences of what the image search ships: SigLIP's own, and those of the ONNX Runtime that the
# `ort` crate in its Cargo.lock links. DirectML's are in sidecars/notices: only a package holds them.
ONNX_RUNTIME: Final = "https://raw.githubusercontent.com/microsoft/onnxruntime/v1.28.0"
SIGLIP_SOURCE: Final = (
    "https://raw.githubusercontent.com/google-research/big_vision/"
    "7f662cea36eedf97ec34719202edfe3f1953de5b"
)
NOTICES: Final = [
    {
        "url": f"{ONNX_RUNTIME}/LICENSE",
        "name": "onnxruntime.txt",
        "bytes": 1073,
        "sha256": "2f07c72751aed99790b8a4869cf2311df85a860b22ded05fa22803587a48922c",
    },
    {
        "url": f"{ONNX_RUNTIME}/ThirdPartyNotices.txt",
        "name": "onnxruntime-third-party.txt",
        "bytes": 325054,
        "sha256": "0e07b95f3a8d6230037707c5c4a2b554d12c4cb67369669ac255635528ffcee2",
    },
    {
        "url": f"{SIGLIP_SOURCE}/LICENSE",
        "name": "siglip.txt",
        "bytes": 11356,
        "sha256": "43070e2d4e532684de521b885f385d0841030efa2b1a20bafb76133a5e1379c1",
    },
]
# What the image search needs beside it: the GPU library, and the Visual C++ runtime that ONNX Runtime
# is built for, which the voice build brings.
GPU_LIBRARY: Final = "DirectML.dll"
RUNTIME: Final = ("msvcp140.dll", "msvcp140_1.dll", "vcruntime140.dll", "vcruntime140_1.dll")
TRIES: Final = 4


def voice_files() -> list[dict]:
    """The speech model that sidecars/voice/build.ps1 stages."""
    return [VOICE_MODEL]


def siglip_files() -> list[dict]:
    """The image model's files, as the image search pins them."""
    model = json.loads(SIGLIP.read_text(encoding="utf-8"))
    base = f"{model['source']}/resolve/{model['revision']}"
    return [{**file, "url": f"{base}/{file['path']}"} for file in model["files"]]


FETCHES: Final[dict[str, Callable[[], list[dict]]]] = {
    "voice": voice_files,
    "image-search": siglip_files,
    "notices": lambda: NOTICES,
}


def download(file: dict, folder: Path) -> None:
    """One pinned file; the name appears only once size and checksum are right."""
    part = folder / f"{file['name']}.part"
    digest = hashlib.sha256()
    with urllib.request.urlopen(file["url"], timeout=60) as answer, part.open("wb") as out:
        while chunk := answer.read(1 << 20):
            digest.update(chunk)
            out.write(chunk)
    if (part.stat().st_size, digest.hexdigest()) != (file["bytes"], file["sha256"]):
        part.unlink()
        raise OSError(f"{file['name']} is not the pinned file")
    part.replace(folder / file["name"])


def fetch_one(file: dict, folder: Path) -> None:
    """Tried a few times: a model is hundreds of megabytes over the network."""
    for attempt in range(1, TRIES + 1):
        try:
            return download(file, folder)
        except OSError as error:
            if attempt == TRIES:
                raise SystemExit(f"{file['name']}: {error}") from error
            time.sleep(5 * attempt)
    return None


def fetch(files: list[dict], folder: Path) -> None:
    """Every file of the list into the folder."""
    folder.mkdir(parents=True, exist_ok=True)
    for file in files:
        fetch_one(file, folder)
        print(f"{file['name']}: {file['bytes']} bytes")


def copy_tree(source: Path, target: Path) -> None:
    """A part's folder into the assembly; a file that is there already is refused."""
    if not source.is_dir():
        raise SystemExit(f"{source} is missing")
    for file in sorted(path for path in source.rglob("*") if path.is_file()):
        copy(file, target / file.relative_to(source))


def copy(source: Path, target: Path) -> None:
    """One file, never over another one."""
    if not source.is_file():
        raise SystemExit(f"{source} is missing")
    if target.exists():
        raise SystemExit(f"two parts bring {target.name}")
    target.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, target)


def named_files(descriptor: dict) -> tuple[Path, list[Path]]:
    """The program below `bin`, and the files or folders below `models`, that a descriptor names."""
    values = [*descriptor.get("args", []), *(descriptor.get("env") or {}).values()]
    models = [Path(value.removeprefix(MODELS)) for value in values if value.startswith(MODELS)]
    return Path(descriptor["program"]), models


def assemble(
    voice: Path, forge: Path, programs: Path, siglip: Path, notices_from: Path, out: Path
) -> None:
    """Lay the parts out below `out` and check that every descriptor finds what it names."""
    if out.exists():
        raise SystemExit(f"{out} exists")
    bin_dir, models, notices = out / "bin", out / "models", out / "notices"
    copy_tree(voice / "bin" / "voice", bin_dir / "voice")
    copy_tree(voice / "models", models)
    copy_tree(voice / "licenses" / "voice", notices / "voice")
    copy_tree(forge / "forge", bin_dir / "forge")
    copy_tree(forge / "forge" / "LICENSES", notices / "forge")
    copy(forge / "forge" / "SOURCE.txt", notices / "forge" / "SOURCE.txt")
    copy_tree(programs, bin_dir)
    for required in ("ragon-admin.exe", "advisor-runtime/python312.dll"):
        if not (bin_dir / required).is_file():
            raise SystemExit(f"Advisor setup needs bin/{required}")
    if not (bin_dir / GPU_LIBRARY).is_file():
        raise SystemExit(f"image-search needs bin/{GPU_LIBRARY}")
    for name in RUNTIME:
        copy(voice / "bin" / "voice" / name, bin_dir / name)
    copy(
        ROOT / "ragon-rs" / "desk-env" / "windows-crt-licence.txt",
        notices / "voice" / "MICROSOFT-VC-RUNTIME-LICENSE.txt",
    )
    siglip_name = json.loads(SIGLIP.read_text(encoding="utf-8"))["name"]
    for file in siglip_files():
        copy(siglip / file["name"], models / siglip_name / file["name"])
    for file in NOTICES:
        copy(notices_from / file["name"], notices / "image-search" / file["name"])
    copy_tree(ROOT / "sidecars" / "notices", notices)
    copy(ROOT / "LICENSE", notices / "ragon.txt")
    copy(DESCRIPTORS / "policy.json", bin_dir / "sidecars" / "policy.json")
    for name in SIDECARS:
        source = DESCRIPTORS / f"{name}.json"
        copy(source, bin_dir / "sidecars" / source.name)
        program, needed = named_files(json.loads(source.read_text(encoding="utf-8")))
        for path in (bin_dir / program, *(models / model for model in needed)):
            if not path.exists():
                raise SystemExit(f"{name} needs {path.relative_to(out).as_posix()}")
    print(f"{out}: {', '.join(SIDECARS)}")


def main(argv: list[str] | None = None) -> int:
    """The two commands of the workflow."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    commands = parser.add_subparsers(dest="command", required=True)
    get = commands.add_parser("fetch")
    get.add_argument("what", choices=sorted(FETCHES))
    get.add_argument("--out", type=Path, required=True)
    lay = commands.add_parser("assemble")
    for part in ("voice", "forge", "programs", "siglip", "notices", "out"):
        lay.add_argument(f"--{part}", type=Path, required=True)
    args = parser.parse_args(argv)
    if args.command == "fetch":
        fetch(FETCHES[args.what](), args.out)
    else:
        assemble(args.voice, args.forge, args.programs, args.siglip, args.notices, args.out)
    return 0


if __name__ == "__main__":
    sys.exit(main())
