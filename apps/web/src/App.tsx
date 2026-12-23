// Dictation flow: hold to record → `POST /api/transcribe` → core-ts
// post-processing (raw or rules) → in `llm` mode, `POST /api/cleanup` with the
// client-side guard and the rules fallback → insert at the editor caret →
// history. Settings, dictionary and history persist in localStorage; the
// access token in sessionStorage.

import { useCallback, useRef, useState } from "react";
import { type DictionarySettings, languageCode, vocabularyPrompt } from "@openwispr/core-ts";
import { ApiError, NeedsToken, cleanup, transcribe } from "./api";
import { DictionaryEditor } from "./components/DictionaryEditor";
import { Editor, type EditorHandle } from "./components/Editor";
import { HistoryList } from "./components/HistoryList";
import { RecordButton, type RecordState } from "./components/RecordButton";
import { SettingsPanel } from "./components/SettingsPanel";
import { finishTranscript } from "./dictation";
import { Recorder, RecorderError, type Recording } from "./recorder";
import {
  type HistoryEntry,
  type WebSettings,
  appendHistory,
  clearAccessToken,
  clearHistory,
  deleteHistoryEntry,
  getAccessToken,
  loadDictionary,
  loadHistory,
  loadSettings,
  saveDictionary,
  saveSettings,
  setAccessToken,
} from "./storage";

/** Shorter clips are almost always accidental taps. */
const MIN_RECORDING_MS = 300;

type Status = { kind: "info" | "error"; text: string } | null;

function newId(): string {
  return globalThis.crypto?.randomUUID?.() ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

function messageOf(err: unknown): string {
  if (err instanceof RecorderError || err instanceof ApiError || err instanceof NeedsToken) return err.message;
  return "Something went wrong. Try again.";
}

export default function App() {
  const [settings, setSettings] = useState<WebSettings>(loadSettings);
  const [dictionary, setDictionary] = useState<DictionarySettings>(loadDictionary);
  const [history, setHistory] = useState<HistoryEntry[]>(loadHistory);
  const [hasToken, setHasToken] = useState(() => getAccessToken() !== null);
  const [tokenPrompt, setTokenPrompt] = useState<string | null>(null);
  const [text, setText] = useState("");
  const [recordState, setRecordStateValue] = useState<RecordState>("idle");
  const [status, setStatus] = useState<Status>(null);

  const editor = useRef<EditorHandle>(null);
  const recorder = useRef<Recorder | null>(null);
  // The press/release handlers run before React re-renders, so they read this.
  const phase = useRef<RecordState>("idle");
  // Settings as of the latest render, for the async flow.
  const current = useRef({ settings, dictionary });
  current.current = { settings, dictionary };

  const setRecordState = (next: RecordState) => {
    phase.current = next;
    setRecordStateValue(next);
  };

  const fail = (err: unknown) => {
    if (err instanceof NeedsToken) {
      if (err.reason === "rejected") clearAccessToken();
      setHasToken(false);
      setTokenPrompt(err.message);
    }
    setRecordState("error");
    setStatus({ kind: "error", text: messageOf(err) });
  };

  const getRecorder = () => (recorder.current ??= new Recorder());

  const handleStart = async () => {
    if (phase.current === "recording" || phase.current === "processing") return;
    if (getAccessToken() === null) {
      fail(new NeedsToken("missing"));
      return;
    }
    setStatus(null);
    setRecordState("recording");
    try {
      await getRecorder().start();
    } catch (err) {
      // If the button was already released, `handleStop` reports this error.
      // (Re-read: the phase may have changed while awaiting.)
      if ((phase.current as RecordState) === "recording") fail(err);
    }
  };

  const handleStop = async () => {
    if (phase.current !== "recording") return;
    setRecordState("processing");
    let recording: Recording;
    try {
      recording = await getRecorder().stop();
    } catch (err) {
      fail(err);
      return;
    }
    if (recording.blob.size === 0 || recording.durationMs < MIN_RECORDING_MS) {
      setRecordState("idle");
      setStatus({ kind: "info", text: "Recording was too short. Hold the button while you speak." });
      return;
    }
    try {
      await dictate(recording);
    } catch (err) {
      fail(err);
    }
  };

  const dictate = async (recording: Recording) => {
    const { settings, dictionary } = current.current;
    const raw = await transcribe(recording.blob, recording.extension, {
      language: languageCode(settings.language),
      prompt: vocabularyPrompt(dictionary.vocabulary),
    });
    const finished = await finishTranscript(raw, {
      mode: settings.cleanupMode,
      dictionary,
      cleanup: (t, vocabulary) => cleanup(t, vocabulary),
    });
    if (finished.text.trim() === "") {
      setRecordState("idle");
      setStatus({ kind: "info", text: "No speech was detected." });
      return;
    }

    editor.current?.insertAtCaret(finished.text);
    const entry: HistoryEntry = {
      id: newId(),
      timestamp: Date.now(),
      text: finished.text,
      rawText: raw,
      engine: "cloud",
      durationMs: recording.durationMs,
      outcome: { kind: "inserted" },
    };
    try {
      setHistory(appendHistory(entry, settings.history));
    } catch {
      setStatus({ kind: "error", text: "Inserted, but the history could not be saved (storage full?)." });
      setRecordState("idle");
      return;
    }
    setRecordState("idle");
    setStatus(finished.notice ? { kind: "info", text: finished.notice } : null);
  };

  const copy = async (value: string) => {
    try {
      if (!navigator.clipboard) throw new Error("Clipboard unavailable");
      await navigator.clipboard.writeText(value);
      setStatus({ kind: "info", text: "Copied to the clipboard." });
    } catch {
      setStatus({ kind: "error", text: "Could not copy. Select the text and press Ctrl+C instead." });
    }
  };

  // Storage writes can throw (quota, disabled storage); the in-memory state
  // still updates so the page keeps working.
  const persist = (save: () => void) => {
    try {
      save();
    } catch {
      setStatus({ kind: "error", text: "Could not save to browser storage. Changes last until you reload." });
    }
  };

  const updateSettings = (next: WebSettings) => {
    setSettings(next);
    persist(() => saveSettings(next));
  };

  const updateDictionary = (next: DictionarySettings) => {
    setDictionary(next);
    persist(() => saveDictionary(next));
  };

  const saveToken = (token: string) => {
    try {
      setAccessToken(token);
    } catch {
      setStatus({ kind: "error", text: "Could not store the token in this tab's session storage." });
      return;
    }
    setHasToken(getAccessToken() !== null);
    setTokenPrompt(null);
    if (phase.current === "error") setRecordState("idle");
    setStatus({ kind: "info", text: "Access token saved for this tab." });
  };

  const forgetToken = () => {
    clearAccessToken();
    setHasToken(false);
  };

  const onEditorChange = useCallback((value: string) => setText(value), []);

  return (
    <main className="app">
      <h1>OpenWispr</h1>
      <p>Hold the record button and speak; the transcript is inserted at the cursor.</p>

      <div className="app__controls">
        <RecordButton state={recordState} onStart={handleStart} onStop={handleStop} />
        <button type="button" onClick={() => copy(text)} disabled={text === ""}>
          Copy
        </button>
      </div>
      {status && (
        <p role={status.kind === "error" ? "alert" : "status"} className={`app__status app__status--${status.kind}`}>
          {status.text}
        </p>
      )}

      <Editor ref={editor} value={text} onChange={onEditorChange} />

      <SettingsPanel
        settings={settings}
        onChange={updateSettings}
        hasToken={hasToken}
        tokenPrompt={tokenPrompt}
        onSaveToken={saveToken}
        onClearToken={forgetToken}
      />
      <DictionaryEditor dictionary={dictionary} onChange={updateDictionary} />
      <HistoryList
        entries={history}
        enabled={settings.history.enabled}
        onCopy={copy}
        onDelete={(id) => persist(() => setHistory(deleteHistoryEntry(id)))}
        onClear={() =>
          persist(() => {
            clearHistory();
            setHistory([]);
          })
        }
      />
    </main>
  );
}
