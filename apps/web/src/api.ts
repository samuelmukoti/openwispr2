// Client for the `apps/server` proxy: `POST /api/transcribe` and
// `POST /api/cleanup`.
//
// - Both send `Authorization: Bearer <token>`, with the token read from
//   sessionStorage. Without a token, `NeedsToken` is thrown before any request;
//   a 401 throws `NeedsToken` too, so the caller can ask for a new one.
// - The server's error bodies are `{ error }` with fixed, user-safe messages.
//   They are shown as they are; anything else gets a generic message.

import {
  DEFAULT_CLEANUP_TIMEOUT_MS,
  DEFAULT_STT_TIMEOUT_MS,
  type CleanupRequest,
  type CleanupResponse,
  type TranscribeResponse,
} from "@openwispr/core-ts";
import type { AudioExtension } from "./recorder";
import { getAccessToken } from "./storage";

/** Slack on top of the server's own upstream timeout, for upload and network. */
const CLIENT_TIMEOUT_SLACK_MS = 5_000;

export const TRANSCRIBE_TIMEOUT_MS = DEFAULT_STT_TIMEOUT_MS + CLIENT_TIMEOUT_SLACK_MS;
export const CLEANUP_TIMEOUT_MS = DEFAULT_CLEANUP_TIMEOUT_MS + CLIENT_TIMEOUT_SLACK_MS;

/** No access token is stored (`missing`), or the server refused it (`rejected`). */
export class NeedsToken extends Error {
  readonly reason: "missing" | "rejected";

  constructor(reason: "missing" | "rejected") {
    super(
      reason === "missing"
        ? "Enter the server access token to start dictating."
        : "The server rejected the access token. Enter it again.",
    );
    this.name = "NeedsToken";
    this.reason = reason;
  }
}

/** A failed request. `status` is 0 for network errors and timeouts. */
export class ApiError extends Error {
  readonly status: number;

  constructor(status: number, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "ApiError";
    this.status = status;
  }
}

/** Injectable dependencies; the defaults are the browser's. */
export interface ApiDeps {
  fetch?: typeof globalThis.fetch;
  /** Returns the access token, or `null` when none is set. */
  getToken?: () => string | null;
  /** Prefix for `/api/...`; empty for same-origin. */
  baseUrl?: string;
  timeoutMs?: number;
}

export interface TranscribeParams {
  /** ISO-639-1 code; omitted for auto-detect. */
  language?: string;
  /** Vocabulary prompt; omitted when empty. */
  prompt?: string;
}

/** Uploads a recording and returns the raw transcript. */
export async function transcribe(
  blob: Blob,
  ext: AudioExtension,
  { language, prompt }: TranscribeParams = {},
  deps: ApiDeps = {},
): Promise<string> {
  const token = requireToken(deps);
  const form = new FormData();
  form.append("file", blob, `audio.${ext}`);
  if (language) form.append("language", language);
  if (prompt) form.append("prompt", prompt);
  const body = await post("/api/transcribe", token, form, deps, TRANSCRIBE_TIMEOUT_MS);
  return textOf<TranscribeResponse>(body);
}

/** Sends rules-processed text to the server's LLM cleanup and returns its output, unguarded. */
export async function cleanup(text: string, vocabulary: readonly string[], deps: ApiDeps = {}): Promise<string> {
  const token = requireToken(deps);
  const request: CleanupRequest = { text, vocabulary: [...vocabulary] };
  const body = await post("/api/cleanup", token, JSON.stringify(request), deps, CLEANUP_TIMEOUT_MS, {
    "Content-Type": "application/json",
  });
  return textOf<CleanupResponse>(body);
}

function requireToken(deps: ApiDeps): string {
  const token = (deps.getToken ?? getAccessToken)();
  if (!token) throw new NeedsToken("missing");
  return token;
}

async function post(
  path: string,
  token: string,
  body: BodyInit,
  deps: ApiDeps,
  defaultTimeoutMs: number,
  headers: Record<string, string> = {},
): Promise<unknown> {
  const doFetch = deps.fetch ?? globalThis.fetch.bind(globalThis);
  let response: Response;
  try {
    response = await doFetch(`${deps.baseUrl ?? ""}${path}`, {
      method: "POST",
      headers: { ...headers, Authorization: `Bearer ${token}` },
      body,
      signal: AbortSignal.timeout(deps.timeoutMs ?? defaultTimeoutMs),
    });
  } catch (err) {
    const timedOut = err instanceof DOMException && err.name === "TimeoutError";
    throw new ApiError(
      0,
      timedOut
        ? "The server took too long to respond. Try again."
        : "Could not reach the server. Check your connection and try again.",
      { cause: err },
    );
  }

  const json = await response.json().catch(() => undefined);
  if (response.status === 401) throw new NeedsToken("rejected");
  if (!response.ok) {
    throw new ApiError(response.status, errorMessage(json) ?? fallbackMessage(response.status));
  }
  return json;
}

function errorMessage(json: unknown): string | undefined {
  if (typeof json !== "object" || json === null) return undefined;
  const error = (json as Record<string, unknown>).error;
  return typeof error === "string" && error.trim() !== "" ? error : undefined;
}

function fallbackMessage(status: number): string {
  if (status === 429) return "Too many requests. Wait a minute and try again.";
  return `The server returned an error (${status}). Try again later.`;
}

function textOf<T extends { text: string }>(json: unknown): string {
  const text = typeof json === "object" && json !== null ? (json as Partial<T>).text : undefined;
  if (typeof text !== "string") throw new ApiError(0, "The server sent an unexpected response.");
  return text;
}
