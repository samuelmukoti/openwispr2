// Browser persistence for the web app.
//
// Settings, dictionary and history live in localStorage under versioned keys:
// a future schema gets a new key instead of misreading an old one. Values are
// validated on read; anything unparseable is backed up under `<key>.corrupt`
// and replaced by defaults (spec Edge Case 22). Unknown fields are ignored.
//
// The server access token lives in sessionStorage only, so it is gone when
// the tab closes. No audio is ever stored.

import type { CleanupMode, DictionarySettings, HistorySettings, Replacement } from "@openwispr/core-ts";

export const STORAGE_KEYS = {
  settings: "openwispr.settings.v1",
  dictionary: "openwispr.dictionary.v1",
  history: "openwispr.history.v1",
  accessToken: "openwispr.accessToken",
} as const;

/** Matches the desktop/Android default (`history.maxEntries`). */
export const DEFAULT_HISTORY_MAX_ENTRIES = 500;

/** The subset of the shared settings schema that applies to the web app. */
export interface WebSettings {
  /** `"auto"` or an ISO-639-1 code. */
  language: string;
  cleanupMode: CleanupMode;
  history: HistorySettings;
}

export const DEFAULT_SETTINGS: WebSettings = {
  language: "en",
  cleanupMode: "rules",
  history: { enabled: true, maxEntries: DEFAULT_HISTORY_MAX_ENTRIES },
};

export const DEFAULT_DICTIONARY: DictionarySettings = { vocabulary: [], replacements: [] };

/** How the text reached the user, mirroring the core `InsertOutcome` shape. */
export type HistoryOutcome = { kind: "inserted" } | { kind: "copiedOnly"; reason: string };

/** One finished dictation; same fields as the desktop/Android history. */
export interface HistoryEntry {
  id: string;
  /** Unix epoch milliseconds. */
  timestamp: number;
  /** Final inserted text. */
  text: string;
  /** Raw transcript before post-processing and cleanup. */
  rawText: string;
  engine: string;
  durationMs: number;
  outcome: HistoryOutcome;
}

type StorageLike = Pick<Storage, "getItem" | "setItem" | "removeItem">;

const CLEANUP_MODES: readonly CleanupMode[] = ["raw", "rules", "llm"];

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isNonNegativeInt(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

/**
 * Reads and JSON-parses `key`. Returns `undefined` when the key is missing or
 * storage is unavailable. Unparseable data is copied to `<key>.corrupt`.
 */
function readJson(storage: StorageLike, key: string): unknown {
  let raw: string | null;
  try {
    raw = storage.getItem(key);
  } catch {
    return undefined; // storage disabled (e.g. blocked third-party storage)
  }
  if (raw === null) return undefined;
  try {
    return JSON.parse(raw) as unknown;
  } catch {
    backUpCorrupt(storage, key, raw);
    return undefined;
  }
}

function backUpCorrupt(storage: StorageLike, key: string, raw: string): void {
  try {
    storage.setItem(`${key}.corrupt`, raw);
    storage.removeItem(key);
  } catch {
    // Best effort: the defaults are used either way.
  }
}

function writeJson(storage: StorageLike, key: string, value: unknown): void {
  storage.setItem(key, JSON.stringify(value));
}

// ---------------------------------------------------------------------------
// Settings

function parseHistorySettings(value: unknown): HistorySettings {
  const defaults = DEFAULT_SETTINGS.history;
  if (!isRecord(value)) return { ...defaults };
  return {
    enabled: typeof value.enabled === "boolean" ? value.enabled : defaults.enabled,
    maxEntries: isNonNegativeInt(value.maxEntries) ? value.maxEntries : defaults.maxEntries,
  };
}

/** Validates a stored settings value field by field; bad fields get defaults. */
export function parseSettings(value: unknown): WebSettings {
  if (!isRecord(value)) return { ...DEFAULT_SETTINGS, history: { ...DEFAULT_SETTINGS.history } };
  const language =
    typeof value.language === "string" && value.language.trim() !== ""
      ? value.language.trim()
      : DEFAULT_SETTINGS.language;
  const cleanupMode = CLEANUP_MODES.includes(value.cleanupMode as CleanupMode)
    ? (value.cleanupMode as CleanupMode)
    : DEFAULT_SETTINGS.cleanupMode;
  return { language, cleanupMode, history: parseHistorySettings(value.history) };
}

export function loadSettings(storage: StorageLike = localStorage): WebSettings {
  return parseSettings(readJson(storage, STORAGE_KEYS.settings));
}

export function saveSettings(settings: WebSettings, storage: StorageLike = localStorage): void {
  writeJson(storage, STORAGE_KEYS.settings, settings);
}

// ---------------------------------------------------------------------------
// Dictionary

function isReplacement(value: unknown): value is Replacement {
  return isRecord(value) && typeof value.from === "string" && typeof value.to === "string";
}

/** Keeps only well-formed vocabulary terms and replacement rules. */
export function parseDictionary(value: unknown): DictionarySettings {
  if (!isRecord(value)) return { vocabulary: [], replacements: [] };
  const vocabulary = Array.isArray(value.vocabulary)
    ? value.vocabulary.filter((term): term is string => typeof term === "string")
    : [];
  const replacements = Array.isArray(value.replacements)
    ? value.replacements.filter(isReplacement).map(({ from, to }) => ({ from, to }))
    : [];
  return { vocabulary, replacements };
}

export function loadDictionary(storage: StorageLike = localStorage): DictionarySettings {
  return parseDictionary(readJson(storage, STORAGE_KEYS.dictionary));
}

export function saveDictionary(dictionary: DictionarySettings, storage: StorageLike = localStorage): void {
  writeJson(storage, STORAGE_KEYS.dictionary, dictionary);
}

// ---------------------------------------------------------------------------
// History (stored newest first)

function parseOutcome(value: unknown): HistoryOutcome | undefined {
  if (!isRecord(value)) return undefined;
  if (value.kind === "inserted") return { kind: "inserted" };
  if (value.kind === "copiedOnly" && typeof value.reason === "string") {
    return { kind: "copiedOnly", reason: value.reason };
  }
  return undefined;
}

function parseHistoryEntry(value: unknown): HistoryEntry | undefined {
  if (!isRecord(value)) return undefined;
  const { id, timestamp, text, rawText, engine, durationMs } = value;
  const outcome = parseOutcome(value.outcome);
  if (
    typeof id !== "string" ||
    !isNonNegativeInt(timestamp) ||
    typeof text !== "string" ||
    typeof rawText !== "string" ||
    typeof engine !== "string" ||
    !isNonNegativeInt(durationMs) ||
    !outcome
  ) {
    return undefined;
  }
  return { id, timestamp, text, rawText, engine, durationMs, outcome };
}

/** Returns stored history, newest first. Malformed entries are dropped. */
export function loadHistory(storage: StorageLike = localStorage): HistoryEntry[] {
  const value = readJson(storage, STORAGE_KEYS.history);
  if (!Array.isArray(value)) return [];
  return value.map(parseHistoryEntry).filter((entry): entry is HistoryEntry => entry !== undefined);
}

/**
 * Prepends `entry` and keeps at most `settings.maxEntries` entries, dropping
 * the oldest. When history is disabled nothing is written. Returns the
 * resulting history, newest first.
 */
export function appendHistory(
  entry: HistoryEntry,
  settings: HistorySettings,
  storage: StorageLike = localStorage,
): HistoryEntry[] {
  const current = loadHistory(storage);
  if (!settings.enabled) return current;
  const cap = Math.max(0, Math.floor(settings.maxEntries));
  const next = [entry, ...current.filter((e) => e.id !== entry.id)].slice(0, cap);
  writeJson(storage, STORAGE_KEYS.history, next);
  return next;
}

/** Removes one entry; returns the remaining history. */
export function deleteHistoryEntry(id: string, storage: StorageLike = localStorage): HistoryEntry[] {
  const next = loadHistory(storage).filter((entry) => entry.id !== id);
  writeJson(storage, STORAGE_KEYS.history, next);
  return next;
}

export function clearHistory(storage: StorageLike = localStorage): void {
  storage.removeItem(STORAGE_KEYS.history);
}

// ---------------------------------------------------------------------------
// Access token (sessionStorage)

/** Returns the server access token for this tab, or `null` when none is set. */
export function getAccessToken(storage: StorageLike = sessionStorage): string | null {
  try {
    const token = storage.getItem(STORAGE_KEYS.accessToken)?.trim();
    return token ? token : null;
  } catch {
    return null;
  }
}

/** Stores the token for this tab; an empty token clears it. */
export function setAccessToken(token: string, storage: StorageLike = sessionStorage): void {
  const trimmed = token.trim();
  if (trimmed === "") {
    storage.removeItem(STORAGE_KEYS.accessToken);
  } else {
    storage.setItem(STORAGE_KEYS.accessToken, trimmed);
  }
}

export function clearAccessToken(storage: StorageLike = sessionStorage): void {
  storage.removeItem(STORAGE_KEYS.accessToken);
}
