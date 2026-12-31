"""Check the product's hosted CTest gate against fixture inventories and results."""

import json
import subprocess
import sys
import tempfile
from pathlib import Path
from unittest import TestCase, main

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "engine_ctest_classes.py"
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


if __name__ == "__main__":
    main()
