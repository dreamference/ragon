// The OpenAI TypeScript SDK's calls for embeddings, speech to text and text to speech.
// Usage: node services.mjs BASE_URL KEY; prints one JSON object of what it read.
import OpenAI, { toFile } from "openai";

const [baseURL, apiKey] = process.argv.slice(2);
const client = new OpenAI({ baseURL: `${baseURL}/v1`, apiKey, maxRetries: 0 });

async function read(asked) {
  try {
    return await asked();
  } catch (error) {
    return { status: error.status, type: error.type, code: error.code };
  }
}

const embeddings = await read(async () => {
  const model = "text-embedding-3-small";
  const answer = await client.embeddings.create({ model, input: "ping", encoding_format: "float" });
  return answer.data[0].embedding;
});
const transcription = await read(async () => {
  const file = await toFile(Buffer.from("RIFF-sound"), "a.wav", { type: "audio/wav" });
  return (await client.audio.transcriptions.create({ model: "whisper-1", file })).text;
});
const speech = await read(async () => {
  const answer = await client.audio.speech.create({ model: "tts-1", voice: "alloy", input: "ping" });
  return Buffer.from(await answer.arrayBuffer()).toString("base64");
});
console.log(JSON.stringify({ embeddings, transcription, speech }));
