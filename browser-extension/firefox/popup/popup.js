const api = globalThis.browser;
const out = document.getElementById("status");
const input = document.getElementById("code");
async function send(msg) {
  const r = await api.runtime.sendMessage(msg);
  out.textContent = r?.status ?? "no answer";
}
document.getElementById("connect").addEventListener("click", async () => {
  const code = input.value; input.value = "";
  await send({ ragonPopup: "connect", code });
});
document.getElementById("disconnect").addEventListener("click", () => send({ ragonPopup: "disconnect" }));
send({ ragonPopup: "status" });
