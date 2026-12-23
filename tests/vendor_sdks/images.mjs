// The Anthropic TypeScript SDK against a gate: an image in a turn and one in a tool result.
// With an image's URL, that is the source. Usage: node images.mjs BASE_URL KEY MODEL PNG_BASE64 [URL];
// prints one JSON object of what the SDK read.
import Anthropic, { BadRequestError } from "@anthropic-ai/sdk";

const [baseURL, apiKey, model, data, url] = process.argv.slice(2);
const client = new Anthropic({ baseURL, apiKey, maxRetries: 0 });
const turns = (media_type) => {
  const source = url ? { type: "url", url } : { type: "base64", media_type, data };
  const image = { type: "image", source };
  const shown = [{ type: "text", text: "The screen:" }, image];
  return [
    { role: "user", content: [image, { type: "text", text: "What is this?" }] },
    { role: "assistant", content: [{ type: "tool_use", id: "toolu_1", name: "weather", input: {} }] },
    { role: "user", content: [{ type: "tool_result", tool_use_id: "toolu_1", content: shown }] },
  ];
};
const tools = [{ name: "weather", input_schema: { type: "object" } }];
const send = (media) => client.messages.create({ model, max_tokens: 64, tools, messages: turns(media) });

let refused = null;
try {
  if (!url) await send("image/tiff");
} catch (error) {
  refused = { typed: error instanceof BadRequestError, status: error.status };
}
const message = await send("image/png");
console.log(JSON.stringify({ text: message.content[0].text, refused }));
