"""One loop of the Python Agent SDK: the task in, the last result out. Its settings are its environment."""

import asyncio
import sys

from claude_agent_sdk import ClaudeAgentOptions, ResultMessage, query


async def loop(task: str, allowed: str) -> None:
    options = ClaudeAgentOptions(permission_mode="acceptEdits", allowed_tools=[allowed])
    async for message in query(prompt=task, options=options):
        if isinstance(message, ResultMessage):
            assert not message.is_error, message
            print(message.result)


asyncio.run(loop(*sys.argv[1:]))
