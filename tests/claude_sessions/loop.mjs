// One loop of the TypeScript Agent SDK: the task in, the last result out. Its settings are its environment.
import { query } from "@anthropic-ai/claude-agent-sdk";

const [task, allowed] = process.argv.slice(2);
for await (const message of query({
  prompt: task,
  options: { permissionMode: "acceptEdits", allowedTools: [allowed] },
})) {
  if (message.type !== "result") continue;
  if (message.is_error) throw new Error(JSON.stringify(message));
  console.log(message.result);
}
