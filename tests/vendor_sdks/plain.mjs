// The vendors' TypeScript SDKs against a gate: only the address and the key are changed.
// Usage: node plain.mjs BASE_URL KEY MODEL; prints one JSON object of what each SDK read.
import Anthropic, { NotFoundError } from "@anthropic-ai/sdk";
import OpenAI from "openai";

const [base, key, model] = process.argv.slice(2);
const ask = [{ role: "user", content: "ping" }];

const claude = new Anthropic({ baseURL: base, apiKey: key, maxRetries: 0 });
const message = await claude.messages.create({ model: "claude-opus-5-6", max_tokens: 64, messages: ask });
const models = [];
for await (const entry of claude.models.list({ limit: 1 })) models.push(entry.id);
const one = await claude.models.retrieve("claude-opus-5-6");
let refused = null;
try {
  await claude.messages.create({ model: "nope", max_tokens: 64, messages: ask });
} catch (error) {
  refused = { typed: error instanceof NotFoundError, status: error.status, id: error.requestID };
}

const openai = new OpenAI({ baseURL: `${base}/v1`, apiKey: key, maxRetries: 0 });
const chat = await openai.chat.completions.create({ model, messages: ask });

console.log(
  JSON.stringify({
    anthropic: {
      text: message.content[0].text,
      stop: message.stop_reason,
      model: message.model,
      usage: message.usage,
      request: message._request_id,
      models,
      one: one.display_name,
      refused,
    },
    openai: { text: chat.choices[0].message.content, finish: chat.choices[0].finish_reason },
  }),
);
