"""A packed bundle root and where SearXNG sits in it (SIDECARS SC6, M4)."""

import os
from dataclasses import dataclass
from pathlib import Path
from typing import Final

from dreamference.chat.searxng_macos_layout_error import LayoutError

# Where the packed runtime keeps its interpreter, relative to the bundle root (desk-env README).
PYTHON_RELATIVE: Final[str] = "python/bin/python3"
SEARX_PACKAGE: Final[str] = "searx"


@dataclass(frozen=True)
class Layout:
    """A packed bundle root and where SearXNG sits in it."""

    root: Path

    @property
    def python(self) -> Path:
        """The packed interpreter's path inside the bundle."""
        return self.root / PYTHON_RELATIVE

    def site_packages(self) -> list[Path]:
        """Lists the runtime's `lib/python3.X/site-packages` folders."""
        return sorted((self.root / "python" / "lib").glob("python3.*/site-packages"))

    def check(self) -> Path:
        """Checks the interpreter is the bundle's own and SearXNG is installed in it (M4).

        Returns:
            Path: The interpreter's path inside the bundle.

        Raises:
            LayoutError: The interpreter is absent, resolves outside the bundle (a link to the
                system's Python), or `searx` is in none of the runtime's site-packages.
        """
        if not self.root.is_absolute():
            raise LayoutError(f"bundle root must be an absolute path: {self.root}")
        root = self.root.resolve()
        if not self.python.is_file():
            raise LayoutError(f"no packed interpreter at {self.python}")
        real = self.python.resolve()
        if not real.is_relative_to(root):
            raise LayoutError(f"{self.python} resolves outside the bundle: {real}")
        if not os.access(real, os.X_OK):
            raise LayoutError("the packed interpreter is not executable")
        if not any((site / SEARX_PACKAGE / "webapp.py").is_file() for site in self.site_packages()):
            raise LayoutError("SearXNG is not installed in the packed runtime")
        return self.python
