// T8 (audit egress --ide): inside the traced editor, sends one message from a headless panel to the
// real `ragon app-server` and writes the result file the audit reads. The extension host's own pid
// and executable are what the audit scopes the trace by.
const fs = require("node:fs");
const { attach, hasMethod, waitFor } = require("./drive.cjs");
const frames = require("./frames.cjs");

exports.run = async function run() {
  const resultPath = process.env.RAGON_IDE_AUDIT_RESULT;
  const prompt = process.env.RAGON_IDE_AUDIT_PROMPT || "Say hello.";
  const result = { replied: false, extension_host_pid: process.pid, editor_executable: process.execPath };
  const write = () => fs.writeFileSync(resultPath, JSON.stringify(result));
  write();
  const surface = await attach();
  try {
    await surface.send({ type: "work/start" });
    const send = (message) => surface.send({ type: "work/send", message });
    await send(frames.initialize(1));
    await send(frames.initialized());
    await send(frames.threadStart(2, process.env.RAGON_IDE_AUDIT_WORKSPACE));
    const thread = await waitFor(
      () => surface.events.map((e) => e && e.payload && e.payload.result && e.payload.result.thread).find((t) => t && t.id),
      "the thread",
      60000,
    );
    await send(frames.turnStart(3, thread.id, prompt));
    await waitFor(() => hasMethod(surface, "turn/completed"), "the reply", 240000);
    result.replied = surface.events.some(
      (e) =>
        e && e.payload && e.payload.method === "item/completed" && e.payload.params && e.payload.params.item &&
        e.payload.params.item.type === "agentMessage" && String(e.payload.params.item.text || "").trim() !== "",
    );
  } finally {
    surface.dispose();
    write();
  }
  if (!result.replied) throw new Error("the agent did not reply");
};
