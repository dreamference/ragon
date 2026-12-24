"""Offline Windows pair weight tools. Run as python -m dreamference.cli.advisor_windows_weights."""

import argparse
from collections.abc import Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor.windows_pair_box import WindowsPairBox
from dreamference.advisor.windows_pair_plan import WindowsPairPlan
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver

PLAN: Final = "plan"
UNKNOWN: Final = "unknown"
# In the order of the fields of WindowsPairBox.
READINGS: Final = {
    "--dedicated-mib": "dedicated GPU memory of each box",
    "--in-use-mib": "GPU memory other programs hold on each box",
    "--host-mib": "memory each box has available outside the GPU",
    "--commit-mib": "memory Windows can still commit on each box",
    "--process-commit-mib": (
        "memory one process can still commit on each box: as --commit-mib, or less where a Windows "
        "job limits it"
    ),
    "--page-file-mib": "page file of each box now, to name the size to enter",
}


class AdvisorWindowsWeights:
    """Pack a checkpoint or inspect the pinned target's per-box byte budget."""

    @classmethod
    def run(cls, argv: Sequence[str] | None = None) -> int:
        """Run the offline tool when [features] advisor_windows_pair is explicitly true."""
        parser = argparse.ArgumentParser(description=cls.__doc__)
        commands = parser.add_subparsers(dest="command", required=True)
        plan = commands.add_parser(
            PLAN,
            help="print what each box must hold and refuse a short one",
            description="Print what each box must hold. A box is refused when it is short, and when "
            "any reading but the page file is missing.",
        )
        for option, meaning in READINGS.items():
            plan.add_argument(
                option,
                type=cls._reading,
                nargs=2,
                metavar=("FRONT", "BACK"),
                default=(None, None),
                help=f"{meaning}, or '{UNKNOWN}'",
            )
        plan.add_argument(
            "--rows-mib",
            type=cls._rows,
            default=0,
            help="host memory the check of a half needs for its rows; 512 for 4,096 tokens "
            "(default: 0, for a load alone)",
        )
        pack = commands.add_parser("pack", help="pack checkpoint shards into a new directory")
        pack.add_argument("checkpoint", type=Path)
        pack.add_argument("destination", type=Path)
        args = parser.parse_args(argv)
        data = ConfigFileStorageManager.load_config_dict(ConfigPathResolver.resolve_path())
        features = data.get("features")
        if not isinstance(features, dict) or features.get("advisor_windows_pair") is not True:
            print("Enable [features] advisor_windows_pair in the settings file to use this tool.")
            return 2
        if args.command == PLAN:
            names = (option.removeprefix("--").replace("-", "_") for option in READINGS)
            front, back = zip(*(getattr(args, name) for name in names), strict=True)
            boxes = (WindowsPairBox(*front), WindowsPairBox(*back))
            return WindowsPairPlan.report(print, boxes, args.rows_mib)

        from safetensors import SafetensorError

        from dreamference.advisor.windows_pair_packer import WindowsPairPacker

        try:
            print(WindowsPairPacker.pack(args.checkpoint, args.destination))
        except (OSError, ValueError, RuntimeError, SafetensorError) as error:
            print(f"❌ {error}")
            return 1
        return 0

    @staticmethod
    def _reading(text: str) -> int | None:
        return None if text == UNKNOWN else int(text)

    @staticmethod
    def _rows(text: str) -> int:
        if (rows := int(text)) < 0:
            raise ValueError(text)
        return rows


if __name__ == "__main__":
    raise SystemExit(AdvisorWindowsWeights.run())
