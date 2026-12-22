// The Anthropic TypeScript SDK against a gate: one streamed answer, then a tool loop, streamed and not.
// Usage: node stream-tools.mjs BASE_URL KEY MODEL; prints one JSON object of what the SDK read.
import Anthropic from "@anthropic-ai/sdk";

const [baseURL, apiKey, model] = process.argv.slice(2);
const client = new Anthropic({ baseURL, apiKey, maxRetries: 0 });
const ask = [{ role: "user", content: "ping" }];
const tools = [
  {
    name: "weather",
    description: "The weather in a city.",
    input_schema: { type: "object", properties: { city: { type: "string" } } },
  },
];

const pieces = [];
const stream = client.messages.stream({ model, max_tokens: 64, messages: ask });
stream.on("text", (piece) => pieces.push(piece));
const message = await stream.finalMessage();

const streamed = (body) => client.messages.stream(body).finalMessage();
const whole = (body) => client.messages.create(body);
const loops = [];
for (const send of [streamed, whole]) {
  const asked = { model, max_tokens: 64, tools };
  const turn = await send({ ...asked, messages: ask });
  const call = turn.content.at(-1);
  const result = { type: "tool_result", tool_use_id: call.id, content: "rain" };
  const back = [...ask, { role: "assistant", content: turn.content }, { role: "user", content: [result] }];
  const last = await send({ ...asked, messages: back });
  loops.push({ name: call.name, input: call.input, stop: turn.stop_reason, answer: last.content[0].text });
}

console.log(
  JSON.stringify({ streamed: { pieces, text: message.content[0].text, stop: message.stop_reason }, loops }),
);
