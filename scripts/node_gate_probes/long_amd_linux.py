"""Read the AMD Linux kill/restart trial."""

from long_records import healthy, integer, require, string


def restart(records):
    kill, models, unit = records
    require([r["event"] for r in records] == ["kill", "models", "unit"], "incomplete restart trial")
    require(
        integer(kill, "signal") == 9 and integer(kill, "active_requests") > 0,
        "no kill under load",
    )
    return {
        "restart_ok": int(integer(kill, "pid", 1) != integer(models, "pid", 1) and healthy(models)),
        "restart_s": models["at"] - kill["at"],
        "service_enabled": int(string(unit, "stdout") == "enabled"),
    }
