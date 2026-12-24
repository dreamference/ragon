// The one status button at the top right (APP_UI_MATCH R9, §6): what used to be a row of chips across
// the top of a chat (working count, node health, air-gapped state, context use) is listed in its
// popover, and a dot on the button shows the worst state. The top of the page stays empty otherwise.

import { useState } from "react";

import { NEXT_PROMPT_IN_STATUS, SERVER_REQUEST_COUNTS } from "./releaseSwitches";
import type { ContextCount } from "./contextRing";
import type { MonitorChip } from "./bridge";
import { Icon } from "./icons";

export interface StatusLine {
  key: string;
  label: string;
  detail?: string;
  estimate?: string;
  /** How full this is, drawn as a bar. */
  percent?: number;
  /** "warn" colours the dot. */
  tone?: "ok" | "warn";
  action?: { label: string; run: () => void };
}

/** The lines the popover lists, from what the page knows; a state that is quiet adds no line. */
export function statusLines(input: {
  working: number;
  monitor: Pick<MonitorChip, "lines" | "requests"> & { state: string } | null;
  airgap: { level: string; source: string } | null;
  usage: { used: number; window: number; percent: number } | null;
  onCompress: (() => void) | null;
  nextPrompt?: ContextCount | null;
}): StatusLine[] {
  const lines: StatusLine[] = [];
  if (input.working > 1) lines.push({ key: "working", label: `${input.working} working`, detail: "Chats and subagents working at once share the one model server." });
  if (input.monitor && input.monitor.state !== "unknown" && input.monitor.state !== "off") {
    lines.push({ key: "node", label: `Node ${input.monitor.state}`, detail: input.monitor.lines.length ? input.monitor.lines.join("\n") : "Node monitor: everything is ok", tone: input.monitor.state === "ok" ? "ok" : "warn" });
  }
  if (input.airgap) lines.push({ key: "airgap", label: `Air-gapped ${input.airgap.level}`, detail: input.airgap.source, tone: "ok" });
  if (input.usage) {
    lines.push({ key: "context", label: `Context ${input.usage.percent}%`, detail: `${input.usage.used.toLocaleString()} of ${input.usage.window.toLocaleString()} tokens`, percent: input.usage.percent, tone: input.usage.percent >= 90 ? "warn" : "ok",
      ...(input.onCompress ? { action: { label: "Compress", run: input.onCompress } } : {}) });
  }
  const count = input.nextPrompt;
  if (NEXT_PROMPT_IN_STATUS && count) {
    const n = (value: number) => value.toLocaleString();
    lines.push({ key: "next-prompt", label: "Next prompt estimate",
      estimate: `${n(count.used)} of ${n(count.limit)} tokens (history ${n(count.history)} + draft ${n(count.draft)} + images ${n(count.images)} + effort reserve ${n(count.effort)})`,
      tone: count.level === "ok" ? "ok" : "warn" });
  }
  const requests = input.monitor?.requests;
  if (SERVER_REQUEST_COUNTS && requests && (requests.running || requests.queue)) {
    const counts = [
      requests.running === undefined ? null : `${requests.running.toLocaleString()} active`,
      requests.queue === undefined ? null : `${requests.queue.toLocaleString()} queued`,
    ];
    lines.push({ key: "requests", label: counts.filter(value => value !== null).join(", "),
      tone: requests.queue ? "warn" : "ok" });
  }
  return lines;
}

export function StatusButton(props: { lines: StatusLine[] }) {
  const [open, setOpen] = useState(false);
  if (props.lines.length === 0) return null;
  const warn = props.lines.some((line) => line.tone === "warn");
  return (
    <span className="menu-anchor status-anchor">
      <button className={`icon status-button${warn ? " warn" : ""}`} aria-label="Status" title="Status" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="activity" size={16} />{warn ? <span className="status-dot" aria-hidden="true" /> : null}
      </button>
      {open ? (
        <span className="menu status-menu" role="menu" aria-label="Status" onKeyDown={(event) => event.key === "Escape" && setOpen(false)}>
          {props.lines.map((line) => (
            <span key={line.key} className={`menu-line status-line ${line.tone ?? ""}`} role="presentation" title={line.detail}>
              <strong>{line.label}</strong>
              {line.percent === undefined ? null : <span className="meter" aria-hidden="true"><span style={{ width: `${Math.min(100, line.percent)}%` }} /></span>}
              {line.estimate ? <span>{line.estimate}</span> : null}
              {line.action ? <button className="link-button" role="menuitem" onClick={() => { setOpen(false); line.action?.run(); }}>{line.action.label}</button> : null}
            </span>
          ))}
        </span>
      ) : null}
    </span>
  );
}
