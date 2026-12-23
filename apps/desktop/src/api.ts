// Typed wrappers for the Tauri commands in `src-tauri/src/commands.rs` and
// the events the Rust side emits. DTO shapes mirror the Rust structs
// (camelCase). Every command rejects with a user-facing message string.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { Settings } from "@openwispr/core-ts";

export type { Settings, UnlistenFn };

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

/** Settings plus the startup load warning (corrupt or newer file). */
export interface SettingsSnapshot {
  settings: Settings;
  warning: string | null;
}

/** One manifest model with its local state. */
export interface ModelDto {
  id: string;
  sizeBytes: number;
  /** ISO language codes, or `"*"` for multilingual models. */
  languages: string[];
  /** English-only models force `stt.language = "en"`. */
  englishOnly: boolean;
  /** Recommended for desktop in the manifest. */
  recommended: boolean;
  installed: boolean;
  downloading: boolean;
}

/** Payload of `model://progress`. `downloaded` never decreases. */
export interface ModelProgress {
  id: string;
  downloaded: number;
  total: number;
}

/** Result of `test_microphone`. */
export interface MicLevel {
  /** Peak absolute sample in `0..=1`. */
  peak: number;
  durationMs: number;
}

/** How the text reached the target application. */
export type InsertOutcome =
  | { kind: "pasted" }
  | { kind: "typed" }
  | { kind: "copiedOnly"; reason: string };

/** One dictation in the local history. */
export interface HistoryEntry {
  id: string;
  /** Unix epoch milliseconds. */
  timestamp: number;
  /** Final inserted text. */
  text: string;
  /** Raw transcript before post-processing and cleanup. */
  rawText: string;
  /** `"local"` or `"cloud"`. */
  engine: string;
  durationMs: number;
  outcome: InsertOutcome;
}

export type FailureKind = "recording" | "transcription" | "insertion";
export type NoticeKind = "localFallback" | "cleanupFallback";

/** Payload of `pipeline://state` (Rust `PipelineEvent`, adjacently tagged). */
export type PipelineEvent =
  | { type: "recordingStarted" }
  | { type: "level"; data: number }
  | { type: "cancelled" }
  | { type: "transcribing" }
  | { type: "cleaning" }
  | { type: "inserted"; data: InsertOutcome }
  | { type: "failed"; data: { kind: FailureKind; message: string } }
  | { type: "noSpeech" }
  | { type: "notice"; data: { kind: NoticeKind; message: string } };

/** Providers with a stored API key. */
export type ApiKeyProvider = "openai" | "anthropic";

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

export const PIPELINE_EVENT = "pipeline://state";
export const MODEL_PROGRESS_EVENT = "model://progress";
/** Sent after the tray changed a setting. */
export const SETTINGS_CHANGED_EVENT = "settings://changed";

export function onPipelineState(handler: (event: PipelineEvent) => void): Promise<UnlistenFn> {
  return listen<PipelineEvent>(PIPELINE_EVENT, (event) => handler(event.payload));
}

export function onModelProgress(handler: (progress: ModelProgress) => void): Promise<UnlistenFn> {
  return listen<ModelProgress>(MODEL_PROGRESS_EVENT, (event) => handler(event.payload));
}

export function onSettingsChanged(
  handler: (snapshot: SettingsSnapshot) => void,
): Promise<UnlistenFn> {
  return listen<SettingsSnapshot>(SETTINGS_CHANGED_EVENT, (event) => handler(event.payload));
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

export const getSettings = () => invoke<SettingsSnapshot>("get_settings");

/** Validates, saves and applies; resolves to the saved (normalized) document. */
export const updateSettings = (settings: Settings) =>
  invoke<SettingsSnapshot>("update_settings", { settings });

/** Registers and saves a new hotkey. Also ends a suspension. */
export const setHotkey = (accelerator: string) =>
  invoke<SettingsSnapshot>("set_hotkey", { accelerator });

/** Unregisters the hotkey while a new combo is captured. */
export const suspendHotkey = () => invoke<void>("suspend_hotkey");

/** Re-registers the saved hotkey. Safe to call when not suspended. */
export const resumeHotkey = () => invoke<void>("resume_hotkey");

export const listInputDevices = () => invoke<string[]>("list_input_devices");

/** Records briefly from `device` (`null` = system default) and reports the peak. */
export const testMicrophone = (device: string | null) =>
  invoke<MicLevel>("test_microphone", { device });

export const listModels = () => invoke<ModelDto[]>("list_models");

/** Downloads and verifies a model; progress arrives on `model://progress`. */
export const downloadModel = (id: string) => invoke<ModelDto>("download_model", { id });

export const deleteModel = (id: string) => invoke<ModelDto>("delete_model", { id });

/** Stores a key. Keys are never returned; use `hasApiKey`. */
export const setApiKey = (provider: ApiKeyProvider, key: string) =>
  invoke<void>("set_api_key", { provider, key });

export const hasApiKey = (provider: ApiKeyProvider) => invoke<boolean>("has_api_key", { provider });

export const deleteApiKey = (provider: ApiKeyProvider) =>
  invoke<void>("delete_api_key", { provider });

/** History entries, newest first. */
export const getHistory = () => invoke<HistoryEntry[]>("get_history");

/** Resolves to `false` if the entry no longer existed. */
export const deleteHistoryEntry = (id: string) =>
  invoke<boolean>("delete_history_entry", { id });

export const clearHistory = () => invoke<void>("clear_history");

export const copyText = (text: string) => invoke<void>("copy_text", { text });

/** The message to show for a rejected command. */
export function errorMessage(err: unknown): string {
  if (typeof err === "string") return err;
  if (err instanceof Error) return err.message;
  return String(err);
}
