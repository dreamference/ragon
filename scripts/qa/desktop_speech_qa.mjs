import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { transcribe } from "../../desktop/electron/src/voice.ts";

// Flite's SLT voice reads this synthetic phrase. The fixture is mono 16 kHz PCM.
const expected = "the blue bicycle is next to the garden gate";
const wav = await readFile(new URL("./desktop_speech.wav", import.meta.url));
const endpoint = new URL(process.argv[2]);
const { text } = await transcribe(
  { mime: "audio/wav", data: wav.toString("base64") },
  // Use the disposable container's loopback port and keep the real request and response.
  (url, init) => {
    const request = new URL(url);
    endpoint.pathname = request.pathname;
    endpoint.search = request.search;
    return fetch(endpoint, { ...init, redirect: "error" });
  },
);
const words = text.toLowerCase().replace(/[^\p{L}\p{N}]+/gu, " ").trim();
assert.equal(words, expected);
console.log(`Speech sidecar transcribed the WAV fixture: ${text}`);
