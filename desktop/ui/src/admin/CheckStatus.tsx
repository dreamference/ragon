import { useCallback, useEffect, useRef, useState } from "react";
import { resolveAdminLocale } from "../i18n";
import { checkText as t } from "./english";

export interface CheckState {
  phase: "idle" | "pending" | "failed" | "complete";
  lastSuccess?: number;
}

export function CheckStatus({ check, id, retry, failure, pending, stale = false }: {
  check: CheckState; id: string; retry?: () => void; failure?: string; pending?: string; stale?: boolean;
}) {
  if (check.phase === "idle") return null;
  const last = check.lastSuccess === undefined ? undefined : new Date(check.lastSuccess);
  const label = { pending: pending ?? t.pending, failed: failure ?? t.failed, complete: t.complete }[check.phase];
  return <div className="admin-check" data-admin-check={id} data-admin-state={check.phase}>
    <p role={check.phase === "failed" ? "alert" : "status"}>{label}</p>
    <p>{t.lastSuccess} {last ? <time dateTime={last.toISOString()}>{last.toLocaleString(resolveAdminLocale())}</time> : t.never}</p>
    {stale && check.phase !== "complete" && last && <p>{t.stale}</p>}
    {check.phase === "failed" && retry && <button type="button" data-admin-control={`retry-${id}`} onClick={retry}>{t.retry}</button>}
  </div>;
}

/** Each attempt updates the last-success time only if its own read completed. Retried or abandoned replies cannot win. */
export function useCheck<T>(initialPhase: CheckState["phase"] = "idle") {
  const [check, setCheck] = useState<CheckState & { value?: T }>({ phase: initialPhase });
  const revision = useRef(0);
  useEffect(() => () => { revision.current++; }, []);
  const run = useCallback(async (read: () => Promise<T>) => {
    const attempt = ++revision.current;
    setCheck(previous => ({ ...previous, phase: "pending" }));
    try {
      const value = await read();
      if (attempt === revision.current) setCheck({ phase: "complete", value, lastSuccess: Date.now() });
    } catch {
      if (attempt === revision.current) setCheck(previous => ({ ...previous, phase: "failed" }));
    }
  }, []);
  return { check, run };
}
