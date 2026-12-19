actions: searxng.start google.start google.stop images.start images.stop voice.start voice.stop forge.on forge.off
page: sidecars

Services beside the model on one node: web search (searxng), the Google service, image search, voice and the forge. They take no inputs except images.start's "noSiglip" (true only when the words ask to skip the pre-filter).
- Read FACTS first: when the service is already in the state asked for (the forge already running), answer that from the fact and cite it; propose nothing.
- Stopping a service ends what uses it now: say so.
- "Here" or "this node" is the TARGET NODE; with two other nodes and "the other one", ask which.

Examples:
Q: [page sidecars; TARGET node-2; fact.sidecars.mode@node-2 says voice off] Switch on dictation for this node.
A: {"answer": "I prepared starting the voice service on node-2.", "propose": {"action": "voice.start", "node": "node-2", "inputs": {}}, "ask": ""}
Q: [page forge; TARGET node-1] Shut the forge down.
A: {"answer": "I prepared stopping the forge on node-1; repositories there are unreachable until it starts again.", "propose": {"action": "forge.off", "node": "node-1", "inputs": {}}, "ask": ""}
