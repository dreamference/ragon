import { useCallback, useEffect, useRef, useState } from "react";
import { resolveAdminLocale } from "../i18n";
import { checkText as t } from "./english";

export interface CheckState {
  phase: "idle" | "pending" | "failed" | "complete";
  lastSuccess?: number;
}

export type CheckMode = "interactive" | "background";
export type CheckedValue<T> = CheckState & { value?: T };

type CheckUpdate<T> =
  | { kind: "start"; mode: CheckMode }
  | { kind: "accepted"; value: T; at: number }
  | { kind: "failed" };

export function updateCheck<T>(check: CheckedValue<T>, update: CheckUpdate<T>): CheckedValue<T> {
  switch (update.kind) {
    case "start":
      return update.mode === "background" && check.phase !== "idle"
        ? check
        : { ...check, phase: "pending" };
    case "accepted":
      return { phase: "complete", value: update.value, lastSuccess: update.at };
    case "failed":
      return { ...check, phase: "failed" };
  }
}

export function CheckStatus({ check, id, retry, failure, pending, stale = false }: {
  check: CheckState; id: string; retry?: () => void; failure?: string; pending?: string; stale?: boolean;
}) {
  if (check.phase === "idle") return null;
  const last = check.lastSuccess === undefined ? undefined : new Date(check.lastSuccess);
  const label = { pending: pending ?? t.pending, failed: failure ?? t.failed, complete: t.complete }[check.phase];
  const lastLabel = t.lastSuccess(last ? "{time}" : t.never);
  const [beforeTime, afterTime] = last ? lastLabel.split("{time}") : [lastLabel, ""];
  return <div className="admin-check" data-admin-check={id} data-admin-state={check.phase}>
    <p role={check.phase === "failed" ? "alert" : "status"}>{label}</p>
    <p>{beforeTime}{last && <time dateTime={last.toISOString()}>{last.toLocaleString(resolveAdminLocale())}</time>}{afterTime}</p>
    {stale && check.phase === "failed" && last && <p>{t.stale}</p>}
    {check.phase === "failed" && retry && <button type="button" data-admin-control={`retry-${id}`} onClick={() => retry()}>{t.retry}</button>}
  </div>;
}

/** Each attempt updates the last-success time only if its own read completed. Retried or abandoned replies cannot win. */
export function useCheck<T>(initialPhase: CheckState["phase"] = "idle") {
  const [check, setCheck] = useState<CheckedValue<T>>({ phase: initialPhase });
  const revision = useRef(0);
  useEffect(() => () => { revision.current++; }, []);
  const run = useCallback(async (read: () => Promise<T>, mode: CheckMode = "interactive") => {
    const attempt = ++revision.current;
    setCheck(previous => updateCheck(previous, { kind: "start", mode }));
    try {
      const value = await read();
      if (attempt === revision.current) {
        const at = Date.now();
        setCheck(previous => updateCheck(previous, { kind: "accepted", value, at }));
        return value;
      }
    } catch {
      if (attempt === revision.current) setCheck(previous => updateCheck(previous, { kind: "failed" }));
    }
  }, []);
  return { check, run };
}
