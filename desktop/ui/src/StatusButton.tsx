// The one status button at the top right (APP_UI_MATCH R9, §6): what used to be a row of chips across
// the top of a chat (working count, node health, air-gapped state, context use) is listed in its
// popover, and a dot on the button shows the worst state. The top of the page stays empty otherwise.

import { useState } from "react";

import { parseRequests, requestsLine } from "./admin/pages/server/requests";
import type { MonitorChip } from "../../shared/monitor";
import { Icon } from "./icons";

export interface StatusLine {
  key: string;
  label: string;
  detail?: string;
  /** "warn" colours the dot. */
  tone?: "ok" | "warn";
  action?: { label: string; run: () => void };
}

/** The lines the popover lists, from what the page knows; a state that is quiet adds no line. */
export function statusLines(input: {
  working: number;
  monitor: { state: string; lines: string[]; requests?: MonitorChip["requests"] } | null;
  airgap: { level: string; source: string } | null;
  usage: { used: number; window: number; percent: number } | null;
  onCompress: (() => void) | null;
  /** The next-prompt estimate (contextRing.nextPromptDetail), shown under the context line. */
  nextPrompt?: string | null;
}): StatusLine[] {
  const lines: StatusLine[] = [];
  if (input.working > 1) lines.push({ key: "working", label: `${input.working} working`, detail: "Chats and subagents working at once share the one model server." });
  if (input.monitor && input.monitor.state !== "unknown" && input.monitor.state !== "off") {
    lines.push({ key: "node", label: `Node ${input.monitor.state}`, detail: input.monitor.lines.length ? input.monitor.lines.join("\n") : "Node monitor: everything is ok", tone: input.monitor.state === "ok" ? "ok" : "warn" });
  }
  if (input.airgap) lines.push({ key: "airgap", label: `Air-gapped ${input.airgap.level}`, detail: input.airgap.source, tone: "ok" });
  if (input.usage) {
    lines.push({ key: "context", label: `Context ${input.usage.percent}%`, detail: `${input.usage.used.toLocaleString()} of ${input.usage.window.toLocaleString()} tokens${input.nextPrompt ? `\n${input.nextPrompt}` : ""}`, tone: input.usage.percent >= 90 ? "warn" : "ok",
      ...(input.onCompress ? { action: { label: "Compress", run: input.onCompress } } : {}) });
  }
  const requests = requestsLine(parseRequests(input.monitor?.requests));
  if (requests) lines.push({ key: "requests", label: requests.label, detail: requests.detail, tone: requests.warn ? "warn" : "ok" });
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
        <StatusMenu lines={props.lines} close={() => setOpen(false)} />
      ) : null}
    </span>
  );
}

export function StatusMenu(props: { lines: StatusLine[]; close: () => void }) {
  return (
    <span className="menu status-menu" role="menu" aria-label="Status" onKeyDown={(event) => event.key === "Escape" && props.close()}>
      {props.lines.map((line) => (
        <span key={line.key} className={`menu-line status-line ${line.tone ?? ""}`} role="presentation" title={line.detail}>
          <strong>{line.label}</strong>
          {line.key === "context" && line.detail ? <span className="status-detail">{line.detail}</span> : null}
          {line.action ? <button className="link-button" role="menuitem" onClick={() => { props.close(); line.action?.run(); }}>{line.action.label}</button> : null}
        </span>
      ))}
    </span>
  );
}
