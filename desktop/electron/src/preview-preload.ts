// A preview page's preload, in each of its frames. It gives the page nothing: at `/airgapped on` it
// takes the page's WebRTC constructors away before the page's script runs (preview-guard.ts says
// why, and which frames this covers). No answer about the level counts as `on`.
import { contextBridge, ipcRenderer } from "electron";

import { PEER_CONSTRUCTORS, PREVIEW_AIRGAP_CHANNEL } from "./preview-guard";

function airgapOn(): boolean {
  try {
    return ipcRenderer.sendSync(PREVIEW_AIRGAP_CHANNEL) !== false;
  } catch {
    return true;
  }
}

if (airgapOn()) {
  contextBridge.executeInMainWorld({
    func: (names: readonly string[]) => {
      for (const name of names) delete (globalThis as Record<string, unknown>)[name];
    },
    args: [PEER_CONSTRUCTORS],
  });
}
