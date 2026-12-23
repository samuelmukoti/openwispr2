// Types shared by the web app and server. Field names match the settings
// schema in the spec and `crates/openwispr-core/src/settings.rs`.

/** Hotkey activation mode (desktop). */
export type ActivationMode = "hold" | "toggle";

/** Which speech-to-text engine to use. */
export type SttEngine = "local" | "cloud";

/**
 * How the transcript is cleaned up before insertion.
 * - `raw`: the transcript as returned by STT (artifacts and dictionary only).
 * - `rules`: offline filler removal, spacing and capitalization.
 * - `llm`: rules, then an LLM pass with timeout and fallback to the rules output.
 */
export type CleanupMode = "raw" | "rules" | "llm";

/** LLM provider for `llm` cleanup mode. */
export type CleanupProvider = "anthropic" | "openai";

/** Insertion method (desktop only). */
export type InsertionMethod = "paste";

/** A dictionary rule: whole-phrase, case-insensitive; `to` is inserted verbatim. */
export interface Replacement {
  from: string;
  to: string;
}

export interface SttSettings {
  engine: SttEngine;
  /** Model ID from `shared/models.json`. */
  localModel: string;
  /** `"en"`, `"auto"` or an ISO-639-1 code. */
  language: string;
  cloudModel: string;
}

export interface CleanupSettings {
  mode: CleanupMode;
  provider: CleanupProvider;
  /** Each provider has its own model field, so switching providers never mixes model IDs. */
  anthropicModel: string;
  openaiModel: string;
  timeoutMs: number;
}

export interface DictionarySettings {
  /** Preferred spellings passed to STT and cleanup. */
  vocabulary: string[];
  replacements: Replacement[];
}

/** Desktop only; other platforms keep but ignore it. */
export interface InsertionSettings {
  method: InsertionMethod;
  restoreClipboard: boolean;
  restoreDelayMs: number;
  appendTrailingSpace: boolean;
}

export interface HistorySettings {
  enabled: boolean;
  maxEntries: number;
}

/** Root settings document. */
export interface Settings {
  version: number;
  /** Desktop only. */
  hotkey: string;
  activationMode: ActivationMode;
  /** Microphone name; `null` means the system default. Desktop only. */
  inputDevice: string | null;
  maxRecordingSeconds: number;
  stt: SttSettings;
  cleanup: CleanupSettings;
  dictionary: DictionarySettings;
  insertion: InsertionSettings;
  history: HistorySettings;
}

/** Options toggling post-processing steps 3 (fillers) and 5 (dictionary). */
export interface PostProcessOptions {
  removeFillers: boolean;
  replacements: readonly Replacement[];
}

/** Per-request STT options. */
export interface TranscribeOptions {
  /** ISO-639-1 language code. `undefined` means auto-detect (setting `"auto"`). */
  language?: string;
  /** Initial prompt built from the dictionary vocabulary; omitted when empty. */
  prompt?: string;
}

/** Context passed to the LLM cleaner. */
export interface CleanupContext {
  /** Preferred spellings, sent in `<vocabulary>` tags; omitted when empty. */
  vocabulary: readonly string[];
}

/**
 * Connection options shared by every provider client. Keys are supplied at
 * call time and never logged.
 */
export interface ProviderClientOptions {
  apiKey: string;
  /** Scheme and host, e.g. `https://api.openai.com`. A trailing `/` is ignored. */
  baseUrl: string;
  /** Injected so tests can record requests. Defaults to `globalThis.fetch` when omitted. */
  fetch?: typeof globalThis.fetch;
  model: string;
  /** Request timeout; each client has its own default. */
  timeoutMs?: number;
}

export type OpenAiSttOptions = ProviderClientOptions;

export interface AnthropicCleanupOptions extends ProviderClientOptions {
  /** `anthropic-version` header value. */
  anthropicVersion?: string;
}

export type OpenAiCleanupOptions = ProviderClientOptions;

/** `POST /api/transcribe` response. */
export interface TranscribeResponse {
  text: string;
}

/** `POST /api/cleanup` request body. */
export interface CleanupRequest {
  text: string;
  vocabulary: string[];
}

/** `POST /api/cleanup` response. */
export interface CleanupResponse {
  text: string;
}
