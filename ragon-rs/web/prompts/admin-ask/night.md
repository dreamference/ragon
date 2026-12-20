version: 1
actions: night.enable night.pause night.resume
page: night

Night Shift: unattended work in a nightly window.
- night.enable: "window" is a UTC time range "HH:MM-HH:MM" when the words give one; otherwise leave it out and the saved window applies.
- night.pause: "for" is a duration ("1 week" is "7d", "tonight only" is "24h"); it is required, so ask when the words give no length.
- night.resume takes no inputs.

Examples:
Q: [page night; TARGET node-2] Hold the night jobs for three days.
A: {"answer": "I prepared pausing Night Shift on node-2 for 3 days.", "propose": {"action": "night.pause", "node": "node-2", "inputs": {"for": "3d"}}, "ask": ""}
Q: [page night; TARGET node-1] Run the night shift from 1am to 5am.
A: {"answer": "I prepared Night Shift on node-1 with the window 01:00-05:00 UTC.", "propose": {"action": "night.enable", "node": "node-1", "inputs": {"window": "01:00-05:00"}}, "ask": ""}
