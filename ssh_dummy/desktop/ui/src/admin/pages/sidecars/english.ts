// English strings and help texts for Admin Sidecars & Air-Gap (row A51, RQ-49.1, RQ-49.2).
import { localized, msg } from "../../../i18n";

export const sidecarsText = localized({
  title: "Sidecars and web tools",
  airgapTitle: "Node air-gap",
  airgapHeading: (node: string) => msg("Air-gap mode · {node}", { node }),
  airgapState: "Current mode",
  airgapOn: "Air-gapped (on)",
  airgapOff: "Network allowed (off)",
  airgapConfigured: "Node config file",
  airgapTurnOn: "Turn on air-gap",
  airgapTurnOff: "Turn off air-gap",
  airgapStatusLabel: "Check air-gap state",
  airgapSetLabel: "Set node air-gap mode",
  airgapLevelField: "Air-gap mode",
  airgapOnEffect: (node: string) =>
    msg("Turn on air-gap mode on {node}. Sandboxed commands lose network access and network-marked Admin actions on {node} are disabled.", { node }),
  airgapOffEffect: (node: string) =>
    msg("Turn off air-gap mode on {node}. New sessions may give sandboxed commands network access, load non-vendor plugins, and run network-marked Admin actions on {node}.", { node }),
  airgapExplanation:
    "Turning air-gap on puts every sandboxed agent command into an empty network namespace with host control sockets masked, refuses Full Access, disables session plugins and web/image search tools, stops outbound Forge mirrors and release checks, and disables every network-marked Admin action on this node.",
  airgapStaysLocal:
    "What keeps working: the local model server, local speech-to-text transcription, local code and file index queries, and already-downloaded models.",
  airgapOverrideEnv:
    "Held air-gapped by DREAMFERENCE_RAGON_AIRGAPPED in the node environment.",
  airgapOverrideRepo:
    "Held air-gapped by a stricter configuration file on this node.",
  airgapOverrideSealed:
    "Held air-gapped by an active session seal on this node.",
  airgapOverrideResolver:
    "Held air-gapped fail-closed because the canonical ragon air-gap reader could not answer.",
  airgapUnwritable:
    "The node's air-gap configuration file is unreadable or unwritable; changes are disabled.",
  lastAuditLabel: "Last egress audit",
  lastAuditNone: "No egress audit recorded on this node yet.",
  lastAuditPass: (at: string, surface: string) => msg("Passed ({surface}) · {at}", { surface, at }),
  lastAuditFail: (at: string, surface: string, count: number) =>
    msg("Failed ({surface}, {count, plural, one {# problem} other {# problems}}) · {at}", { surface, count, at }),
  lastAuditUnproven: (at: string, surface: string) => msg("Unproven ({surface}) · {at}", { surface, at }),
  airgappedDisabled: "This node is air-gapped.",
  openJobs: "Open Jobs page",
  runningLabel: "Running",
  enabledLabel: "On or off",
  memoryLabel: "Memory",
  settingsLabel: "Settings",
  servicesHeading: "Services",
  moreLabel: (service: string) => msg("More actions and settings: {service}", { service }),
  stateRunning: "Running",
  stateStopped: "Stopped",
  stateOnDemand: "On-demand",
  stateNodeDisplay: "On node display",
  stateOn: "On",
  stateOff: "Off",
  stateReady: "Ready",
  stateNotSetUp: "Not set up",
  stateInstalled: "Installed",
  stateNotInstalled: "Not installed",
  memoryNotRunning: "Not running",
  memoryOnDemand: "Host-wide indexing budget",
  memoryClientSession: "Per desktop session",
  unavailable: "Unavailable",
  start: "Start",
  stop: "Stop",
  restart: "Restart",
  setup: "Set up",
  refreshSetup: "Refresh setup",
  install: "Install",
  reinstall: "Reinstall",
  noSiglipField: "Skip SigLIP pre-filter",
  helperManualNote:
    "Desktop sandbox profile setup requires the root-helper ticket path or running `ragon-admin desktop install` at the node.",
  memoryGiB: (value: string) => msg("{value} GiB", { value }),
  memoryMiB: (value: string) => msg("{value} MiB", { value }),
  wordReady: "ready",
  wordMissing: "missing",
  wordNone: "none",
  wordCovered: "covered",
  wordNeedsProfile: "needs profile",
  siglipRunning: "SigLIP running",
  siglipOff: "SigLIP off",
  mcpReady: "MCP ready",
  mcpMissing: "MCP missing",
  settingsPortLan: (port: string) => msg("Port {port} (LAN)", { port }),
  settingsPortLoopback: (port: string) => msg("Port {port} (loopback)", { port }),
  settingsConfig: (mode: string) => msg("config: {mode}", { mode }),
  settingsEnginesSuspended: (healthy: number, suspended: number) =>
    msg("engines: {healthy} ok, {suspended} suspended", { healthy, suspended }),
  settingsEngines: (healthy: number) => msg("engines: {healthy} ok", { healthy }),
  settingsGoogle: (port: string, count: number) =>
    msg("Port {port} (loopback) · {count, plural, one {# connected account} other {# connected accounts}} · browser sign-in at node", { port, count }),
  settingsImages: (port: string, siglip: string, stored: number, mcp: string) =>
    msg("Port {port} (loopback) · {siglip} · {stored} cached · {mcp}", { port, siglip, stored, mcp }),
  settingsVoice: (port: string, model: string, device: string) =>
    msg("Port {port} (loopback) · {model} ({device})", { port, model, device }),
  settingsCodex: (binary: string) => msg("Binary {binary} · local daemon", { binary }),
  settingsCode: (binary: string, installed: number, total: number) =>
    msg("Binary {binary} · {installed} of {total} language indexers", { binary, installed, total }),
  settingsDocs: (binary: string, runtime: string, ocr: string) =>
    msg("Binary {binary} · runtime {runtime} · OCR {ocr}", { binary, runtime, ocr }),
  settingsDesktop: (version: string, bundled: string, sandbox: string) =>
    msg("Version {version} · bundled ragon {bundled} · sandbox {sandbox}", { version, bundled, sandbox }),
  cards: {
    searxng: {
      title: "SearXNG search",
      description: "Local metasearch container behind `ragon-search` and image search.",
      statusLabel: "SearXNG status",
      startLabel: "Start SearXNG",
      restartLabel: "Restart SearXNG",
      startEffect: (node: string) => msg("Start or refresh the SearXNG container on {node}.", { node }),
    },
    google: {
      title: "Google service",
      description: "Read-only Gmail, Drive, and Calendar sidecar on loopback. Sign-in needs a browser at the node.",
      statusLabel: "Google service status",
      startLabel: "Start Google service",
      stopLabel: "Stop Google service",
      restartLabel: "Restart Google service",
      startEffect: (node: string) => msg("Start the Google service container on {node}.", { node }),
      stopEffect: (node: string) =>
        msg("Stop the Google service container on {node}. Connected accounts remain stored.", { node }),
      restartEffect: (node: string) =>
        msg("Restart the Google service container on {node}. Active app reads pause briefly.", { node }),
    },
    images: {
      title: "Image search",
      description: "Searches SearXNG images, ranks candidates with the served vision model, and caches results locally.",
      statusLabel: "Image search status",
      startLabel: "Start image search",
      stopLabel: "Stop image search",
      restartLabel: "Restart image search",
      startEffect: (node: string) => msg("Start the image search sidecar on {node}.", { node }),
      stopEffect: (node: string) => msg("Stop the image search and SigLIP containers on {node}.", { node }),
      restartEffect: (node: string) => msg("Restart the image search sidecar on {node}.", { node }),
    },
    voice: {
      title: "Voice transcription",
      description: "Local CPU Whisper speech-to-text sidecar behind microphone dictation in `ragon web` and the app.",
      statusLabel: "Voice status",
      startLabel: "Start voice sidecar",
      stopLabel: "Stop voice sidecar",
      restartLabel: "Restart voice sidecar",
      startEffect: (node: string) => msg("Start the speech-to-text container on {node}.", { node }),
      stopEffect: (node: string) => msg("Stop the speech-to-text container on {node}. Dictation stops until restarted.", { node }),
      restartEffect: (node: string) => msg("Restart the speech-to-text container on {node}.", { node }),
    },
    codex: {
      title: "Ragon app-server daemon",
      description: "Background `ragon app-server` daemon on this node.",
      startLabel: "Start app-server daemon",
      stopLabel: "Stop app-server daemon",
      restartLabel: "Restart app-server daemon",
      startEffect: (node: string) => msg("Start the ragon app-server daemon on {node}.", { node }),
      stopEffect: (node: string) => msg("Stop the ragon app-server daemon on {node}.", { node }),
      restartEffect: (node: string) => msg("Restart the ragon app-server daemon on {node}.", { node }),
    },
    code: {
      title: "Code index (`ragon-code`)",
      description: "Language indexers and graph store for symbol definitions, references, and callers.",
      setupLabel: "Set up code index tools",
      restartLabel: "Refresh code index tools",
      setupEffect: (node: string) => msg("Install or refresh pinned language indexers for ragon-code on {node}.", { node }),
    },
    docs: {
      title: "Local file index (`ragon-docs`)",
      description: "Sandboxed local document and OCR index with no network sockets.",
      setupLabel: "Set up local file index",
      restartLabel: "Refresh local file index",
      setupEffect: (node: string) => msg("Install or refresh local runtime and OCR libraries for ragon-docs on {node}.", { node }),
    },
    desktop: {
      title: "Desktop app",
      description: "Electron desktop client status and sandbox profile readiness on this node.",
      statusLabel: "Desktop status",
      installLabel: "Install desktop prerequisites",
      restartLabel: "Reinstall desktop prerequisites",
      installEffect: (node: string) => msg("Install desktop packages and sandbox profile prerequisites on {node}.", { node }),
    },
  },
});

export const sidecarsActionHelp: Record<string, string> = localized({
  "airgap.status":
    "Reads the node's effective air-gap level, stricter-tier overrides, last egress audit verdict, and local sidecar status.",
  "airgap.set":
    "Switches node-wide air-gap mode on or off in the node's user configuration and verifies effective read-back.",
  "searxng.status":
    "Reads SearXNG container status, memory, configuration mode, and general web search engine health.",
  "searxng.start":
    "Starts or refreshes the SearXNG search container on the isolated sidecar network.",
  "google.status":
    "Reads Google service container state, memory, and connected account count without exposing emails or OAuth tokens.",
  "google.start":
    "Starts the loopback Google service container for read-only Gmail, Drive, and Calendar access.",
  "google.stop":
    "Stops the Google service container while keeping stored account credentials on disk.",
  "images.status":
    "Reads image search and SigLIP container state, memory, cached image count, and MCP readiness.",
  "images.start":
    "Starts or restarts the image search sidecar and optional SigLIP pre-filter container.",
  "images.stop":
    "Stops the image search and SigLIP containers on this node.",
  "voice.status":
    "Reads local speech-to-text container state, memory, and Whisper model settings.",
  "voice.start":
    "Starts the local CPU Whisper speech-to-text sidecar on loopback.",
  "voice.stop":
    "Stops the speech-to-text sidecar container on this node.",
  "codex.start":
    "Starts the background `ragon app-server` daemon on this node.",
  "codex.stop":
    "Stops the background `ragon app-server` daemon on this node.",
  "code.setup":
    "Installs or refreshes pinned language indexer binaries used by `ragon-code`.",
  "docs.setup":
    "Installs or refreshes pinned ONNX and OCR runtime libraries used by `ragon-docs`.",
  "desktop.status":
    "Checks whether the desktop app, bundled `ragon` binary, and sandbox profile are ready on this node.",
  "desktop.install":
    "Installs desktop toolchain packages and the Chromium user-namespace AppArmor profile.",
});

export const sidecarsFieldHelp: Record<string, string> = localized({
  "airgap.set.level":
    "Choose `on` to cut sandboxed command network access and disable Net actions, or `off` to allow network access.",
  "images.start.noSiglip":
    "When checked, skips starting the optional SigLIP pre-filter container and ranks candidates directly.",
});
