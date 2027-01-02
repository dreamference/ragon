"""Check the product's hosted CTest gate against fixture inventories and results."""

import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest import TestCase, main, skipIf

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "engine_ctest_classes.py"
RUN_SCRIPT = ROOT / "runs" / "6759.sh"
BASE_CLASSES = "host api\n"
PROXYGEN_CLASSES = BASE_CLASSES + "host serve_held proxygen\n"


class EngineCTestProxygenTest(TestCase):
    """Verify CTest reporting with and without a build-specific host test."""

    def verify_inventory(
        self, listing: str, registered: tuple[str, ...], passed: tuple[str, ...]
    ) -> subprocess.CompletedProcess[str]:
        """Run the hosted gate's verify command on a class list, inventory and JUnit results."""
        with tempfile.TemporaryDirectory() as fixture:
            engine = Path(fixture)
            (engine / "tests").mkdir()
            (engine / "tests/ctest_classes.txt").write_text(listing, encoding="utf-8")
            inventory = engine / "registered.json"
            inventory.write_text(
                json.dumps({"tests": [{"name": name} for name in registered]}), encoding="utf-8"
            )
            results = engine / "results.xml"
            cases = "".join(f'<testcase name="{name}" status="run"/>' for name in passed)
            results.write_text(f"<testsuite>{cases}</testsuite>", encoding="utf-8")
            return subprocess.run(
                [sys.executable, str(SCRIPT), "verify", str(engine), str(inventory), str(results)],
                capture_output=True,
                text=True,
                check=False,
            )

    def test_registered_proxygen_test_passes(self) -> None:
        """A registered and passing proxygen test is accepted."""
        names = ("api", "serve_held")
        result = self.verify_inventory(PROXYGEN_CLASSES, names, names)
        assert result.returncode == 0, result.stderr

    def test_absent_proxygen_test_is_allowed(self) -> None:
        """A build without proxygen can pass without registering the marked test."""
        result = self.verify_inventory(PROXYGEN_CLASSES, ("api",), ("api",))
        assert result.returncode == 0, result.stderr

    def test_registered_proxygen_test_is_required_in_results(self) -> None:
        """The gate requires a passing result from the marked test when registered."""
        result = self.verify_inventory(PROXYGEN_CLASSES, ("api", "serve_held"), ("api",))
        assert result.returncode != 0
        assert "Host tests missing or skipped: serve_held" in result.stderr

    def test_registered_test_without_a_class_is_refused(self) -> None:
        """A registered test still needs a class entry."""
        names = ("api", "serve_held")
        result = self.verify_inventory(BASE_CLASSES, names, names)
        assert result.returncode != 0
        assert "Unclassified CTests (assign to host, gpu or model): serve_held" in result.stderr

    def test_absent_unmarked_host_test_is_refused(self) -> None:
        """A missing required host test is reported by name."""
        result = self.verify_inventory(BASE_CLASSES + "host link\n", ("api",), ("api",))
        assert result.returncode != 0
        assert result.stderr.strip() == "Host tests not registered: link"

    def test_only_the_absent_unmarked_host_test_is_reported(self) -> None:
        """An absent marked test never appears in the missing-host diagnostic."""
        result = self.verify_inventory(PROXYGEN_CLASSES + "host link\n", ("api",), ("api",))
        assert result.returncode != 0
        assert result.stderr.strip() == "Host tests not registered: link"

    def test_too_many_fields_are_refused(self) -> None:
        """An extra field cannot be silently ignored."""
        result = self.verify_inventory(
            BASE_CLASSES + "host serve_held hip extra\n", ("api",), ("api",)
        )
        assert result.returncode != 0
        assert "malformed line" in result.stderr
        assert "host serve_held hip extra" in result.stderr

    def test_unknown_marker_is_refused(self) -> None:
        """An unknown marker cannot turn a host test into an optional one."""
        result = self.verify_inventory(
            BASE_CLASSES + "host serve_held unknown\n", ("api",), ("api",)
        )
        assert result.returncode != 0
        assert "malformed line" in result.stderr
        assert "host serve_held unknown" in result.stderr

    def _run_fixture_environment(self) -> dict[str, str]:
        """Keep the caller's source and pin overrides out of the nested proof fixtures."""
        fixture_inputs = {
            "RUN_REPO",
            "RUN_HEAD",
            "RUN_ENGINE_REPO",
            "RUN_ENGINE_HEAD",
            "RUN_ENGINE_URL",
            "RUN_PRODUCT_URL",
        }
        return {key: value for key, value in os.environ.items() if key not in fixture_inputs}

    def _build_run_fixture(self, root: Path) -> tuple[Path, Path, Path, str, str]:
        """Build local engine and product repositories plus a read-only clean export."""
        git_ident = ["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid"]
        upstream = root / "upstream-engine"
        (upstream / "tests").mkdir(parents=True)
        subprocess.run(["git", "init", "-q", "--template=", str(upstream)], check=True)
        passing_test = (
            "from unittest import TestCase, main\n"
            "class Check(TestCase):\n"
            "    def test_ok(self) -> None:\n"
            "        self.assertTrue(True)\n"
            "if __name__ == '__main__':\n"
            "    main()\n"
        )
        (upstream / "tests/test_check_ctest_classes.py").write_text(passing_test, encoding="utf-8")
        subprocess.run(["git", "-C", str(upstream), "add", "."], check=True)
        subprocess.run(
            ["git", "-C", str(upstream), *git_ident, "commit", "-qm", "Pinned engine"],
            check=True,
        )
        pinned = subprocess.check_output(
            ["git", "-C", str(upstream), "rev-parse", "HEAD"], text=True
        ).strip()

        other_engine = root / "other-engine"
        shutil.copytree(upstream, other_engine)
        (other_engine / "tests/extra.txt").write_text("unpinned\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(other_engine), "add", "."], check=True)
        subprocess.run(
            ["git", "-C", str(other_engine), *git_ident, "commit", "-qm", "Other engine"],
            check=True,
        )

        # Advance upstream HEAD past the pin to a broken script so staging HEAD instead of pin fails.
        (upstream / "tests/test_check_ctest_classes.py").write_text(
            "raise SystemExit('staged unpinned engine HEAD')\n", encoding="utf-8"
        )
        subprocess.run(["git", "-C", str(upstream), "add", "."], check=True)
        subprocess.run(
            ["git", "-C", str(upstream), *git_ident, "commit", "-qm", "Unpinned tip"],
            check=True,
        )

        checkout = root / "product-checkout"
        for sub in ("runs", "scripts", "tests", ".github", "ragon-engine"):
            (checkout / sub).mkdir(parents=True)
        shutil.copy2(RUN_SCRIPT, checkout / "runs/6759.sh")
        shutil.copy2(SCRIPT, checkout / "scripts/engine_ctest_classes.py")
        (checkout / "tests/test_engine_ctest_proxygen.py").write_text(
            passing_test, encoding="utf-8"
        )
        (checkout / ".gitmodules").write_text(
            f'[submodule "ragon-engine"]\n\tpath = ragon-engine\n\turl = {upstream}\n',
            encoding="utf-8",
        )
        pin_json = json.dumps({"engine_commit": pinned}) + "\n"
        (checkout / ".github/release-engine-macos.json").write_text(pin_json, encoding="utf-8")
        (checkout / ".github/release-engine-windows.json").write_text(pin_json, encoding="utf-8")

        subprocess.run(["git", "init", "-q", "--template=", str(checkout)], check=True)
        subprocess.run(
            [
                "git",
                "-C",
                str(checkout),
                "add",
                "runs/6759.sh",
                "scripts/engine_ctest_classes.py",
                "tests/test_engine_ctest_proxygen.py",
                ".gitmodules",
                ".github/release-engine-macos.json",
                ".github/release-engine-windows.json",
            ],
            check=True,
        )
        subprocess.run(
            [
                "git",
                "-C",
                str(checkout),
                "update-index",
                "--add",
                "--cacheinfo",
                f"160000,{pinned},ragon-engine",
            ],
            check=True,
        )
        subprocess.run(
            ["git", "-C", str(checkout), *git_ident, "commit", "-qm", "Product"],
            check=True,
        )
        head = subprocess.check_output(
            ["git", "-C", str(checkout), "rev-parse", "HEAD"], text=True
        ).strip()

        export_dir = root / "clean-export"
        export_dir.mkdir()
        archive = subprocess.check_output(["git", "-C", str(checkout), "archive", head])
        subprocess.run(["tar", "-xf", "-", "-C", str(export_dir)], input=archive, check=True)
        return checkout, export_dir, other_engine, head, pinned

    @skipIf(
        os.name == "nt" or shutil.which("bash") is None or shutil.which("git") is None,
        "runs/6759.sh requires Bash, Git and tar",
    )
    def test_run_script_stages_pinned_engine_in_clean_export(self) -> None:
        """A clean read-only archive without .git or ragon-engine stages and verifies the pin."""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _, export_dir, _, head, _ = self._build_run_fixture(root)
            placed = root / "placed-6759.sh"
            shutil.copy2(RUN_SCRIPT, placed)
            work = root / "work"
            work.mkdir()
            for path in sorted(export_dir.rglob("*"), reverse=True):
                path.chmod(path.stat().st_mode & ~0o222)
            export_dir.chmod(export_dir.stat().st_mode & ~0o222)
            try:
                done = subprocess.run(
                    ["bash", str(placed)],
                    cwd=work,
                    env={
                        **self._run_fixture_environment(),
                        "RUN_REPO": str(export_dir),
                        "RUN_HEAD": head,
                        "RUN_PLATFORM": "linux",
                        "TMPDIR": str(work),
                    },
                    capture_output=True,
                    text=True,
                    timeout=30,
                    check=False,
                )
            finally:
                export_dir.chmod(0o755)
                for path in export_dir.rglob("*"):
                    path.chmod(0o755 if path.is_dir() else 0o644)
            assert done.returncode == 0, done.stdout + done.stderr
            last = done.stdout.strip().splitlines()[-1]
            assert (
                last == f"RUN-RESULT issue=6759 result=PASS platform=linux head={head} needs=none"
            )
            assert list((export_dir / "ragon-engine").iterdir()) == []
            assert list(work.iterdir()) == []

    @skipIf(
        os.name == "nt" or shutil.which("bash") is None or shutil.which("git") is None,
        "runs/6759.sh requires Bash, Git and tar",
    )
    def test_run_script_stages_gitlink_for_checkout_with_empty_submodule(self) -> None:
        """A product checkout with an uninitialized engine submodule stages the gitlink."""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            checkout, _, _, head, _ = self._build_run_fixture(root)
            work = root / "work"
            work.mkdir()
            env = self._run_fixture_environment()
            env["RUN_PLATFORM"] = "linux"
            env["TMPDIR"] = str(work)
            done = subprocess.run(
                ["bash", str(checkout / "runs/6759.sh")],
                cwd=work,
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )
            assert done.returncode == 0, done.stdout + done.stderr
            last = done.stdout.strip().splitlines()[-1]
            assert (
                last == f"RUN-RESULT issue=6759 result=PASS platform=linux head={head} needs=none"
            )
            assert list((checkout / "ragon-engine").iterdir()) == []

    @skipIf(
        os.name == "nt" or shutil.which("bash") is None or shutil.which("git") is None,
        "runs/6759.sh requires Bash, Git and tar",
    )
    def test_run_script_refuses_unpinned_engine_checkout(self) -> None:
        """An external RUN_ENGINE_REPO at another commit must fail verification."""
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _, export_dir, other_engine, head, _ = self._build_run_fixture(root)
            done = subprocess.run(
                ["bash", str(export_dir / "runs/6759.sh")],
                env={
                    **self._run_fixture_environment(),
                    "RUN_REPO": str(export_dir),
                    "RUN_HEAD": head,
                    "RUN_PLATFORM": "linux",
                    "RUN_ENGINE_REPO": str(other_engine),
                    "TMPDIR": str(root),
                },
                capture_output=True,
                text=True,
                timeout=30,
                check=False,
            )
            assert done.returncode == 1, done.stdout + done.stderr
            last = done.stdout.strip().splitlines()[-1]
            assert (
                last == f"RUN-RESULT issue=6759 result=FAIL platform=linux head={head} needs=none"
            )


if __name__ == "__main__":
    main()
