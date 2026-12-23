"""Stage the pinned Windows JVM distribution beside ragon-signal.exe for the signed archive.

Run on the packaging host with a host-native ragon-signal verifier:
    python stage_runtime.py INSTALL_DIR VERIFIED_TOOLS/ragon-signal DOWNLOAD_DIR
Inputs are the upstream archives with the names below and signal-cli's detached .asc.
The installer provisions the private bridge data directory separately.
"""

import argparse
import hashlib
import shutil
import subprocess
import tarfile
import tempfile
import zipfile
from pathlib import Path

SIGNAL = "signal-cli-0.14.9"
JRE = "OpenJDK25U-jre_x64_windows_hotspot_25.0.4.1_1.zip"
JNI_DLL = "signal_jni_amd64.dll"
SIGNAL_SHA = "c32b87f587198cbd277c9d71228716ee6047ee2b63e8e88728e8280d9407d65a"
JRE_SHA = "4c95451cea98556def2c54f7782933f52a26d4a36bd85e1d59f0364464828b07"


def check(path: Path, expected: str) -> None:
    """Require the digest of the pinned upstream artifact."""
    with path.open("rb") as source:
        actual = hashlib.file_digest(source, "sha256").hexdigest()
    if actual != expected:
        raise ValueError(f"{path.name} does not match the release pin")


def stage(install: Path, verifier: Path, downloads: Path) -> None:
    """Verify both archives and publish the complete runtime as one directory."""
    destination = install / "signal-runtime"
    if destination.exists():
        raise FileExistsError(destination)
    with tempfile.TemporaryDirectory(dir=install) as tmp:
        work = Path(tmp)
        # Extract the very copies that were checked. Downloads may be in a shared cache.
        archive = work / f"{SIGNAL}.tar.gz"
        signature = work / f"{archive.name}.asc"
        jre = work / JRE
        for path in (archive, signature, jre):
            shutil.copyfile(downloads / path.name, path)
        check(archive, SIGNAL_SHA)
        check(jre, JRE_SHA)
        subprocess.run(
            [verifier.resolve(), "verify-signal-cli", "--file", archive, "--signature", signature],
            check=True,
        )
        bundle = work / "bundle"
        bundle.mkdir()
        with tarfile.open(archive, "r:gz") as source:
            source.extractall(work, filter="data")
        (work / SIGNAL).rename(bundle / "signal-cli")
        with zipfile.ZipFile(jre) as source:
            source.extractall(work)
        (work / "jdk-25.0.4.1+1-jre").rename(bundle / "jre")
        if not (bundle / "jre/bin/java.exe").is_file():
            raise ValueError("the archive contains no Windows Java launcher")
        with zipfile.ZipFile(bundle / "signal-cli/lib/libsignal-client-0.103.0.jar") as source:
            if JNI_DLL not in source.namelist():
                raise ValueError("the archive contains no Windows x64 JNI library")
        bundle.rename(destination)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("install", type=Path)
    parser.add_argument("verifier", type=Path)
    parser.add_argument("downloads", type=Path)
    args = parser.parse_args()
    stage(args.install, args.verifier, args.downloads)
