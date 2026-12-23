// Shared plumbing for the cloud provider clients. Port of
// `crates/openwispr-core/src/providers/mod.rs` (`ClientConfig`) and the
// `SttError` / `CleanupError` types in `crates/openwispr-core/src/error.rs`.
//
// Keys are never logged or put in an error: `ProviderError` messages are
// fixed, user-facing strings, and the clients keep the key in a private field
// so it doesn't show up in `JSON.stringify` or `console.log` output.

import type { CleanupContext, ProviderClientOptions } from "../types";
import { trimUnicode } from "../unicode";

export const DEFAULT_OPENAI_BASE_URL = "https://api.openai.com";
export const DEFAULT_ANTHROPIC_BASE_URL = "https://api.anthropic.com";

/** Default cleanup timeout (spec: `cleanup.timeoutMs` = 4000). */
export const DEFAULT_CLEANUP_TIMEOUT_MS = 4_000;

/** Which port failed. Each one has its own user-facing messages. */
export type ProviderService = "stt" | "cleanup";

/**
 * Why a provider call failed.
 *
 * Status mapping (as in Rust): 401/403 → `unauthorized`, 429 →
 * `rate_limited`. Other 5xx statuses are `server` for STT and `http` for
 * cleanup, and any other status is `http`. `truncated`, `empty_response` and
 * `rejected` only come from cleanup.
 */
export type ProviderErrorKind =
  | "missing_api_key"
  | "unauthorized"
  | "rate_limited"
  | "server"
  | "http"
  | "network"
  | "timeout"
  | "invalid_response"
  | "truncated"
  | "empty_response"
  | "rejected";

/**
 * A typed provider failure. `message` is short and user-facing. It never
 * contains the API key, the transcript or the upstream response body.
 */
export class ProviderError extends Error {
  override readonly name = "ProviderError";
  readonly kind: ProviderErrorKind;
  readonly service: ProviderService;
  /** HTTP status for `unauthorized`, `rate_limited`, `server` and `http`. */
  readonly status: number | undefined;

  constructor(service: ProviderService, kind: ProviderErrorKind, status?: number) {
    super(errorMessage(service, kind, status));
    this.kind = kind;
    this.service = service;
    this.status = status;
  }
}

/** Same strings as the `Display` impls of `SttError` and `CleanupError`. */
function errorMessage(service: ProviderService, kind: ProviderErrorKind, status?: number): string {
  if (service === "stt") {
    switch (kind) {
      case "missing_api_key":
        return "No API key is set for the speech-to-text provider. Add one in Settings → API Keys.";
      case "unauthorized":
        return "The speech-to-text API key was rejected. Check it in Settings → API Keys.";
      case "rate_limited":
        return "The speech-to-text provider is rate limiting requests. Try again in a moment.";
      case "server":
        return `The speech-to-text provider had a server error (HTTP ${status}). Try again later.`;
      case "http":
        return `The speech-to-text request failed (HTTP ${status}).`;
      case "network":
        return "Couldn't reach the speech-to-text provider. Check your internet connection.";
      case "timeout":
        return "The speech-to-text request timed out.";
      default:
        return "The speech-to-text provider returned an unexpected response.";
    }
  }
  switch (kind) {
    case "missing_api_key":
      return "No API key is set for the cleanup provider. Add one in Settings → API Keys.";
    case "unauthorized":
      return "The cleanup API key was rejected. Check it in Settings → API Keys.";
    case "rate_limited":
      return "The cleanup provider is rate limiting requests, so the rules-based text was used.";
    case "server":
    case "http":
      return `The cleanup request failed (HTTP ${status}), so the rules-based text was used.`;
    case "network":
      return "Couldn't reach the cleanup provider, so the rules-based text was used.";
    case "timeout":
      return "Cleanup timed out, so the rules-based text was used.";
    case "truncated":
      return "The cleanup response was cut off, so the rules-based text was used.";
    case "empty_response":
      return "The cleanup provider returned an empty response, so the rules-based text was used.";
    case "rejected":
      return "The cleaned-up text didn't look right, so the rules-based text was used.";
    default:
      return "The cleanup provider returned an unexpected response, so the rules-based text was used.";
  }
}

/** Maps a non-success HTTP status to a typed error. */
export function errorFromStatus(service: ProviderService, status: number): ProviderError {
  if (status === 401 || status === 403) return new ProviderError(service, "unauthorized", status);
  if (status === 429) return new ProviderError(service, "rate_limited", status);
  if (service === "stt" && status >= 500 && status <= 599) {
    return new ProviderError(service, "server", status);
  }
  return new ProviderError(service, "http", status);
}

/** An LLM cleanup client. */
export interface Cleaner {
  clean(text: string, ctx: CleanupContext): Promise<string>;
}

/** Visible ASCII plus space and tab, the bytes `HeaderValue::from_str` accepts. */
const HEADER_VALUE = /^[\t\x20-\x7e]+$/;

/**
 * Connection state shared by every client: `ClientConfig` in Rust. Keep it
 * in a private class field so the key stays out of serialized output.
 */
export class Connection {
  readonly #apiKey: string;
  readonly #fetch: typeof globalThis.fetch | undefined;
  readonly baseUrl: string;
  readonly model: string;
  readonly timeoutMs: number;

  constructor(options: ProviderClientOptions, defaultTimeoutMs: number) {
    this.#apiKey = options.apiKey;
    this.#fetch = options.fetch;
    this.baseUrl = options.baseUrl;
    this.model = options.model;
    this.timeoutMs = options.timeoutMs ?? defaultTimeoutMs;
  }

  /** `{baseUrl}{path}` with exactly one `/` between them. */
  url(path: string): string {
    return `${this.baseUrl.replace(/\/+$/, "")}${path}`;
  }

  /**
   * `prefix + key` for an auth header, or `undefined` if the key is blank or
   * has characters a header can't carry. Checking here means `fetch` never
   * throws a `TypeError` that quotes the key.
   */
  keyHeader(prefix: string): string | undefined {
    const key = trimUnicode(this.#apiKey);
    if (key.length === 0) return undefined;
    const value = `${prefix}${key}`;
    return HEADER_VALUE.test(value) ? value : undefined;
  }

  /**
   * POSTs `body` with a `timeoutMs` deadline and returns the parsed JSON of
   * a 2xx response. The deadline covers reading the body too. Throws
   * `ProviderError` for every failure.
   */
  async postJson(
    service: ProviderService,
    path: string,
    headers: Record<string, string>,
    body: BodyInit,
  ): Promise<unknown> {
    // Called as a plain function: browsers throw "Illegal invocation" when
    // `fetch` runs with a `this` other than `window`. The global is resolved
    // per call so stubbing it in tests works.
    const doFetch = this.#fetch ?? ((input, init) => globalThis.fetch(input, init));
    const signal = AbortSignal.timeout(this.timeoutMs);
    let response: Response;
    try {
      response = await doFetch(this.url(path), { method: "POST", headers, body, signal });
    } catch (err) {
      throw new ProviderError(service, isAbort(err) ? "timeout" : "network");
    }
    if (!response.ok) {
      // Drop the upstream body without reading it into anything.
      void response.body?.cancel().catch(() => undefined);
      throw errorFromStatus(service, response.status);
    }
    try {
      return await response.json();
    } catch (err) {
      throw new ProviderError(service, isAbort(err) ? "timeout" : "invalid_response");
    }
  }
}

/** `AbortSignal.timeout` rejects with `TimeoutError`; some fetches report `AbortError`. */
function isAbort(err: unknown): boolean {
  return (
    typeof err === "object" &&
    err !== null &&
    "name" in err &&
    (err.name === "TimeoutError" || err.name === "AbortError")
  );
}

/** Narrows parsed JSON to a plain object. */
export function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
