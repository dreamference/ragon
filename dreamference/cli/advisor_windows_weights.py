"""Offline Windows pair weight tools. Run as python -m dreamference.cli.advisor_windows_weights."""

import argparse
from collections.abc import Sequence
from pathlib import Path
from typing import Final

from dreamference.advisor.windows_pair_box import DEDICATED_MIB, WindowsPairBox
from dreamference.advisor.windows_pair_plan import WindowsPairPlan
from dreamference.config.config_file_storage_manager import ConfigFileStorageManager
from dreamference.config.config_path_resolver import ConfigPathResolver

PLAN: Final = "plan"


class AdvisorWindowsWeights:
    """Pack a checkpoint or inspect the pinned target's per-box byte budget."""

    @classmethod
    def run(cls, argv: Sequence[str] | None = None) -> int:
        """Run the offline tool when [features] advisor_windows_pair is explicitly true."""
        parser = argparse.ArgumentParser(description=cls.__doc__)
        commands = parser.add_subparsers(dest="command", required=True)
        plan = commands.add_parser(
            PLAN, help="print what each box must hold and refuse a short one"
        )
        plan.add_argument(
            "--dedicated-mib",
            type=int,
            nargs=2,
            metavar=("FRONT", "BACK"),
            default=(DEDICATED_MIB, DEDICATED_MIB),
            help="dedicated GPU memory of each box (default: 98304)",
        )
        plan.add_argument(
            "--in-use-mib",
            type=int,
            nargs=2,
            metavar=("FRONT", "BACK"),
            default=(0, 0),
            help="GPU memory other programs hold on each box (default: 0)",
        )
        plan.add_argument(
            "--commit-mib",
            type=int,
            nargs=2,
            metavar=("FRONT", "BACK"),
            default=(None, None),
            help="memory Windows can still commit on each box (default: not checked)",
        )
        plan.add_argument(
            "--page-file-mib",
            type=int,
            nargs=2,
            metavar=("FRONT", "BACK"),
            default=(None, None),
            help="page file of each box now, to name the size to enter when --commit-mib is short",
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
            readings = (args.dedicated_mib, args.in_use_mib, args.commit_mib, args.page_file_mib)
            front, back = zip(*readings, strict=True)
            return WindowsPairPlan.report(print, (WindowsPairBox(*front), WindowsPairBox(*back)))

        from safetensors import SafetensorError

        from dreamference.advisor.windows_pair_packer import WindowsPairPacker

        try:
            print(WindowsPairPacker.pack(args.checkpoint, args.destination))
        except (OSError, ValueError, RuntimeError, SafetensorError) as error:
            print(f"❌ {error}")
            return 1
        return 0


if __name__ == "__main__":
    raise SystemExit(AdvisorWindowsWeights.run())
