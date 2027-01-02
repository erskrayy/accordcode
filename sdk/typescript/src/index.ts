/**
 * AccordCode TypeScript SDK (zero dependencies, fetch-based).
 * Requires a modern runtime with fetch streams and AbortSignal.any
 * (Node 22.18+ / Node 26, Deno, Bun, modern browsers).
 */

export type RunMode = "plan" | "write" | "auto";
export type PermissionDecision = "allow" | "deny" | "allow_always" | "deny_always";

export interface ClientOptions {
  baseUrl?: string;
  token: string;
  fetch?: typeof fetch;
  timeoutMs?: number;
}

export interface RequestOptions {
  signal?: AbortSignal;
  timeoutMs?: number;
}

export interface ModelEntry {
  id: string;
  context_window?: number | null;
  free?: boolean;
}

export interface ConnectionEntry {
  id: string;
  name: string;
  protocol: string;
  active: boolean;
  default_model?: string | null;
  model_ids: string[];
  models: ModelEntry[];
}

export interface SessionMeta {
  id: string;
  updated_at: number;
  created_at: number;
  cwd: string;
  model: string;
  turns: number;
  first_message: string;
  input_tokens: number | null;
  output_tokens: number | null;
  cached_input_tokens: number | null;
  cost_usd: number | null;
  calculated_cost_usd?: number | null;
  local_input_bytes?: number | null;
  local_output_chars?: number | null;
  usage_complete?: boolean;
  cost_known: boolean;
  has_council: boolean;
  pinned: boolean;
}

export interface SessionMessage {
  turn?: number;
  role: string;
  content: string;
  reasoning?: string | null;
  interrupted?: boolean;
  name?: string;
  is_error?: boolean;
  diff?: string | null;
  duration_ms?: number | null;
  [key: string]: unknown;
}

export interface SessionDetail {
  session: SessionMeta | null;
  id: string;
  cwd: string;
  connection_id: string;
  model: string;
  turn: number;
  messages: SessionMessage[];
  todos: unknown[];
  cost: {
    input_tokens: number | null;
    output_tokens: number | null;
    cached_input_tokens: number | null;
    total_usd: number | null;
    known: boolean;
    calculated_total_usd?: number | null;
    local_input_bytes?: number | null;
    local_output_chars?: number | null;
  };
  context: {
    used_tokens: number | null;
    limit_tokens: number | null;
    estimated: boolean;
    configured_limit_tokens?: number | null;
    local_history_bytes?: number | null;
  };
  running: { prompt_id: string; mode: string; started_at: number } | null;
}

export type AccordEvent = {
  type: string;
  prompt_id?: string;
  session_id?: string;
  text?: string;
  id?: string;
  name?: string;
  description?: string;
  input?: unknown;
  output?: string;
  is_error?: boolean;
  diff?: string | null;
  duration_ms?: number | null;
  request_id?: string;
  tool?: string;
  pattern?: string;
  message?: string;
  kind?: string;
  cancelled?: boolean;
  interrupted?: boolean;
  ok?: boolean;
  metrics?: Record<string, unknown>;
  [key: string]: unknown;
};

export interface StreamEvent {
  id: number;
  event: string;
  data: AccordEvent;
}

export interface PromptStart {
  session_id: string;
  prompt_id: string;
  events_url: string;
  mode: string;
}

export interface StreamOptions extends RequestOptions {
  since?: number;
  reconnect?: boolean;
  maxReconnectAttempts?: number;
  stopOnFinished?: boolean;
  filterPromptId?: string;
}

export class AccordCodeError extends Error {
  status: number;
  kind: string;
  body: unknown;
  constructor(message: string, status: number, kind = "error", body?: unknown) {
    super(message);
    this.name = "AccordCodeError";
    this.status = status;
    this.kind = kind;
    this.body = body;
  }
}

function combineSignals(signals: Array<AbortSignal | undefined>): AbortSignal | undefined {
  const active = signals.filter((signal): signal is AbortSignal => Boolean(signal));
  if (active.length === 0) return undefined;
  if (active.length === 1) return active[0];
  const anyFn = (AbortSignal as unknown as { any?: (signals: AbortSignal[]) => AbortSignal }).any;
  if (typeof anyFn === "function") return anyFn(active);
  const controller = new AbortController();
  for (const signal of active) {
    if (signal.aborted) {
      controller.abort(signal.reason);
      break;
    }
    signal.addEventListener("abort", () => controller.abort(signal.reason), { once: true });
  }
  return controller.signal;
}

export class AccordCodeClient {
  readonly baseUrl: string;
  private readonly token: string;
  private readonly fetchImpl: typeof fetch;
  private readonly timeoutMs: number;

  constructor(options: ClientOptions) {
    if (!options || typeof options.token !== "string" || !options.token.trim()) {
      throw new AccordCodeError("token is required", 0, "invalid_argument");
    }
    this.baseUrl = (options.baseUrl || "http://127.0.0.1:8787").replace(/\/+$/, "");
    this.token = options.token;
    this.fetchImpl = options.fetch || globalThis.fetch.bind(globalThis);
    this.timeoutMs = options.timeoutMs ?? 30_000;
  }

  private url(path: string): string {
    return `${this.baseUrl}/api/v1${path}`;
  }

  private headers(extra?: Record<string, string>): Record<string, string> {
    return {
      Authorization: `Bearer ${this.token}`,
      ...(extra || {}),
    };
  }

  private async request<T>(method: string, path: string, body?: unknown, options: RequestOptions = {}): Promise<T> {
    const timeout = AbortSignal.timeout(options.timeoutMs ?? this.timeoutMs);
    const signal = combineSignals([options.signal, timeout]);
    let response: Response;
    try {
      response = await this.fetchImpl(this.url(path), {
        method,
        headers: this.headers(body === undefined ? undefined : { "Content-Type": "application/json" }),
        body: body === undefined ? undefined : JSON.stringify(body),
        signal,
      });
    } catch (error) {
      if (options.signal?.aborted) throw options.signal.reason ?? error;
      const message = error instanceof Error ? error.message : String(error);
      throw new AccordCodeError(`Request failed: ${message}`, 0, "network_error");
    }
    const text = await response.text();
    let data: any = undefined;
    if (text) {
      try { data = JSON.parse(text); } catch { data = { raw: text }; }
    }
    if (!response.ok) {
      const message = data?.error?.message || `HTTP ${response.status}`;
      const kind = data?.error?.kind || "http_error";
      throw new AccordCodeError(message, response.status, kind, data);
    }
    return data as T;
  }

  health(options?: RequestOptions) {
    return this.request<{ status: string; version: string; api_version: string; uptime_seconds: number }>("GET", "/health", undefined, options);
  }

  version(options?: RequestOptions) {
    return this.request<{ name: string; version: string; contract_version: number; api_version: string }>("GET", "/version", undefined, options);
  }

  models(options?: RequestOptions) {
    return this.request<{ connections: ConnectionEntry[]; active_connection: string | null }>("GET", "/models", undefined, options);
  }

  listSessions(options: RequestOptions & { archived?: boolean } = {}) {
    const query = options.archived ? "?archived=true" : "";
    return this.request<{ sessions: SessionMeta[]; archived: boolean }>("GET", `/sessions${query}`, undefined, options);
  }

  createSession(input: { name?: string; model?: string; connection_id?: string } = {}, options?: RequestOptions) {
    return this.request<{ id: string; session: SessionMeta }>("POST", "/sessions", input, options);
  }

  getSession(id: string, options?: RequestOptions) {
    return this.request<SessionDetail>("GET", `/sessions/${encodeURIComponent(id)}`, undefined, options);
  }

  getMessages(id: string, options?: RequestOptions) {
    return this.request<{ session_id: string; messages: SessionMessage[] }>(
      "GET", `/sessions/${encodeURIComponent(id)}/messages`, undefined, options,
    );
  }

  setModel(id: string, input: { model: string; connection_id?: string }, options?: RequestOptions) {
    return this.request<{ session_id: string; connection_id: string; model: string }>(
      "POST", `/sessions/${encodeURIComponent(id)}/model`, input, options,
    );
  }

  sendPrompt(
    id: string,
    text: string,
    input: { mode?: RunMode; model?: string; connection_id?: string } = {},
    options?: RequestOptions,
  ) {
    return this.request<PromptStart>(
      "POST", `/sessions/${encodeURIComponent(id)}/messages`, { text, ...input }, options,
    );
  }

  sendMessage(id: string, text: string, input: { mode?: RunMode; model?: string; connection_id?: string } = {}, options?: RequestOptions) {
    return this.sendPrompt(id, text, input, options);
  }

  cancel(id: string, options?: RequestOptions) {
    return this.request<{ session_id: string; cancelled: boolean }>(
      "POST", `/sessions/${encodeURIComponent(id)}/cancel`, {}, options,
    );
  }

  tools(id: string, options?: RequestOptions) {
    return this.request<Record<string, unknown>>("GET", `/sessions/${encodeURIComponent(id)}/tools`, undefined, options);
  }

  resolvePermission(sessionId: string, requestId: string, decision: PermissionDecision, options?: RequestOptions) {
    return this.request<{ ok: boolean; request_id: string; decision: string }>(
      "POST",
      `/sessions/${encodeURIComponent(sessionId)}/permissions/${encodeURIComponent(requestId)}`,
      { decision },
      options,
    );
  }

  listTasks(options?: RequestOptions) {
    return this.request<{ tasks: Array<{ id: string; status: string; queued: number }> }>("GET", "/tasks", undefined, options);
  }

  startTask(prompt: string, mode: "plan" | "auto" = "auto", options?: RequestOptions) {
    return this.request<{ id: string; status: string }>("POST", "/tasks", { prompt, mode }, options);
  }

  taskLogs(id: string, options?: RequestOptions) {
    return this.request<{ id: string; status: unknown; log: string }>("GET", `/tasks/${encodeURIComponent(id)}/logs`, undefined, options);
  }

  stopTask(id: string, options?: RequestOptions) {
    return this.request<{ ok: boolean }>("POST", `/tasks/${encodeURIComponent(id)}/stop`, {}, options);
  }

  queueTask(id: string, text: string, options?: RequestOptions) {
    return this.request<{ ok: boolean }>("POST", `/tasks/${encodeURIComponent(id)}/queue`, { text }, options);
  }

  createPairing(options?: RequestOptions) {
    return this.request<{ code: string; expires_at: number; ttl_seconds: number }>("POST", "/devices/pairing", {}, options);
  }

  pairDevice(name: string, code: string, options?: RequestOptions) {
    // Pairing uses the one-time code instead of a bearer token.
    return this.request<{ device_id: string; token: string; status: string }>(
      "POST", "/devices/pair", { name, code }, options,
    );
  }

  deviceStatus(options?: RequestOptions) {
    return this.request<{ device_id?: string; status: string; file_access: boolean; role: string }>("GET", "/devices/me", undefined, options);
  }

  listDevices(options?: RequestOptions) {
    return this.request<{ devices: Array<Record<string, unknown>> }>("GET", "/devices", undefined, options);
  }

  approveDevice(id: string, allowFiles = false, options?: RequestOptions) {
    return this.request<{ id: string; status: string; file_access: boolean }>(
      "POST", `/devices/${encodeURIComponent(id)}/approve`, { allow_files: allowFiles }, options,
    );
  }

  revokeDevice(id: string, options?: RequestOptions) {
    return this.request<{ deleted: string }>("DELETE", `/devices/${encodeURIComponent(id)}`, undefined, options);
  }

  /** Raw SSE event stream with reconnect using the last received event id. */
  async *streamEvents(sessionId: string, options: StreamOptions = {}): AsyncGenerator<StreamEvent, void, void> {
    let lastId = options.since ?? 0;
    let attempts = 0;
    const maxAttempts = options.maxReconnectAttempts ?? 8;
    const reconnect = options.reconnect ?? true;
    while (true) {
      let sawFinished = false;
      try {
        const timeout = AbortSignal.timeout(options.timeoutMs ?? 24 * 60 * 60 * 1000);
        const signal = combineSignals([options.signal, timeout]);
        const response = await this.fetchImpl(
          this.url(`/sessions/${encodeURIComponent(sessionId)}/events?since=${lastId}`),
          {
            headers: this.headers({ Accept: "text/event-stream", "Last-Event-ID": String(lastId) }),
            signal,
          },
        );
        if (!response.ok || !response.body) {
          const text = await response.text();
          let data: any;
          try { data = JSON.parse(text); } catch {}
          const error = new AccordCodeError(
            data?.error?.message || `SSE HTTP ${response.status}`,
            response.status,
            data?.error?.kind || "http_error",
            data,
          );
          if (response.status >= 400 && response.status < 500 && response.status !== 408 && response.status !== 429) {
            throw error;
          }
          throw error;
        }
        attempts = 0;
        const reader = response.body.getReader();
        const decoder = new TextDecoder();
        let buffer = "";
        let eventId = lastId;
        let eventName = "";
        let dataLines: string[] = [];
        const dispatch = (): StreamEvent | null => {
          if (!dataLines.length) return null;
          const raw = dataLines.join("\n");
          dataLines = [];
          let data: AccordEvent;
          try { data = JSON.parse(raw) as AccordEvent; }
          catch { data = { type: eventName || "message", raw } as AccordEvent; }
          const result: StreamEvent = { id: eventId, event: eventName || data.type || "message", data };
          eventName = "";
          return result;
        };
        while (true) {
          const { value, done } = await reader.read();
          if (done) break;
          buffer += decoder.decode(value, { stream: true });
          let index: number;
          while ((index = buffer.indexOf("\n")) !== -1) {
            const line = buffer.slice(0, index).replace(/\r$/, "");
            buffer = buffer.slice(index + 1);
            if (line === "") {
              const event = dispatch();
              if (event) {
                if (event.id > lastId) lastId = event.id;
                if (options.filterPromptId && event.data.prompt_id && event.data.prompt_id !== options.filterPromptId) {
                  continue;
                }
                if (event.data.type === "finished") {
                  sawFinished = true;
                  yield event;
                  if (options.stopOnFinished !== false) {
                    await reader.cancel().catch(() => {});
                    return;
                  }
                  continue;
                }
                yield event;
              }
              continue;
            }
            if (line.startsWith(":")) continue;
            const colon = line.indexOf(":");
            const field = colon === -1 ? line : line.slice(0, colon);
            const val = colon === -1 ? "" : line.slice(colon + 1).replace(/^ /, "");
            if (field === "id") eventId = Number(val) || eventId;
            else if (field === "event") eventName = val;
            else if (field === "data") dataLines.push(val);
          }
        }
      } catch (error) {
        if (options.signal?.aborted) throw options.signal.reason ?? error;
        if (error instanceof AccordCodeError && error.status >= 400 && error.status < 500 && error.status !== 408 && error.status !== 429) {
          throw error;
        }
        if (!reconnect || sawFinished) return;
        attempts += 1;
        if (attempts > maxAttempts) throw error;
        await new Promise((resolve) => setTimeout(resolve, 150 * attempts));
        continue;
      }
      if (sawFinished) return;
      if (!reconnect) return;
      attempts += 1;
      if (attempts > maxAttempts) {
        throw new AccordCodeError("SSE stream closed before finished event", 0, "stream_closed");
      }
      await new Promise((resolve) => setTimeout(resolve, 150 * attempts));
    }
  }

  /** Sends a prompt and streams only its events until finished. */
  async *prompt(id: string, text: string, input: { mode?: RunMode; model?: string; connection_id?: string } = {}, options: StreamOptions = {}): AsyncGenerator<StreamEvent, void, void> {
    const started = await this.sendPrompt(id, text, input, options);
    for await (const event of this.streamEvents(id, { ...options, since: 0, filterPromptId: started.prompt_id })) {
      yield event;
      if (event.data.type === "finished") return;
    }
  }
}

export default AccordCodeClient;
