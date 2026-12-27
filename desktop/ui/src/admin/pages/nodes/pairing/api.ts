import { en } from "../../../english";

type Reply = { status: number; body: unknown };
type Send = (message: { type: string; node: string; id?: string }) => Promise<Reply>;

export interface PendingPairing {
  id: string;
  nodeId: string;
  code: string;
  expires?: number;
}

export type PairingDecision =
  | { status: "approved"; id: string }
  | { status: "stale" | "denied" | "unavailable" };

export interface PairingApi {
  pending(): Promise<PendingPairing[] | null>;
  /** Whether the queue of the last read was full and had turned a node away. */
  overflow?(): boolean;
  approve(id: string): Promise<PairingDecision>;
}

function fields(value: unknown): Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown> : {};
}

const requestId = /^[a-f0-9]{32}$/;
const comparisonCode = /^(?:[A-HJKMNP-Z2-9]{4}-){3}[A-HJKMNP-Z2-9]{4}$/;

/** `primary` names the node that holds the queue; it is read at each call, as the fleet may load later. A request is
 * approved only on the primary whose queue showed it, and a queue that arrives after the primary changed is not shown. */
export function pairingApi(send: Send, primary: () => string): PairingApi {
  const shownBy = new Map<string, string>();
  let lastRead: string | undefined;
  let full = false;
  return {
    overflow: () => full,
    async pending() {
      const node = primary();
      const { status, body } = await send({ type: "admin/v1/pairingRequests", node });
      if (primary() !== node) throw new Error(en.failed);
      lastRead = node;
      full = false;
      if (status === 404 || status === 403) return null;
      const { items, overflow } = fields(body);
      if (status !== 200 || !Array.isArray(items)) throw new Error(en.failed);
      full = overflow === true;
      return items.map(entry => {
        const { id, nodeId, code, expires } = fields(entry);
        if (typeof id !== "string" || !requestId.test(id) || typeof nodeId !== "string" ||
          typeof code !== "string" || !comparisonCode.test(code)) throw new Error(en.failed);
        shownBy.set(id, node);
        return { id, nodeId, code, expires: typeof expires === "number" && Number.isFinite(new Date(expires * 1000).getTime()) ? expires : undefined };
      });
    },
    async approve(id) {
      if (!requestId.test(id)) throw new Error(en.failed);
      const node = primary();
      if ((shownBy.get(id) ?? lastRead) !== node) throw new Error(en.failed);
      const { status, body } = await send({ type: "admin/v1/approvePairing", node, id });
      const result = fields(body);
      if (status === 200 && result.status === "approved" && result.id === id) return { status: "approved", id };
      const error = fields(result.error).code;
      if (status === 404 && error === "approval_refused") return { status: "stale" };
      if (status === 404 && error === "unknown_url") return { status: "unavailable" };
      if (status === 401 || status === 403 || status === 404 || status === 423) return { status: "denied" };
      throw new Error(en.failed);
    },
  };
}
