from pathlib import Path

from setuptools import find_packages, setup

# The PyPI page is the README, read from the checkout the wheel is built from.
LONG_DESCRIPTION = (Path(__file__).parent / "README.md").read_text(encoding="utf-8")

setup(
    name="dreamference",
    version="0.9.0",
    description="Ragon by Dreamference: A turnkey local AI engine. Fully compatible with Claude and Codex. Match Anthropic and OpenAI on hardware you own. Runs entirely on your DGX Spark, Apple silicon Mac or AMD Ryzen AI Max PC (the ragon-admin CLI)",
    long_description=LONG_DESCRIPTION,
    long_description_content_type="text/markdown",
    url="https://github.com/dreamference/ragon",
    project_urls={
        "Repository": "https://github.com/dreamference/ragon",
        "Releases": "https://github.com/dreamference/ragon/releases",
        "Documentation": "https://github.com/dreamference/ragon/blob/main/docs/getting-started.md",
    },
    # The code reads tomllib and datetime.UTC (both 3.11); CI and the node install run 3.12.
    python_requires=">=3.11",
    license="AGPL-3.0-or-later",
    classifiers=[
        "License :: OSI Approved :: GNU Affero General Public License v3 or later (AGPLv3+)",
    ],
    packages=find_packages(),
    # Data a release install needs at run time, which a wheel carries only when named here:
    # the code index's pinned tools and npm lockfile (`ragon-admin code setup`), the SWE-bench image
    # digests, the admin action catalogue the runner checks requests against, and the admin job unit.
    package_data={
        "dreamference.accounts": ["data/common_passwords.txt.gz", "data/common_passwords.LICENSE.txt"],
        "dreamference.admin": ["admin_actions.json", "fleet_routes.json", "units/*"],
        "dreamference.advisor": ["data/*"],
        "dreamference.cli": ["code_index_pins/*"],
        "dreamference.swe_bench": ["image_digests/*"],
        "dreamference.remote": ["task_image/*"],
    },
    # Floors for requests, sentence-transformers, sqlite-vec and Pillow are the first
    # releases without a published advisory (specs/DREAMFERENCE_RAGON_DEPENDENCY_AUDIT.md).
    install_requires=[
        "pyyaml>=6.0",
        "toml>=0.10.2",
        "tzlocal>=5.0",  # primary IANA zone, including the Windows registry mapping
        "rich>=13.0.0",
        "requests>=2.33.0",
        "sentence-transformers>=5.6.0",
        "sqlite-vec>=0.1.3",
        "tensorizer>=2.0.0",
        "einops>=0.7.0",
        # Imported directly (image search, web tools), not just a dependency of a
        # dependency: they were only ever present locally because another package pulled them in.
        "Pillow>=12.3.0",
        "beautifulsoup4>=4.12.0",
        # Reads and writes the advisor's weight files.
        "safetensors>=0.5.0",
        # The accounts store hashes passwords with argon2id (specs/DREAMFERENCE_AUTH.md §9).
        "argon2-cffi>=23.1.0",
        # The accounts service signs RS256 tokens (specs/DREAMFERENCE_AUTH.md §5.2).
        "cryptography>=42.0",
    ],
    extras_require={
        # The code standard's tools (specs/DREAMFERENCE_PYTHON_QUALITY.md §4), pinned: the ratchet
        # test compares ruff's findings with a baseline that only the pinned version recorded.
        # pytest-xdist runs the suite on many cores (`-n auto`, docs/dev/testing.md).
        # Desk quality-set checkers (tests/desk/, specs/DREAMFERENCE_RAGON_DESK_WORK.md §9.2)
        # and desk-env tests inspect and render Word, Excel, PowerPoint and PDF outputs in CI.
        # markdown renders the docs pages in tests/test_sidecar_docs.py.
        "dev": [
            "ruff==0.16.10",
            "mypy==2.4.0",
            "pytest-xdist==3.8.0",
            # Property tests (docs/dev/contracts-and-properties.md): the fixed seed gives the same
            # examples only with the same version.
            "hypothesis==6.179.0",
            "python-docx>=1.2.0",
            "olefile==0.47",
            "openpyxl>=3.1.5",
            "python-pptx>=1.0.2",
            "pypdf>=7.2.0",
            # 5.15.2 ships wheels for macOS 13 and later; macOS 12 (Darwin 21) takes the Mac pin.
            "pypdfium2==5.15.2; (sys_platform != 'win32' or platform_machine != 'ARM64')"
            " and (sys_platform != 'darwin' or '21.' not in platform_release)",
            "pypdfium2==5.11.0; sys_platform == 'darwin' and '21.' in platform_release",
            "reportlab==5.1.2",
            "markdown>=3.7",
            # The terminal tests of the built `ragon` (tests/test_ragon_node_slash.py and the
            # slash-command suite).
            "pexpect>=4.9; sys_platform != 'win32'",
            "pyte>=0.8.2",
        ],
        # The vendors' Python SDKs, unmodified: tests/test_gate_sdk_compat.py (AUTH §18) and
        # tests/test_gate_vendor_sdks.py (CLAUDE_API CA1). Never in the node venv.
        "sdk": ["openai>=2.0", "anthropic>=2.0"],
    },
    entry_points={
        "console_scripts": [
            "ragon-admin=dreamference.cli:main",
            # `ragon-search` and `ragon-fetch` are not console scripts: they are Rust binaries
            # (ragon-web-rs/) that `ragon-admin codex build` installs beside `ragon`.
        ],
    },
)
