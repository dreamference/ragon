import { needsStepUp, type AdminTransport, type Request } from "../../transport";

interface IndexEntry { name: string; sizeBytes: number }
export interface IndexStatus { indexes: IndexEntry[]; memoryMb: number; paused: boolean }

export const minMemoryMb = 256;
export const maxMemoryMb = 65536;

export function validBudget(memory: number): boolean {
  return Number.isInteger(memory) && memory >= minMemoryMb && memory <= maxMemoryMb;
}

export type IndexChange = "index.pause" | "index.resume" | "index";

export function indexRequest(node: string, change: IndexChange | number): Request {
  if (typeof change === "number") {
    if (!validBudget(change)) throw new RangeError();
    return { node, action: "index.budget", inputs: { memory: change } };
  }
  return { node, action: change, inputs: change === "index" ? { force: true } : {} };
}

export async function readIndexes(transport: AdminTransport, node: string): Promise<IndexStatus> {
  const answer = await transport.run({ node, action: "index.status", inputs: {} });
  const result = answer as { ok?: boolean; fields?: Partial<IndexStatus> };
  const fields = result.fields;
  if (needsStepUp(answer) || result.ok === false || !fields ||
      typeof fields.paused !== "boolean" || typeof fields.memoryMb !== "number" ||
      !validBudget(fields.memoryMb) || !Array.isArray(fields.indexes) ||
      !fields.indexes.every(entry => entry && typeof entry.name === "string" &&
        Number.isSafeInteger(entry.sizeBytes) && entry.sizeBytes >= 0)) throw new Error();
  return { indexes: fields.indexes, memoryMb: fields.memoryMb, paused: fields.paused };
}

export async function runIndexChange(transport: AdminTransport, node: string, change: IndexChange | number) {
  const answer = await transport.run(indexRequest(node, change));
  if (needsStepUp(answer) || (answer as { ok?: boolean }).ok === false ||
      (change === "index" && !answer.job)) throw new Error();
  return answer;
}
