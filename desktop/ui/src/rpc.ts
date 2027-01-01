// The Work window's JSON-RPC client for `ragon app-server` (specs/DREAMFERENCE_RAGON_DESKTOP.md
// §4.3). Codex's app-server speaks JSON-RPC without the `"jsonrpc"` field, one object per line;
// the bridge in src-tauri/src/bridge.rs carries the lines, and this matches answers to requests.
// Types come from src/protocol, generated from the pinned Codex (dreamference/chat/
// desktop_protocol_types.py), so a protocol change is a compile error here.

import type { Seen } from "./approval-scope";
import type { ClientRequest } from "./protocol/ClientRequest";
import type { InitializeResponse } from "./protocol/InitializeResponse";
import type { RequestId } from "./protocol/RequestId";
import type { ServerNotification } from "./protocol/ServerNotification";
import type { ServerRequest } from "./protocol/ServerRequest";
import type { ConfigReadResponse } from "./protocol/v2/ConfigReadResponse";
import type { FsReadDirectoryResponse } from "./protocol/v2/FsReadDirectoryResponse";
import type { FsReadFileResponse } from "./protocol/v2/FsReadFileResponse";
import type { GetAccountResponse } from "./protocol/v2/GetAccountResponse";
import type { PermissionProfileListResponse } from "./protocol/v2/PermissionProfileListResponse";
import type { ThreadCompactStartResponse } from "./protocol/v2/ThreadCompactStartResponse";
import type { ThreadListResponse } from "./protocol/v2/ThreadListResponse";
import type { ThreadTurnsListResponse } from "./protocol/v2/ThreadTurnsListResponse";
import type { ThreadReadResponse } from "./protocol/v2/ThreadReadResponse";
import type { ThreadResumeResponse } from "./protocol/v2/ThreadResumeResponse";
import type { ThreadSearchResponse } from "./protocol/v2/ThreadSearchResponse";
import type { ThreadRevertResponse } from "./protocol/v2/ThreadRevertResponse";
import type { ThreadStartResponse } from "./protocol/v2/ThreadStartResponse";
import type { TurnInterruptResponse } from "./protocol/v2/TurnInterruptResponse";
import type { TurnStartResponse } from "./protocol/v2/TurnStartResponse";
import type { TurnSteerResponse } from "./protocol/v2/TurnSteerResponse";

/** Ragon's app-server extension. Text is a cumulative snapshot of one hook run. */
export interface AdvisorProgress {
  threadId: string;
  turnId: string;
  runId: string;
  text: string;
}

export type Method = ClientRequest["method"];
export type ParamsOf<M extends Method> = Extract<ClientRequest, { method: M }>["params"];

/** The answers this window reads; anything else comes back as `unknown`. */
interface Responses {
  "initialize": InitializeResponse;
  "account/read": GetAccountResponse;
  "config/read": ConfigReadResponse;
  "permissionProfile/list": PermissionProfileListResponse;
  "thread/start": ThreadStartResponse;
  "thread/resume": ThreadResumeResponse;
  "thread/read": ThreadReadResponse;
  "thread/list": ThreadListResponse;
  "thread/turns/list": ThreadTurnsListResponse;
  "thread/search": ThreadSearchResponse;
  "thread/compact/start": ThreadCompactStartResponse;
  "thread/revert": ThreadRevertResponse;
  "turn/start": TurnStartResponse;
  "turn/steer": TurnSteerResponse;
  "turn/interrupt": TurnInterruptResponse;
  "fs/readDirectory": FsReadDirectoryResponse;
  "fs/readFile": FsReadFileResponse;
}
export type ResponseOf<M extends Method> = M extends keyof Responses ? Responses[M] : unknown;

/** How messages reach the server: the bridge in the app, a scripted stand-in in tests. */
export interface Transport {
  /** `waitedMs`: for a turn, how long ago the page asked for it (a thread may have to load first). */
  send(message: object, waitedMs?: number): Promise<void>;
}

/** An error the server answered with. */
export class RpcError extends Error {
  readonly code: number;
  constructor(code: number, message: string) {
    super(message);
    this.code = code;
  }
}

/** Whether `error` is the server's answer that it has no such chat, neither saved nor open. Any other failure says nothing of it. */
export const chatUnknown = (error: unknown, threadId: string): boolean =>
  error instanceof RpcError && error.code === -32600 && /^thread not loaded: (.*)$/.exec(error.message)?.[1] === threadId;

/** Whether the main process refused a request because the chat's composer is in another window (its windows.ts and main.ts). */
export const composerElsewhere = (error: unknown): boolean =>
  error instanceof Error && /composer of this thread is in another window/.test(error.message);

interface Waiting {
  resolve: (value: unknown) => void;
  reject: (error: Error) => void;
}

const key = (id: RequestId): string => JSON.stringify(id);

export class RpcClient {
  private nextId = 1;
  private readonly waiting = new Map<string, Waiting>();
  onNotification: (notification: ServerNotification) => void = () => {};
  onAdvisorProgress: (progress: AdvisorProgress) => void = () => {};
  /** Every message, before anything else hears of it. */
  onMessage: (message: object) => void = () => {};
  onServerRequest: (request: ServerRequest) => void = () => {};
  private readonly transport: Transport;

  constructor(transport: Transport) {
    this.transport = transport;
  }

  /** Runs before each request, which waits for it when it returns a promise (App.tsx: a thread loaded first, loader.ts). */
  beforeRequest: (method: string, params: unknown) => Promise<void> | undefined = () => undefined;

  /** Asked of every request as it leaves, whoever makes it: throws for one that may not go now (App.tsx: the account gate). */
  mayLeave: (method: string) => void = () => {};

  /** Sends a request and resolves with the server's answer. */
  request<M extends Method>(method: M, params: ParamsOf<M>): Promise<ResponseOf<M>> {
    const at = performance.now();
    const before = this.beforeRequest(method, params);
    const sent = before ? before.then(() => this.send(method, params, at)) : this.send(method, params, at);
    return sent.then((result) => {
      this.afterResponse(method, result);
      return result;
    });
  }

  /** Sees each answer before the caller does (App.tsx: the threads a start, fork or resume loaded, loader.ts). */
  afterResponse: (method: string, result: unknown) => void = () => {};

  /**
   * Stops the turn before closing unified exec sessions, which can outlive it. `refused` runs when the turn
   * itself was not stopped, not when only the closing failed.
   */
  async interruptTurn(
    threadId: string, turnId: string, refused: () => void = () => {}, afterInterrupt?: () => Promise<unknown>,
  ): Promise<void> {
    await this.request("turn/interrupt", { threadId, turnId }).catch((error: unknown) => {
      refused();
      throw error;
    });
    await Promise.all([this.request("thread/backgroundTerminals/clean", { threadId }), afterInterrupt?.()]);
  }

  private async send<M extends Method>(method: M, params: ParamsOf<M>, at: number): Promise<ResponseOf<M>> {
    this.mayLeave(method);
    const id = this.nextId++;
    return new Promise<ResponseOf<M>>((resolve, reject) => {
      this.waiting.set(key(id), { resolve: resolve as (value: unknown) => void, reject });
      const message = { id, method, params };
      (method === "turn/start" ? this.transport.send(message, performance.now() - at) : this.transport.send(message)).catch((error: unknown) => {
        this.waiting.delete(key(id));
        reject(error instanceof Error ? error : new Error(String(error)));
      });
    });
  }

  /** The one notification a client sends: after `initialize` succeeds. */
  initialized(): Promise<void> {
    return this.transport.send({ method: "initialized" });
  }

  /** Answers a server request (an approval, a question). `seen`: what the card of an approval showed; it is checked and taken off before the server gets the answer. */
  respond(id: RequestId, result: unknown, seen?: Seen | null): Promise<void> {
    return this.transport.send({ id, result, ...(seen ? { seen } : {}) });
  }

  /** Refuses a server request this window does not handle. */
  respondError(id: RequestId, code: number, message: string): Promise<void> {
    return this.transport.send({ id, error: { code, message } });
  }

  /** Takes one message the server wrote. */
  receive(message: unknown): void {
    if (typeof message !== "object" || message === null) return;
    this.onMessage(message);
    const m = message as Record<string, unknown>;
    if (typeof m.method === "string" && "id" in m) {
      this.onServerRequest(message as ServerRequest);
    } else if (m.method === "advisor/progress") {
      const progress = m.params as Partial<AdvisorProgress> | null | undefined;
      if (typeof progress?.threadId === "string" && typeof progress.turnId === "string" &&
          typeof progress.runId === "string" && typeof progress.text === "string") {
        this.onAdvisorProgress(progress as AdvisorProgress);
      }
    } else if (typeof m.method === "string") {
      this.onNotification(message as ServerNotification);
    } else if ("id" in m) {
      const waiting = this.waiting.get(key(m.id as RequestId));
      if (!waiting) return;
      this.waiting.delete(key(m.id as RequestId));
      if ("error" in m && m.error) {
        const error = m.error as { code?: number; message?: string };
        waiting.reject(new RpcError(error.code ?? -1, error.message ?? "the server refused the request"));
      } else {
        waiting.resolve(m.result);
      }
    }
  }

  /** The server went away: every request still waiting fails with `reason`. */
  fail(reason: string): void {
    for (const waiting of this.waiting.values()) waiting.reject(new Error(reason));
    this.waiting.clear();
  }

  /** How many requests are still waiting for an answer. */
  get waitingCount(): number {
    return this.waiting.size;
  }
}
