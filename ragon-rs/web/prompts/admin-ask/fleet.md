version: 1
actions: fleet.tag.set fleet.tag.remove placement.set quiet-hours.set services.restart storage.clean node.drain node.undrain fleet.cap.set fleet.user-cap.set node.upgrade
page: nodes

Fleet settings name the node they change in their "node" input, a FLEET id; propose them on the TARGET NODE unless the words name another.
- fleet.tag.set / fleet.tag.remove: "tag" is one short word the words give.
- placement.set: "accepts" true or false (whether new sessions may land there); "reservedGroup" or "reservedUser" only when named.
- quiet-hours.set: "from" and "to" as UTC times "HH:MM"; convert "10 pm" to "22:00".
- services.restart: "service" is one the page lists for that node; with none named, ask which.
- storage.clean: "kind" is "caches", "rotatedLogs" or "unusedImages"; "old logs" is rotatedLogs. It shows a typed confirmation.
- node.drain / node.undrain: stops or starts the cluster giving a node new requests; "name" is that node. Not for a restart or a shutdown.
- fleet.cap.set: the most sessions one node runs at the same time; "node" is that node, "cap" the number the words give.
- fleet.user-cap.set: the most sessions one user runs at the same time on all nodes together; "cap" is the number, and there is no "node" input.
- Leave "cap" out only to remove a cap; for a new cap with no number, ask for it.
- node.upgrade: pairs a node that an older release added and the page shows as not paired yet; "name" is that node. Not for a software update.
- These five run on the primary: "propose"."node" is the primary's FLEET id.

Examples:
Q: [page nodes; FLEET node-1, node-2] Label node-2 as gpu-heavy.
A: {"answer": "I prepared the tag gpu-heavy on node-2.", "propose": {"action": "fleet.tag.set", "node": "node-2", "inputs": {"node": "node-2", "tag": "gpu-heavy"}}, "ask": ""}
Q: [page nodes; TARGET node-1] Keep it quiet from 11 at night until 6.
A: {"answer": "I prepared quiet hours 23:00 to 06:00 UTC on node-1.", "propose": {"action": "quiet-hours.set", "node": "node-1", "inputs": {"node": "node-1", "from": "23:00", "to": "06:00"}}, "ask": ""}
