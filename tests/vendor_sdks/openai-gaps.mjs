// The OpenAI TypeScript SDK against a gate: streams, tools, structured output and an image on both
// routes, a feature the node lacks, the older `functions` and a route the node does not have.
// Usage: node openai-gaps.mjs BASE_URL KEY MODEL IMAGE_URL; prints one JSON object of what it read.
import OpenAI, { NotFoundError } from "openai";

const [baseURL, apiKey, model, url] = process.argv.slice(2);
const client = new OpenAI({ baseURL: `${baseURL}/v1`, apiKey, maxRetries: 0 });
const parameters = { type: "object", properties: { city: { type: "string" } } };
const schema = { type: "object", properties: { ok: { type: "boolean" } } };
const text = { type: "text", text: "What is this?" };
const messages = [{ role: "user", content: [text, { type: "image_url", image_url: { url } }] }];
const input = [
  {
    role: "user",
    content: [
      { type: "input_text", text: "What is this?" },
      { type: "input_image", image_url: url, detail: "auto" },
    ],
  },
];
const chat = {
  model,
  messages,
  user: "u",
  tools: [{ type: "function", function: { name: "weather", parameters } }],
  response_format: { type: "json_schema", json_schema: { name: "answer", schema } },
};
const response = {
  model,
  input,
  truncation: "auto",
  tools: [{ type: "function", name: "weather", parameters, strict: false }, { type: "web_search" }],
  text: { format: { type: "json_schema", name: "answer", schema } },
};
const read = {};

const first = await client.chat.completions.create(chat).withResponse();
read.chat = first.data.choices[0].message.tool_calls[0].function;
read.chatNote = first.response.headers.get("ragon-compat");
read.chatText = "";
for await (const chunk of await client.chat.completions.create({ ...chat, stream: true })) {
  read.chatText += chunk.choices[0]?.delta.content ?? "";
}
const second = await client.responses.create(response).withResponse();
const { name, arguments: given } = second.data.output[0];
read.response = { name, arguments: given };
read.responseNote = second.response.headers.get("ragon-compat");
read.responseText = "";
for await (const event of await client.responses.create({ ...response, stream: true })) {
  if (event.type === "response.output_text.delta") read.responseText += event.delta;
  if (event.type === "response.completed") read.whole = event.response.output_text ?? "";
}
const older = { model, messages, functions: [{ name: "weather", parameters }] };
read.older = (await client.chat.completions.create(older)).choices[0].message.function_call ?? null;
try {
  await client.moderations.create({ input: "x" });
} catch (error) {
  read.missing = { typed: error instanceof NotFoundError, code: error.code ?? null };
}
console.log(JSON.stringify(read));
