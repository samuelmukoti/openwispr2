// The recording pill (overlay window, created by `src-tauri/src/overlay.rs`).
//
// Driven only by `pipeline://state` events. The Rust side shows and hides the
// window; this file decides what the pill shows. All state logic lives in the
// pure `overlayReducer` so it can be tested without Tauri or timers.
//
// The window never takes focus and ignores the cursor, so nothing in here is
// focusable or interactive: no buttons, links, inputs or tabindex.

import { StrictMode, useEffect, useReducer, useState } from "react";
import { createRoot } from "react-dom/client";
import { errorMessage, onPipelineState, type PipelineEvent } from "./api";

/** How long an error / no-speech / copied toast stays up. */
export const TOAST_MS = 2_500;
/** Timer refresh interval while recording. */
const TICK_MS = 250;

export const COPIED_MESSAGE = "Copied — press Ctrl+V";
export const NO_SPEECH_MESSAGE = "Didn't catch that";

export type ToastTone = "error" | "info";

/** What the pill shows. */
export type OverlayView =
  | { phase: "idle" }
  /** `startedAt` is epoch ms; `level` is the mic level in `[0, 1]`. */
  | { phase: "recording"; startedAt: number; level: number }
  | { phase: "transcribing" }
  | { phase: "cleaning" }
  /** `id` ties the auto-hide timer to this toast. */
  | { phase: "toast"; id: number; tone: ToastTone; message: string };

export interface OverlayState {
  view: OverlayView;
  /** Latest non-fatal notice of the current dictation (e.g. local fallback). */
  notice: string | null;
  /** Last toast id handed out. */
  toastSeq: number;
}

export type OverlayAction =
  /** `now` is epoch ms, used to start the recording timer. */
  | { type: "event"; event: PipelineEvent; now: number }
  /** Auto-hide of toast `id`; ignored if another view replaced it. */
  | { type: "dismiss"; id: number };

export const initialOverlayState: OverlayState = {
  view: { phase: "idle" },
  notice: null,
  toastSeq: 0,
};

function clampLevel(level: number): number {
  if (!Number.isFinite(level)) return 0;
  return Math.min(1, Math.max(0, level));
}

function toast(state: OverlayState, tone: ToastTone, message: string): OverlayState {
  const id = state.toastSeq + 1;
  return { view: { phase: "toast", id, tone, message }, notice: null, toastSeq: id };
}

function idle(state: OverlayState): OverlayState {
  return { ...state, view: { phase: "idle" }, notice: null };
}

/** Pure state transition. Returns `state` itself when nothing changes. */
export function overlayReducer(state: OverlayState, action: OverlayAction): OverlayState {
  if (action.type === "dismiss") {
    const { view } = state;
    return view.phase === "toast" && view.id === action.id ? idle(state) : state;
  }

  const { event } = action;
  switch (event.type) {
    case "recordingStarted":
      return {
        ...state,
        view: { phase: "recording", startedAt: action.now, level: 0 },
        notice: null,
      };
    case "level": {
      // ~20 Hz; only meaningful while recording.
      if (state.view.phase !== "recording") return state;
      const level = clampLevel(event.data);
      if (level === state.view.level) return state;
      return { ...state, view: { ...state.view, level } };
    }
    case "cancelled":
      return idle(state);
    case "transcribing":
      return { ...state, view: { phase: "transcribing" } };
    case "cleaning":
      return { ...state, view: { phase: "cleaning" } };
    case "notice":
      // Mid-pipeline; shown under the busy pill and after a successful insert.
      return { ...state, notice: event.data.message };
    case "inserted":
      if (event.data.kind === "copiedOnly") return toast(state, "info", COPIED_MESSAGE);
      // The text landed where the user is typing; only surface a fallback notice.
      return state.notice ? toast(state, "info", state.notice) : idle(state);
    case "failed":
      return toast(state, "error", event.data.message);
    case "noSpeech":
      return toast(state, "info", NO_SPEECH_MESSAGE);
  }
}

/** `mm:ss` for a duration in ms; minutes are not capped at 59. */
export function formatElapsed(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
}

// Transparent window background; the pill is the only painted surface.
const STYLES = `
html, body, #root {
  margin: 0;
  padding: 0;
  height: 100%;
  background: transparent;
  overflow: hidden;
}
.ow-overlay {
  box-sizing: border-box;
  height: 100%;
  display: flex;
  align-items: center;
  justify-content: center;
  pointer-events: none;
  user-select: none;
  -webkit-user-select: none;
  cursor: default;
  font: 500 13px/1.3 system-ui, "Segoe UI", sans-serif;
}
.ow-pill {
  box-sizing: border-box;
  display: flex;
  align-items: center;
  gap: 10px;
  max-width: 272px;
  min-height: 40px;
  padding: 8px 16px;
  border-radius: 999px;
  background: rgba(24, 24, 27, 0.92);
  color: #fafafa;
  box-shadow: 0 2px 10px rgba(0, 0, 0, 0.35);
}
.ow-pill--error { background: rgba(153, 27, 27, 0.94); }
.ow-pill--busy { animation: ow-pulse 1.2s ease-in-out infinite; }
.ow-dot {
  flex: none;
  width: 10px;
  height: 10px;
  border-radius: 50%;
  background: #ef4444;
}
.ow-meter {
  flex: none;
  width: 96px;
  height: 6px;
  border-radius: 3px;
  background: rgba(255, 255, 255, 0.2);
  overflow: hidden;
}
.ow-meter-fill {
  height: 100%;
  background: #4ade80;
  transition: width 60ms linear;
}
.ow-timer { font-variant-numeric: tabular-nums; }
.ow-text { display: flex; flex-direction: column; min-width: 0; }
.ow-message { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.ow-notice { font-size: 11px; opacity: 0.75; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
@keyframes ow-pulse {
  0%, 100% { opacity: 1; }
  50% { opacity: 0.55; }
}
@media (prefers-reduced-motion: reduce) {
  .ow-pill--busy { animation: none; }
  .ow-meter-fill { transition: none; }
}
`;

/** Re-renders every `TICK_MS` while `active`; returns the current epoch ms. */
function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), TICK_MS);
    return () => clearInterval(timer);
  }, [active]);
  return now;
}

function Recording({ startedAt, level }: { startedAt: number; level: number }) {
  const now = useNow(true);
  const percent = Math.round(level * 100);
  return (
    <>
      <span className="ow-dot" aria-hidden="true" />
      <div
        className="ow-meter"
        role="meter"
        aria-label="Microphone level"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={percent}
      >
        <div className="ow-meter-fill" style={{ width: `${percent}%` }} />
      </div>
      <span className="ow-timer" aria-label="Recording time">
        {formatElapsed(now - startedAt)}
      </span>
    </>
  );
}

function Busy({ label, notice }: { label: string; notice: string | null }) {
  return (
    <span className="ow-text">
      <span className="ow-message">{label}</span>
      {notice && <span className="ow-notice">{notice}</span>}
    </span>
  );
}

function Pill({ state }: { state: OverlayState }) {
  const { view, notice } = state;
  switch (view.phase) {
    case "idle":
      return null;
    case "recording":
      return (
        <div className="ow-pill" role="status" aria-label="Recording">
          <Recording startedAt={view.startedAt} level={view.level} />
        </div>
      );
    case "transcribing":
      return (
        <div className="ow-pill ow-pill--busy" role="status" aria-busy="true">
          <Busy label="Transcribing…" notice={notice} />
        </div>
      );
    case "cleaning":
      return (
        <div className="ow-pill ow-pill--busy" role="status" aria-busy="true">
          <Busy label="Cleaning up…" notice={notice} />
        </div>
      );
    case "toast":
      return (
        <div
          className={view.tone === "error" ? "ow-pill ow-pill--error" : "ow-pill"}
          role={view.tone === "error" ? "alert" : "status"}
        >
          <span className="ow-message">{view.message}</span>
        </div>
      );
  }
}

export function Overlay() {
  const [state, dispatch] = useReducer(overlayReducer, initialOverlayState);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    onPipelineState((event) => {
      if (active) dispatch({ type: "event", event, now: Date.now() });
    })
      .then((fn) => {
        if (active) unlisten = fn;
        else fn();
      })
      .catch((err: unknown) => {
        if (!active) return;
        const message = `Overlay unavailable: ${errorMessage(err)}`;
        dispatch({
          type: "event",
          event: { type: "failed", data: { kind: "recording", message } },
          now: Date.now(),
        });
      });
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  const toastId = state.view.phase === "toast" ? state.view.id : null;
  useEffect(() => {
    if (toastId === null) return;
    const timer = setTimeout(() => dispatch({ type: "dismiss", id: toastId }), TOAST_MS);
    return () => clearTimeout(timer);
  }, [toastId]);

  return (
    <>
      <style>{STYLES}</style>
      <div className="ow-overlay">
        <Pill state={state} />
      </div>
    </>
  );
}

// Vitest imports this module for the reducer and component; only the real
// overlay window mounts it.
if (import.meta.env.MODE !== "test") {
  const root = document.getElementById("root");
  if (!root) throw new Error("#root element missing from overlay.html");

  createRoot(root).render(
    <StrictMode>
      <Overlay />
    </StrictMode>,
  );
}
