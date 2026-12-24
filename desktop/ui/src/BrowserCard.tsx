// Browser Use cards and approval prompts in Work
// (specs/DREAMFERENCE_RAGON_BROWSER_USE.md §§5.1, 6.3, 7.1, 7.2, 8.1, 10.2, 10.3, 12.4 BU26).

import { useEffect, useRef, useState } from "react";

import {
  type BrowserModeState,
  type McpToolCallItem,
  browserCardView,
  browserElicitationReply,
  cleanPngBase64,
  parseBrowserElicitation,
} from "./browserCardModel";
import { Icon } from "./icons";

export interface BrowserCardProps {
  item: McpToolCallItem;
  progress?: readonly string[];
  inheritedMode?: BrowserModeState | null;
  airgappedOn?: boolean;
  codexHome?: string | null;
  scopeBucket?: string | null;
  onOpenShot?: (path: string) => void;
  readShot?: (path: string) => Promise<string | null>;
}

export function BrowserCard(props: BrowserCardProps) {
  const { item, progress, inheritedMode, airgappedOn, codexHome, scopeBucket, onOpenShot, readShot } = props;
  const view = browserCardView(item, { progress, inheritedMode, airgappedOn, codexHome, scopeBucket });
  const inlineDataUrl = view.screenshot?.dataUrl ?? null;
  const shotPath = view.screenshot?.shotPath ?? null;

  const [loadedShot, setLoadedShot] = useState<{ path: string; dataUrl: string } | null>(null);
  const [expandedShot, setExpandedShot] = useState(false);

  // The window hands a new reader on every render; the file is read once per path, not once per render.
  const reader = useRef(readShot);
  reader.current = readShot;
  const canRead = Boolean(readShot);
  useEffect(() => {
    if (inlineDataUrl || !shotPath || !canRead) return;
    let cancelled = false;
    reader.current?.(shotPath)
      ?.then((rawBase64) => {
        if (cancelled || !rawBase64) return;
        const valid = cleanPngBase64(rawBase64);
        if (valid) setLoadedShot({ path: shotPath, dataUrl: `data:image/png;base64,${valid}` });
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [inlineDataUrl, shotPath, canRead]);

  const resolvedDataUrl = inlineDataUrl ?? (shotPath && loadedShot?.path === shotPath ? loadedShot.dataUrl : null);
  const safeSrc = resolvedDataUrl && resolvedDataUrl.startsWith("data:image/png;base64,") ? resolvedDataUrl : null;

  return (
    <div className={`item tool browser-card status-${item.status}${view.failed ? " failed" : ""}`} data-browser-tool={view.tool}>
      <div className="browser-card-head">
        <Icon name="globe" size={14} />
        <span className="browser-verb">{view.verb}</span>
        <span className="browser-label" title={view.pageTitle ?? view.label}>{view.label}</span>
        {view.origin ? <code className="browser-origin">{view.origin}</code> : null}
        <span className={`browser-badge mode-${view.mode}`}>{view.modeBadge}</span>
        {view.snapshotSummary ? <span className="browser-snap-stat">{view.snapshotSummary}</span> : null}
        {view.state ? <span className={`tool-state${view.failed ? " failed" : ""}`}>{view.state}</span> : null}
      </div>

      {view.fallbackNotice ? (
        <p className="browser-fallback-notice" role="note">{view.fallbackNotice}</p>
      ) : null}

      {view.statusText ? (
        <p className={`browser-status${view.failed ? " failed" : ""}`}>{view.statusText}</p>
      ) : null}

      {view.screenshot && (safeSrc || shotPath) ? (
        <div className={`browser-shot${expandedShot ? " expanded" : ""}`}>
          {safeSrc ? (
            <button
              type="button"
              className="browser-shot-trigger"
              title={shotPath && onOpenShot ? "Open screenshot in a tab" : expandedShot ? "Shrink screenshot preview" : "Expand screenshot preview"}
              aria-label={`Screenshot preview${view.origin ? ` of ${view.origin}` : ""}`}
              onClick={() => {
                if (shotPath && onOpenShot) onOpenShot(shotPath);
                else setExpandedShot((open) => !open);
              }}
            >
              <img
                className="browser-shot-img"
                src={safeSrc}
                alt={`Browser screenshot${view.origin ? ` of ${view.origin}` : ""}`}
              />
            </button>
          ) : null}
          {shotPath ? (
            <div className="browser-shot-meta">
              <code className="browser-shot-path">{shotPath}</code>
              {onOpenShot ? (
                <button type="button" className="link-button" onClick={() => onOpenShot(shotPath)}>
                  Open
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}

      {view.folds.map((fold) => (
        <details key={fold.title} className="browser-fold">
          <summary>{fold.title}</summary>
          <pre className="browser-page-text">{fold.text}</pre>
        </details>
      ))}
    </div>
  );
}

export interface BrowserApprovalCardProps {
  params: Record<string, unknown>;
  airgappedOn: boolean;
  onAnswer: (result: unknown) => void;
}

export function BrowserApprovalCard(props: BrowserApprovalCardProps) {
  const { params, airgappedOn, onAnswer } = props;
  const view = parseBrowserElicitation(params);

  return (
    <div className={`approval browser-approval tone-${view.tone}`} data-default-decision={view.defaultDecision}>
      <div className="browser-approval-head">
        <Icon name="globe" size={16} />
        <strong>{view.heading}</strong>
        <span className={`browser-category tone-${view.tone}`}>{view.category}</span>
        {view.origin ? <code className="browser-origin">{view.origin}</code> : null}
      </div>
      {view.message ? <p className="browser-approval-message">{view.message}</p> : null}
      {view.fieldsText ? <pre className="browser-approval-fields">{view.fieldsText}</pre> : null}
      {airgappedOn ? (
        <p className="warn">Airgapped is on: only local pages in the clean browser can load.</p>
      ) : null}
      <div className="buttons">
        {view.choices.map((choice) => (
          <button
            key={choice.value}
            type="button"
            className={choice.safeDefault ? "browser-safe-default" : undefined}
            data-decision={choice.value}
            data-default-decision={choice.safeDefault ? "true" : undefined}
            title={choice.title}
            onClick={() => onAnswer(browserElicitationReply(view, choice.value))}
          >
            {choice.label}
          </button>
        ))}
      </div>
    </div>
  );
}
