// The Anthropic TypeScript SDK against a gate: thinking and effort, a token count, and errors.
// Usage: node thinking-count.mjs BASE_URL KEY MODEL; prints one JSON object of what the SDK read.
import Anthropic, { BadRequestError, InternalServerError } from "@anthropic-ai/sdk";

const [baseURL, apiKey, model] = process.argv.slice(2);
const client = new Anthropic({ baseURL, apiKey, maxRetries: 0 });
const ask = [{ role: "user", content: "ping" }];
const asked = {
  model,
  max_tokens: 2048,
  thinking: { type: "enabled", budget_tokens: 1024 },
  output_config: { effort: "low" },
};

const whole = await client.messages.create({ ...asked, messages: ask });
const streamed = await client.messages.stream({ ...asked, messages: ask }).finalMessage();
const back = [...ask, { role: "assistant", content: streamed.content }, ...ask];
await client.messages.create({ ...asked, messages: back });
const counted = await client.messages.countTokens({ model, messages: ask });

async function refused(kind, send) {
  try {
    await send();
  } catch (error) {
    return { typed: error instanceof kind, status: error.status, type: error.error?.error?.type };
  }
  return null;
}
const version = await refused(BadRequestError, () =>
  client.messages.countTokens({ model, messages: ask }, { headers: { "anthropic-version": "2024-02-30" } }),
);
const late = await refused(InternalServerError, () => client.messages.create({ ...asked, messages: ask }));
// By itself the SDK asks again for an error that says so.
const patient = new Anthropic({ baseURL, apiKey, maxRetries: 1 });
const again = await patient.messages.create({ ...asked, messages: ask });

console.log(
  JSON.stringify({
    whole: whole.content.map((block) => [block.type, block.thinking ?? block.text]),
    same: JSON.stringify(whole.content[0]) === JSON.stringify(streamed.content[0]),
    counted: counted.input_tokens,
    version,
    late,
    again: again.content.at(-1).text,
  }),
);
