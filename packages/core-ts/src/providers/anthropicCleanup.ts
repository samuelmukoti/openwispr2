// Anthropic LLM cleanup: `POST {base}/v1/messages`. Port of
// `crates/openwispr-core/src/providers/anthropic_cleanup.rs`.
//
// Request: headers `x-api-key`, `anthropic-version` and `content-type:
// application/json`. The body is `{model, max_tokens, system, messages:
// [user]}`, with the shared `CLEANUP_PROMPT` and the cleanup guard's user
// message. Response: the `text` of every `content[]` block with
// `type == "text"`, concatenated and trimmed. `stop_reason == "max_tokens"`
// is `truncated` and `"refusal"` is `rejected`.

import { buildCleanupUserMessage, maxTokens } from "../cleanupGuard";
import { CLEANUP_PROMPT } from "../generated/shared";
import type { AnthropicCleanupOptions, CleanupContext } from "../types";
import { trimUnicode } from "../unicode";
import {
  type Cleaner,
  Connection,
  DEFAULT_CLEANUP_TIMEOUT_MS,
  ProviderError,
  isObject,
} from "./common";

export const MESSAGES_PATH = "/v1/messages";

/** Default `anthropic-version` header, the same value as the Rust client. */
export const DEFAULT_ANTHROPIC_VERSION = "2026-10-21";

/** Anthropic Messages API cleanup client. */
export class AnthropicCleaner implements Cleaner {
  readonly #connection: Connection;
  readonly apiVersion: string;

  constructor(options: AnthropicCleanupOptions) {
    this.#connection = new Connection(options, DEFAULT_CLEANUP_TIMEOUT_MS);
    this.apiVersion = options.anthropicVersion ?? DEFAULT_ANTHROPIC_VERSION;
  }

  get model(): string {
    return this.#connection.model;
  }

  /**
   * Cleans `text`. Throws `ProviderError` with service `"cleanup"`; with no
   * usable key, nothing is sent. The output is not passed through the guard,
   * so callers should check it with `accept`.
   */
  async clean(text: string, ctx: CleanupContext): Promise<string> {
    const connection = this.#connection;
    const key = connection.keyHeader("");
    if (key === undefined) throw new ProviderError("cleanup", "missing_api_key");

    const request = {
      model: connection.model,
      max_tokens: maxTokens(text),
      system: CLEANUP_PROMPT,
      messages: [{ role: "user", content: buildCleanupUserMessage(text, ctx.vocabulary) }],
    };
    const body = await connection.postJson(
      "cleanup",
      MESSAGES_PATH,
      {
        "x-api-key": key,
        "anthropic-version": this.apiVersion,
        "content-type": "application/json",
      },
      JSON.stringify(request),
    );
    return parseMessagesResponse(body);
  }
}

function parseMessagesResponse(body: unknown): string {
  if (!isObject(body)) throw new ProviderError("cleanup", "invalid_response");
  const content = body.content ?? [];
  const stopReason = body.stop_reason ?? null;
  if (!Array.isArray(content) || (stopReason !== null && typeof stopReason !== "string")) {
    throw new ProviderError("cleanup", "invalid_response");
  }
  if (stopReason === "max_tokens") throw new ProviderError("cleanup", "truncated");
  if (stopReason === "refusal") throw new ProviderError("cleanup", "rejected");

  let cleaned = "";
  for (const block of content) {
    if (!isObject(block) || typeof block.type !== "string") {
      throw new ProviderError("cleanup", "invalid_response");
    }
    if (block.type === "text" && typeof block.text === "string") cleaned += block.text;
  }
  cleaned = trimUnicode(cleaned);
  if (cleaned.length === 0) throw new ProviderError("cleanup", "empty_response");
  return cleaned;
}
