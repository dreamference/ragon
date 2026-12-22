// The Anthropic TypeScript SDK against a gate: a turn with a search and a fetch, streamed and not,
// then the turn returned to the gate and a fetch the gate refuses.
// Usage: node web.mjs BASE_URL KEY MODEL PAGE TOOLS_JSON; prints one JSON object of what the SDK read.
import Anthropic from "@anthropic-ai/sdk";

const [baseURL, apiKey, model, page, tools] = process.argv.slice(2);
const client = new Anthropic({ baseURL, apiKey, maxRetries: 0 });
const messages = [{ role: "user", content: page }];
const asked = { model, max_tokens: 64, tools: JSON.parse(tools) };

const streamed = await client.messages.stream({ ...asked, messages }).finalMessage();
const whole = await client.messages.create({ ...asked, messages });
const turns = [...messages, { role: "assistant", content: whole.content }, { role: "user", content: "again" }];
const last = await client.messages.create({ ...asked, messages: turns });
const refused = last.content.find((block) => block.type === "web_fetch_tool_result").content;
console.log(JSON.stringify({ streamed: streamed.content, whole: whole.content, refused }));
