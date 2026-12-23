// OpenAI cloud speech-to-text: `POST {base}/v1/audio/transcriptions`. Port of
// `crates/openwispr-core/src/providers/openai_stt.rs`.
//
// Unlike the Rust client, which always encodes a WAV, this one uploads the
// caller's Blob as it is. The web app records webm/mp4/ogg and the server
// forwards the browser's upload, so the filename is passed in: OpenAI
// identifies the format from the extension or the content type.
//
// Multipart fields: `file`, `model`, plus `language` (omitted for
// auto-detect) and `prompt` (omitted when the vocabulary is empty).

import type { OpenAiSttOptions, TranscribeOptions } from "../types";
import { trimUnicode } from "../unicode";
import { Connection, ProviderError, isObject } from "./common";

export const TRANSCRIPTIONS_PATH = "/v1/audio/transcriptions";

const BASE_TIMEOUT_MS = 15_000;

/**
 * Request timeout for a clip of `durationMs`: 15 s plus 1 s per started 10 s
 * of audio.
 */
export function sttRequestTimeoutMs(durationMs: number): number {
  return BASE_TIMEOUT_MS + 1_000 * Math.ceil(Math.max(0, durationMs) / 10_000);
}

/**
 * Default STT timeout. A Blob's duration isn't known without decoding it, so
 * this is the budget for the longest recording (300 s, as in
 * `maxRecordingSeconds`): 45 s.
 */
export const DEFAULT_STT_TIMEOUT_MS = sttRequestTimeoutMs(300_000);

/**
 * `undefined` for `"auto"` or a blank language, otherwise the trimmed code.
 * Port of `language_code` in `providers/mod.rs`.
 */
export function languageCode(language: string | undefined): string | undefined {
  if (language === undefined) return undefined;
  const code = trimUnicode(language);
  return code.length === 0 || code.toLowerCase() === "auto" ? undefined : code;
}

/** OpenAI transcription client. */
export class OpenAiTranscriber {
  readonly #connection: Connection;

  constructor(options: OpenAiSttOptions) {
    this.#connection = new Connection(options, DEFAULT_STT_TIMEOUT_MS);
  }

  get model(): string {
    return this.#connection.model;
  }

  /**
   * Transcribes `audio`, uploaded as `filename` (e.g. `audio.webm`). The
   * part's content type is `audio.type`. Throws `ProviderError` with
   * service `"stt"`; with no usable key, nothing is sent.
   */
  async transcribe(
    audio: Blob,
    filename: string,
    options: TranscribeOptions = {},
  ): Promise<string> {
    const connection = this.#connection;
    const auth = connection.keyHeader("Bearer ");
    if (auth === undefined) throw new ProviderError("stt", "missing_api_key");

    const form = new FormData();
    form.append("file", audio, filename);
    form.append("model", connection.model);
    const language = languageCode(options.language);
    if (language !== undefined) form.append("language", language);
    const prompt = options.prompt;
    if (prompt !== undefined && trimUnicode(prompt).length > 0) form.append("prompt", prompt);

    // No content-type header: fetch sets multipart/form-data with the boundary.
    const body = await connection.postJson(
      "stt",
      TRANSCRIPTIONS_PATH,
      { authorization: auth },
      form,
    );
    if (!isObject(body) || typeof body.text !== "string") {
      throw new ProviderError("stt", "invalid_response");
    }
    return body.text;
  }
}
