"""Where `fleet.run` sends each action on a member's Admin REST API.

`fleet_routes.json` beside this module is generated from the web server's registry by
`scripts/gen_admin_rest_ts.py` and ships in the wheel: a release install has no source tree.
"""

import json
from pathlib import Path
from typing import Any, Final
from urllib.parse import quote


class FleetRoutes:
    """The member routes of the fleet actions."""

    PATH: Final[Path] = Path(__file__).with_name("fleet_routes.json")
    BASE: Final[str] = "/api/admin/v1"

    @classmethod
    def find(cls, action: str, node_id: str) -> tuple[str, str] | None:
        """Finds one action's request on one member.

        Args:
            action: The catalogue action.
            node_id: The member's id.

        Returns:
            tuple[str, str] | None: The HTTP method and the path, or None for an action without one.
        """
        routes: dict[str, Any] = json.loads(cls.PATH.read_text(encoding="utf-8"))
        route = routes.get(action)
        if route is None:
            return None
        path = str(route["path"]).replace("{nodeId}", quote(node_id, safe=""))
        return str(route["method"]), cls.BASE + path
