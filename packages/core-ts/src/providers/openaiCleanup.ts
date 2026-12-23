// OpenAI LLM cleanup: `POST {base}/v1/chat/completions`. Port of
// `crates/openwispr-core/src/providers/openai_cleanup.rs`.
//
// Request: `Authorization: Bearer`, body `{model, messages: [system, user]}`
// with the shared `CLEANUP_PROMPT` and the cleanup guard's user message.
// Response: `choices[0].message.content`. A `finish_reason` of `"length"` is
// `truncated`, `"content_filter"` is `rejected`, anything else other than
// `"stop"` (including null) is `invalid_response`, and a null or blank
// content is `empty_response`.

import { buildCleanupUserMessage } from "../cleanupGuard";
import { CLEANUP_PROMPT } from "../generated/shared";
import type { CleanupContext, OpenAiCleanupOptions } from "../types";
import { trimUnicode } from "../unicode";
import {
  type Cleaner,
  Connection,
  DEFAULT_CLEANUP_TIMEOUT_MS,
  ProviderError,
  isObject,
} from "./common";

export const CHAT_COMPLETIONS_PATH = "/v1/chat/completions";

/** OpenAI Chat Completions cleanup client. */
export class OpenAiCleaner implements Cleaner {
  readonly #connection: Connection;

  constructor(options: OpenAiCleanupOptions) {
    this.#connection = new Connection(options, DEFAULT_CLEANUP_TIMEOUT_MS);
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
    const auth = connection.keyHeader("Bearer ");
    if (auth === undefined) throw new ProviderError("cleanup", "missing_api_key");

    const request = {
      model: connection.model,
      messages: [
        { role: "system", content: CLEANUP_PROMPT },
        { role: "user", content: buildCleanupUserMessage(text, ctx.vocabulary) },
      ],
    };
    const body = await connection.postJson(
      "cleanup",
      CHAT_COMPLETIONS_PATH,
      { authorization: auth, "content-type": "application/json" },
      JSON.stringify(request),
    );
    return parseChatResponse(body);
  }
}

function parseChatResponse(body: unknown): string {
  if (!isObject(body)) throw new ProviderError("cleanup", "invalid_response");
  const choices = body.choices ?? [];
  if (!Array.isArray(choices)) throw new ProviderError("cleanup", "invalid_response");
  const choice: unknown = choices[0];
  if (!isObject(choice)) throw new ProviderError("cleanup", "invalid_response");

  switch (choice.finish_reason) {
    case "stop":
      break;
    case "length":
      throw new ProviderError("cleanup", "truncated");
    case "content_filter":
      throw new ProviderError("cleanup", "rejected");
    default:
      throw new ProviderError("cleanup", "invalid_response");
  }

  const message = choice.message ?? null;
  if (message !== null && !isObject(message)) {
    throw new ProviderError("cleanup", "invalid_response");
  }
  const content = message?.content ?? "";
  if (typeof content !== "string") throw new ProviderError("cleanup", "invalid_response");
  const cleaned = trimUnicode(content);
  if (cleaned.length === 0) throw new ProviderError("cleanup", "empty_response");
  return cleaned;
}
