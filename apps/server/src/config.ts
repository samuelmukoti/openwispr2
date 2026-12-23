// Startup configuration for the proxy, read from the environment once.
//
// `loadConfig` fails fast with a `ConfigError` when the server can't do its
// job: no access token, no OpenAI key (transcription is the web app's only
// STT path), or an explicit `CLEANUP_PROVIDER=anthropic` without an
// Anthropic key. Error messages name the variable but never echo a secret.
//
// A blank value counts as unset, so an `.env` copied from `.env.example`
// with empty optional entries gets the defaults.

import { DEFAULT_CLEANUP_TIMEOUT_MS, type CleanupProvider } from "@openwispr/core-ts";

/** Defaults from `crates/openwispr-core/src/settings.rs` (the settings schema). */
export const DEFAULT_STT_MODEL = "gpt-4o-mini-transcribe";
export const DEFAULT_CLEANUP_MODELS: Readonly<Record<CleanupProvider, string>> = {
  anthropic: "claude-haiku-5-5",
  openai: "gpt-6-luna",
};

export const DEFAULT_PORT = 8787;
/** 25 MiB, OpenAI's upload limit for `/v1/audio/transcriptions`. */
export const DEFAULT_MAX_AUDIO_BYTES = 26_214_400;
export const DEFAULT_RATE_LIMIT_PER_MIN = 30;
export const DEFAULT_ALLOWED_ORIGINS: readonly string[] = ["http://localhost:5173"];

/** The resolved cleanup provider and the key it uses. */
export interface CleanupConfig {
  provider: CleanupProvider;
  apiKey: string;
  model: string;
  timeoutMs: number;
}

/**
 * Holds secrets: don't log or serialize it. Log individual non-secret
 * fields instead.
 */
export interface ServerConfig {
  port: number;
  /** Bearer token web clients must send on every `/api/*` route but health. */
  accessToken: string;
  openaiApiKey: string;
  sttModel: string;
  /** `null` when cleanup is disabled: `/api/cleanup` answers 503. */
  cleanup: CleanupConfig | null;
  maxAudioBytes: number;
  rateLimitPerMin: number;
  /** Exact origins for CORS, normalized (no trailing `/`). */
  allowedOrigins: readonly string[];
  /** Key the rate limit by `X-Forwarded-For` (only behind a trusted proxy). */
  trustProxy: boolean;
}

/** Invalid or missing configuration. The message is safe to print. */
export class ConfigError extends Error {
  override readonly name = "ConfigError";
}

export type Env = Readonly<Record<string, string | undefined>>;

/** Whether `/api/cleanup` can run (reported by `/api/health`). */
export function cleanupAvailable(config: ServerConfig): boolean {
  return config.cleanup !== null;
}

/** Builds the config from `env` (usually `process.env`). Throws `ConfigError`. */
export function loadConfig(env: Env): ServerConfig {
  const accessToken = requiredSecret(env, "OPENWISPR_ACCESS_TOKEN");
  const openaiApiKey = requiredSecret(env, "OPENAI_API_KEY");
  const anthropicApiKey = optionalSecret(env, "ANTHROPIC_API_KEY");

  return {
    port: integer(env, "PORT", DEFAULT_PORT, 1, 65_535),
    accessToken,
    openaiApiKey,
    sttModel: value(env, "OPENAI_STT_MODEL") ?? DEFAULT_STT_MODEL,
    cleanup: resolveCleanup(env, openaiApiKey, anthropicApiKey),
    maxAudioBytes: integer(env, "MAX_AUDIO_BYTES", DEFAULT_MAX_AUDIO_BYTES, 1),
    rateLimitPerMin: integer(env, "RATE_LIMIT_PER_MIN", DEFAULT_RATE_LIMIT_PER_MIN, 1),
    allowedOrigins: origins(env),
    trustProxy: flag(env, "TRUST_PROXY"),
  };
}

/**
 * `CLEANUP_PROVIDER` if set, else `anthropic` when `ANTHROPIC_API_KEY` is
 * set, else `openai`. `none` turns cleanup off.
 */
function resolveCleanup(
  env: Env,
  openaiApiKey: string,
  anthropicApiKey: string | undefined,
): CleanupConfig | null {
  const requested = value(env, "CLEANUP_PROVIDER")?.toLowerCase();
  let provider: CleanupProvider;
  let apiKey: string | undefined;
  switch (requested) {
    case undefined:
      provider = anthropicApiKey === undefined ? "openai" : "anthropic";
      apiKey = anthropicApiKey ?? openaiApiKey;
      break;
    case "anthropic":
      provider = "anthropic";
      apiKey = anthropicApiKey;
      break;
    case "openai":
      provider = "openai";
      apiKey = openaiApiKey;
      break;
    case "none":
      return null;
    default:
      throw new ConfigError("CLEANUP_PROVIDER must be one of: anthropic, openai, none.");
  }
  if (apiKey === undefined) {
    throw new ConfigError("CLEANUP_PROVIDER=anthropic requires ANTHROPIC_API_KEY.");
  }
  return {
    provider,
    apiKey,
    model: value(env, "CLEANUP_MODEL") ?? DEFAULT_CLEANUP_MODELS[provider],
    timeoutMs: integer(env, "CLEANUP_TIMEOUT_MS", DEFAULT_CLEANUP_TIMEOUT_MS, 1),
  };
}

/** The trimmed value, or `undefined` when unset or blank. */
function value(env: Env, name: string): string | undefined {
  const raw = env[name]?.trim();
  return raw === undefined || raw.length === 0 ? undefined : raw;
}

/** Visible ASCII: a key with anything else can't be sent in a header. */
const HEADER_SAFE = /^[\x21-\x7e]+$/;

function optionalSecret(env: Env, name: string): string | undefined {
  const secret = value(env, name);
  if (secret !== undefined && !HEADER_SAFE.test(secret)) {
    throw new ConfigError(`${name} contains characters that can't be sent in an HTTP header.`);
  }
  return secret;
}

function requiredSecret(env: Env, name: string): string {
  const secret = optionalSecret(env, name);
  if (secret === undefined) throw new ConfigError(`${name} is required.`);
  return secret;
}

function integer(
  env: Env,
  name: string,
  fallback: number,
  min: number,
  max = Number.MAX_SAFE_INTEGER,
): number {
  const raw = value(env, name);
  if (raw === undefined) return fallback;
  const parsed = /^\d+$/.test(raw) ? Number(raw) : Number.NaN;
  if (!Number.isSafeInteger(parsed) || parsed < min || parsed > max) {
    throw new ConfigError(`${name} must be an integer from ${min} to ${max}.`);
  }
  return parsed;
}

function flag(env: Env, name: string): boolean {
  const raw = value(env, name)?.toLowerCase();
  if (raw === undefined || raw === "0" || raw === "false") return false;
  if (raw === "1" || raw === "true") return true;
  throw new ConfigError(`${name} must be 1 or 0.`);
}

/** `ALLOWED_ORIGINS`: comma-separated `scheme://host[:port]`, normalized. */
function origins(env: Env): readonly string[] {
  const raw = value(env, "ALLOWED_ORIGINS");
  if (raw === undefined) return DEFAULT_ALLOWED_ORIGINS;
  const list = raw
    .split(",")
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0)
    .map(origin);
  if (list.length === 0) return DEFAULT_ALLOWED_ORIGINS;
  return [...new Set(list)];
}

function origin(entry: string): string {
  let url: URL;
  try {
    url = new URL(entry);
  } catch {
    throw new ConfigError(`ALLOWED_ORIGINS has an invalid origin: ${entry}`);
  }
  // A browser's Origin header is only ever scheme://host[:port], so an
  // entry with a path, query or credentials could never match.
  const web = url.protocol === "http:" || url.protocol === "https:";
  const bare =
    url.pathname === "/" &&
    url.search === "" &&
    url.hash === "" &&
    url.username === "" &&
    url.password === "" &&
    !/[?#]$/.test(entry);
  if (!web || !bare) {
    throw new ConfigError(`ALLOWED_ORIGINS has an invalid origin: ${entry}`);
  }
  return url.origin;
}
