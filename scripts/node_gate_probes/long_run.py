"""Fixed entry point for the platform-specific long trial probes."""

import sys

import long_amd_linux
import long_gate4
import long_mac
from long_night import night
from long_records import journal, require


def main(row, platform):
    require(platform in ("Linux", "Darwin"), "unsupported node platform")
    candidate, records, archive, start, end = journal(row, platform)
    probe = long_amd_linux if platform == "Linux" else long_mac
    if platform == "Linux" and row in ("G15", "G19"):
        trial = long_gate4.Gate4(records, archive, candidate, start, end)
        values = (
            dict(candidate=candidate, **long_gate4.memory(trial))
            if row == "G15"
            else long_gate4.soak(trial)
        )
    elif row == "G15":
        values = long_mac.memory(records)
    elif row == "G16":
        values = probe.restart(records)
    elif row == "G19":
        values = long_mac.soak(records)
    elif row == "G20":
        values = night(records, platform, candidate, archive)
    else:
        raise ValueError("unknown row")
    for key, value in values.items():
        # Both gates accept fixed-point decimal numbers only.
        if isinstance(value, float):
            value = format(value, ".15f").rstrip("0").rstrip(".")
        print(f"{key}={value}")


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (OSError, ValueError, TypeError, KeyError, OverflowError) as error:
        sys.exit(f"{sys.argv[1]}: cannot measure finished trial: {error}")
