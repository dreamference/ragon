// Row 107 of the fake-tests audit: `transcribe()` (voice.ts) against the REAL speech server's HTTP
// handler and multipart parser (`dreamference/chat/speech_native.py`, the one the Mac node runs and
// whose request is the Linux sidecar's: `tests/test_speech_native.py` pins them equal), started as
// a child process, not a callback that records its `FormData`. Only the speech MODEL behind it is
// the repository's own stand-in transcriber (`StandInTranscriber`, which answers with the media
// type and byte count it was given), so the text proves the upload was parsed. The model id and the
// port the app uses are read from the Python constants (`STT_MODEL`, `PORT`), not typed here.
// The real `Systran/faster-whisper-small` decode needs the speech sidecar container: the QA box check.

import { spawn, type ChildProcess } from "node:child_process";
import path from "node:path";

import { afterAll, beforeAll, describe, expect, it } from "vitest";

import { requireReal } from "./real-ragon";
import { SPEECH_MODEL, SPEECH_URL, transcribe } from "./voice";

const REPO = path.resolve(__dirname, "..", "..", "..");
const PYTHON = process.env.RAGON_REAL_PYTHON?.trim() || (process.platform === "win32" ? "python" : "python3");

const SERVER = `
import json, sys
sys.path.insert(0, sys.argv[1])
from dreamference.chat.speech_native import PORT, TRANSCRIPTIONS_PATH, StandInTranscriber, make_server
from dreamference.chat.speech_sidecar import STT_MODEL
server = make_server(StandInTranscriber(), port=0)
print(json.dumps({"port": server.server_address[1], "model": STT_MODEL, "default_port": PORT, "path": TRANSCRIPTIONS_PATH}), flush=True)
server.serve_forever()
`;

let child: ChildProcess | null = null;
let served: { port: number; model: string; default_port: number; path: string } | null = null;
let unavailable = "";

beforeAll(async () => {
  child = spawn(PYTHON, ["-I", "-c", SERVER, REPO], { cwd: REPO, stdio: ["ignore", "pipe", "pipe"] });
  let errors = "";
  child.stderr?.on("data", (chunk) => (errors += String(chunk)));
  served = await new Promise((resolve) => {
    const timer = setTimeout(() => resolve(null), 20_000);
    let out = "";
    child?.stdout?.on("data", (chunk) => {
      out += String(chunk);
      const line = out.split("\n")[0];
      if (out.includes("\n")) {
        clearTimeout(timer);
        try {
          resolve(JSON.parse(line));
        } catch {
          resolve(null);
        }
      }
    });
    child?.on("exit", () => resolve(null));
  });
  if (!served) unavailable = `the real speech server did not start (${PYTHON}): ${errors.split("\n").slice(-3).join(" | ")}`;
  if (!served && requireReal()) throw new Error(unavailable);
}, 30_000);

afterAll(() => {
  child?.kill();
});

// A fetch to the real server at its test port: the URL's host and path stay the app's own.
const toServer = (url: string | URL | Request, init?: RequestInit) => {
  const target = new URL(String(url));
  expect(target.pathname).toBe(served?.path);
  target.port = String(served?.port);
  return fetch(target, init);
};

describe("the app's dictation against the real speech server", () => {
  it("asks the port, the path and the model the speech server serves", (context) => {
    if (!served) return context.skip();
    expect(new URL(SPEECH_URL).port).toBe(String(served.default_port));
    expect(new URL(SPEECH_URL).pathname).toBe(served.path);
    expect(SPEECH_MODEL).toBe(served.model);
  });

  it("sends a multipart upload the real parser reads: the media type and every byte arrive", async (context) => {
    if (!served) return context.skip();
    const audio = Buffer.alloc(4321, 7);
    const answer = await transcribe({ mime: "audio/webm;codecs=opus", data: audio.toString("base64") }, toServer, ["Ragon", "kubectl"]);
    expect(answer.text).toBe("stand-in audio/webm 4321");
    const wav = await transcribe({ mime: "audio/wav", data: Buffer.alloc(99, 1).toString("base64") }, toServer);
    expect(wav.text).toBe("stand-in audio/wav 99");
  });

  it("reports the server's refusal as the app's error, not as text", async (context) => {
    if (!served) return context.skip();
    const wrongPath = (url: string | URL | Request, init?: RequestInit) => {
      const target = new URL(String(url));
      target.port = String(served?.port);
      target.pathname = "/v1/audio/other";
      return fetch(target, init);
    };
    await expect(transcribe({ mime: "audio/webm", data: Buffer.from("x").toString("base64") }, wrongPath)).rejects.toThrow("HTTP 404");
  });
});
