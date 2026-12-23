// Hold-to-talk button. Recording runs while the pointer is held on the button,
// or while `Ctrl+Space` is held anywhere on the page (the page must have
// focus; browsers don't deliver keys otherwise).
//
// The button only reports press/release; the parent owns the state and
// passes it back in. Presses are ignored while processing.

import { type PointerEvent, useEffect, useRef } from "react";

export type RecordState = "idle" | "recording" | "processing" | "error";

export interface RecordButtonProps {
  state: RecordState;
  onStart: () => void;
  onStop: () => void;
}

const LABELS: Readonly<Record<RecordState, string>> = {
  idle: "Hold to record",
  recording: "Recording… release to stop",
  processing: "Transcribing…",
  error: "Hold to record",
};

type HoldSource = "pointer" | "key";

function isCtrlSpace(event: KeyboardEvent): boolean {
  return event.ctrlKey && !event.altKey && !event.metaKey && event.code === "Space";
}

export function RecordButton({ state, onStart, onStop }: RecordButtonProps) {
  const holding = useRef<HoldSource | null>(null);
  // Read from window listeners without re-subscribing on every render.
  const latest = useRef({ state, onStart, onStop });
  latest.current = { state, onStart, onStop };

  const press = (source: HoldSource): boolean => {
    if (holding.current !== null || latest.current.state === "processing") return false;
    holding.current = source;
    latest.current.onStart();
    return true;
  };

  const release = (source: HoldSource) => {
    if (holding.current !== source) return;
    holding.current = null;
    latest.current.onStop();
  };

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (!isCtrlSpace(event)) return;
      event.preventDefault(); // don't type a space into the editor
      if (!event.repeat) press("key");
    };
    const onKeyUp = (event: KeyboardEvent) => {
      if (event.code === "Space" || event.key === "Control") release("key");
    };
    // Releasing the keys in another window never fires keyup here.
    const onBlur = () => release("key");
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
    };
    // Subscribed once: press/release only read refs.
  }, []);

  const onPointerDown = (event: PointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) return;
    // Keep the pointer's events on the button even if it drifts off. Best
    // effort: it throws for a pointer the browser no longer considers active.
    try {
      event.currentTarget.setPointerCapture?.(event.pointerId);
    } catch {
      // Without capture, releasing off the button still fires pointercancel/up on most devices.
    }
    press("pointer");
  };

  return (
    <button
      type="button"
      className={`record-button record-button--${state}`}
      data-state={state}
      aria-pressed={state === "recording"}
      aria-busy={state === "processing"}
      disabled={state === "processing"}
      onPointerDown={onPointerDown}
      onPointerUp={() => release("pointer")}
      onPointerCancel={() => release("pointer")}
      onLostPointerCapture={() => release("pointer")}
      // Keep focus (and the caret) in the editor.
      onMouseDown={(event) => event.preventDefault()}
      onContextMenu={(event) => event.preventDefault()}
    >
      {LABELS[state]}
      <span className="record-button__hint"> (or hold Ctrl+Space)</span>
    </button>
  );
}
