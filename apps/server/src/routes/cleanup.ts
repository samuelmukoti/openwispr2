// `POST /api/cleanup`: JSON `{ text, vocabulary }`. Runs the configured LLM
// cleanup provider (core-ts, shared prompt, configured timeout) and returns
// `{ text }`.
//
// - 503 when cleanup is disabled (no usable key / `CLEANUP_PROVIDER=none`).
// - 400 unless `text` is a non-blank string of at most `MAX_CLEANUP_CHARS`
//   characters and `vocabulary` (optional) is an array of strings. `bodyLimit`
//   caps the raw request (413) before it is parsed.
// - Upstream failures are 502 with a fixed message: the upstream body, status
//   and our key never reach the client.
// - The output is NOT passed through the cleanup guard: the web client runs
//   `accept` and falls back to its rules text, as the desktop app does.

import { Hono } from "hono";
import { bodyLimit } from "hono/body-limit";
import {
  AnthropicCleaner,
  DEFAULT_ANTHROPIC_BASE_URL,
  DEFAULT_OPENAI_BASE_URL,
  OpenAiCleaner,
  ProviderError,
  type Cleaner,
  type CleanupRequest,
  type CleanupResponse,
} from "@openwispr/core-ts";
import type { CleanupConfig, ServerConfig } from "../config";

/** Longest transcript accepted, in Unicode code points. */
export const MAX_CLEANUP_CHARS = 20_000;

/**
 * Raw body cap. Generous enough for 20 000 four-byte (or JSON-escaped)
 * characters plus a vocabulary list, small enough to refuse junk unparsed.
 */
export const MAX_CLEANUP_BODY_BYTES = 256 * 1024;

function createCleaner(cleanup: CleanupConfig, fetch: typeof globalThis.fetch): Cleaner {
  const options = {
    apiKey: cleanup.apiKey,
    model: cleanup.model,
    timeoutMs: cleanup.timeoutMs,
    fetch,
  };
  return cleanup.provider === "anthropic"
    ? new AnthropicCleaner({ ...options, baseUrl: DEFAULT_ANTHROPIC_BASE_URL })
    : new OpenAiCleaner({ ...options, baseUrl: DEFAULT_OPENAI_BASE_URL });
}

/** Whether `text` has at most `max` code points (stops counting early). */
function withinChars(text: string, max: number): boolean {
  // Each code point is one or two UTF-16 units.
  if (text.length <= max) return true;
  if (text.length > 2 * max) return false;
  let count = 0;
  for (const _ of text) {
    if (++count > max) return false;
  }
  return true;
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((item) => typeof item === "string");
}

/** The validated request, or an error message for a 400. */
export function parseCleanupRequest(body: unknown): CleanupRequest | string {
  if (typeof body !== "object" || body === null || Array.isArray(body)) {
    return "Expected a JSON object with `text` and `vocabulary`.";
  }
  const { text, vocabulary } = body as Record<string, unknown>;
  if (typeof text !== "string") return "`text` must be a string.";
  if (text.trim().length === 0) return "`text` is empty.";
  if (!withinChars(text, MAX_CLEANUP_CHARS)) {
    return `\`text\` is longer than ${MAX_CLEANUP_CHARS} characters.`;
  }
  if (vocabulary !== undefined && !isStringArray(vocabulary)) {
    return "`vocabulary` must be an array of strings.";
  }
  return { text, vocabulary: vocabulary ?? [] };
}

export interface CleanupRouteDeps {
  config: ServerConfig;
  fetch: typeof globalThis.fetch;
}

export function cleanupRoute({ config, fetch }: CleanupRouteDeps): Hono {
  const route = new Hono();
  const cleaner = config.cleanup === null ? null : createCleaner(config.cleanup, fetch);
  const unavailable = { error: "Cleanup is not configured on this server." };

  route.post(
    "/",
    bodyLimit({
      maxSize: MAX_CLEANUP_BODY_BYTES,
      onError: (c) => c.json({ error: "The request body is too large." }, 413),
    }),
    async (c) => {
      if (cleaner === null) return c.json(unavailable, 503);

      let body: unknown;
      try {
        body = await c.req.json();
      } catch {
        return c.json({ error: "Expected a JSON body." }, 400);
      }
      const request = parseCleanupRequest(body);
      if (typeof request === "string") return c.json({ error: request }, 400);

      let text: string;
      try {
        text = await cleaner.clean(request.text, { vocabulary: request.vocabulary });
      } catch (err) {
        if (err instanceof ProviderError) {
          // Config rejects blank keys, so this is unreachable in practice.
          if (err.kind === "missing_api_key") return c.json(unavailable, 503);
          return c.json({ error: "The cleanup service failed. Try again later." }, 502);
        }
        throw err;
      }
      const response: CleanupResponse = { text };
      return c.json(response);
    },
  );
  return route;
}
