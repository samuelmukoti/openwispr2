import { act, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { listen } from "@tauri-apps/api/event";
import type { PipelineEvent } from "./api";
import {
  COPIED_MESSAGE,
  NO_SPEECH_MESSAGE,
  Overlay,
  TOAST_MS,
  formatElapsed,
  initialOverlayState,
  overlayReducer,
  type OverlayState,
} from "./overlay";

vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

const listenMock = vi.mocked(listen);

const T0 = Date.UTC(2026, 11, 23, 9, 30);

/** Feeds `events` through the reducer, starting from `state`. */
function run(events: PipelineEvent[], state: OverlayState = initialOverlayState, now = T0) {
  return events.reduce((s, event) => overlayReducer(s, { type: "event", event, now }), state);
}

const failed: PipelineEvent = {
  type: "failed",
  data: { kind: "transcription", message: "Couldn't reach OpenAI" },
};
const localFallback: PipelineEvent = {
  type: "notice",
  data: { kind: "localFallback", message: "Offline — used local model" },
};

describe("overlayReducer", () => {
  it("starts idle", () => {
    expect(initialOverlayState.view).toEqual({ phase: "idle" });
  });

  it("records with the start time and a zeroed level", () => {
    const state = run([{ type: "recordingStarted" }]);
    expect(state.view).toEqual({ phase: "recording", startedAt: T0, level: 0 });
  });

  it("tracks the mic level while recording, clamped to [0, 1]", () => {
    const recording = run([{ type: "recordingStarted" }]);
    expect(run([{ type: "level", data: 0.4 }], recording).view).toMatchObject({ level: 0.4 });
    expect(run([{ type: "level", data: 7 }], recording).view).toMatchObject({ level: 1 });
    expect(run([{ type: "level", data: -1 }], recording).view).toMatchObject({ level: 0 });
    expect(run([{ type: "level", data: Number.NaN }], recording).view).toMatchObject({
      level: 0,
    });
  });

  it("ignores level events outside a recording and unchanged levels", () => {
    expect(run([{ type: "level", data: 0.5 }])).toBe(initialOverlayState);
    const transcribing = run([{ type: "recordingStarted" }, { type: "transcribing" }]);
    expect(run([{ type: "level", data: 0.5 }], transcribing)).toBe(transcribing);
    const recording = run([{ type: "recordingStarted" }]);
    expect(run([{ type: "level", data: 0 }], recording)).toBe(recording);
  });

  it("goes back to idle on cancel", () => {
    const state = run([{ type: "recordingStarted" }, { type: "level", data: 0.3 }, { type: "cancelled" }]);
    expect(state.view).toEqual({ phase: "idle" });
  });

  it("walks recording → transcribing → cleaning", () => {
    let state = run([{ type: "recordingStarted" }, { type: "transcribing" }]);
    expect(state.view).toEqual({ phase: "transcribing" });
    state = run([{ type: "cleaning" }], state);
    expect(state.view).toEqual({ phase: "cleaning" });
  });

  it("hides after a normal paste or typed insert", () => {
    for (const kind of ["pasted", "typed"] as const) {
      const state = run([
        { type: "recordingStarted" },
        { type: "transcribing" },
        { type: "inserted", data: { kind } },
      ]);
      expect(state.view).toEqual({ phase: "idle" });
    }
  });

  it("shows the copied toast for a CopiedOnly insert", () => {
    const state = run([
      { type: "transcribing" },
      { type: "inserted", data: { kind: "copiedOnly", reason: "target window is elevated" } },
    ]);
    expect(state.view).toMatchObject({ phase: "toast", tone: "info", message: COPIED_MESSAGE });
  });

  it("shows the no-speech toast", () => {
    const state = run([{ type: "recordingStarted" }, { type: "noSpeech" }]);
    expect(state.view).toMatchObject({ phase: "toast", tone: "info", message: NO_SPEECH_MESSAGE });
  });

  it("shows failures as an error toast with the user-facing message", () => {
    const state = run([{ type: "transcribing" }, failed]);
    expect(state.view).toMatchObject({
      phase: "toast",
      tone: "error",
      message: "Couldn't reach OpenAI",
    });
  });

  it("keeps a notice through processing and shows it after a successful insert", () => {
    let state = run([{ type: "recordingStarted" }, { type: "transcribing" }, localFallback]);
    expect(state.view).toEqual({ phase: "transcribing" });
    expect(state.notice).toBe("Offline — used local model");
    state = run([{ type: "cleaning" }, { type: "inserted", data: { kind: "pasted" } }], state);
    expect(state.view).toMatchObject({ phase: "toast", message: "Offline — used local model" });
    expect(state.notice).toBeNull();
  });

  it("drops the notice of a previous dictation", () => {
    const state = run([
      { type: "transcribing" },
      localFallback,
      { type: "cancelled" },
      { type: "recordingStarted" },
      { type: "transcribing" },
      { type: "inserted", data: { kind: "pasted" } },
    ]);
    expect(state.view).toEqual({ phase: "idle" });
  });

  it("dismisses only the current toast", () => {
    const first = run([{ type: "noSpeech" }]);
    if (first.view.phase !== "toast") throw new Error("expected a toast");
    const firstId = first.view.id;

    // A newer toast replaced it: the old timer must not hide the new one.
    const second = run([failed], first);
    if (second.view.phase !== "toast") throw new Error("expected a toast");
    expect(second.view.id).not.toBe(firstId);
    expect(overlayReducer(second, { type: "dismiss", id: firstId })).toBe(second);

    expect(overlayReducer(second, { type: "dismiss", id: second.view.id }).view).toEqual({
      phase: "idle",
    });

    // A new recording replaced it: the dismiss is stale.
    const recording = run([{ type: "recordingStarted" }], first);
    expect(overlayReducer(recording, { type: "dismiss", id: firstId })).toBe(recording);
  });

  it("starts a new recording straight from a toast", () => {
    const state = run([{ type: "noSpeech" }, { type: "recordingStarted" }], initialOverlayState, T0 + 5);
    expect(state.view).toEqual({ phase: "recording", startedAt: T0 + 5, level: 0 });
  });
});

describe("formatElapsed", () => {
  it("formats mm:ss", () => {
    expect(formatElapsed(0)).toBe("00:00");
    expect(formatElapsed(999)).toBe("00:00");
    expect(formatElapsed(65_000)).toBe("01:05");
    expect(formatElapsed(600_000)).toBe("10:00");
    expect(formatElapsed(6_000_000)).toBe("100:00");
    expect(formatElapsed(-500)).toBe("00:00");
  });
});

describe("Overlay", () => {
  let emit: (event: PipelineEvent) => void;
  const unlisten = vi.fn();

  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(T0);
    unlisten.mockReset();
    listenMock.mockReset();
    listenMock.mockImplementation(async (name, handler) => {
      expect(name).toBe("pipeline://state");
      emit = (payload) => handler({ event: name, id: 1, payload } as never);
      return unlisten;
    });
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  async function renderOverlay() {
    const view = render(<Overlay />);
    // Let the `listen` promise resolve.
    await act(async () => {});
    return view;
  }

  function send(event: PipelineEvent) {
    act(() => emit(event));
  }

  it("is empty while idle, with a transparent background", async () => {
    const { container } = await renderOverlay();
    expect(screen.queryByRole("status")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(container.querySelector("style")?.textContent).toMatch(/background:\s*transparent/);
  });

  it("shows the level meter and a running timer while recording", async () => {
    await renderOverlay();
    send({ type: "recordingStarted" });
    send({ type: "level", data: 0.42 });

    expect(screen.getByRole("meter", { name: "Microphone level" })).toHaveAttribute(
      "aria-valuenow",
      "42",
    );
    expect(screen.getByLabelText("Recording time")).toHaveTextContent("00:00");

    act(() => vi.advanceTimersByTime(65_000));
    expect(screen.getByLabelText("Recording time")).toHaveTextContent("01:05");
  });

  it("pulses while transcribing and cleaning, with the notice underneath", async () => {
    await renderOverlay();
    send({ type: "recordingStarted" });
    send({ type: "transcribing" });
    expect(screen.getByRole("status")).toHaveTextContent("Transcribing…");
    expect(screen.getByRole("status")).toHaveClass("ow-pill--busy");

    send(localFallback);
    send({ type: "cleaning" });
    expect(screen.getByRole("status")).toHaveTextContent("Cleaning up…");
    expect(screen.getByRole("status")).toHaveTextContent("Offline — used local model");
    expect(screen.getByRole("status")).toHaveClass("ow-pill--busy");
  });

  it("auto-hides the copied toast after 2.5 s", async () => {
    await renderOverlay();
    send({ type: "transcribing" });
    send({ type: "inserted", data: { kind: "copiedOnly", reason: "blocked" } });
    expect(screen.getByRole("status")).toHaveTextContent(COPIED_MESSAGE);

    act(() => vi.advanceTimersByTime(TOAST_MS - 1));
    expect(screen.getByRole("status")).toHaveTextContent(COPIED_MESSAGE);
    act(() => vi.advanceTimersByTime(1));
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("auto-hides error toasts, restarting the timer for a newer toast", async () => {
    await renderOverlay();
    send({ type: "noSpeech" });
    expect(screen.getByRole("status")).toHaveTextContent(NO_SPEECH_MESSAGE);

    act(() => vi.advanceTimersByTime(2_000));
    send(failed);
    expect(screen.getByRole("alert")).toHaveTextContent("Couldn't reach OpenAI");

    // The first toast's deadline passes; the newer one stays.
    act(() => vi.advanceTimersByTime(1_000));
    expect(screen.getByRole("alert")).toBeInTheDocument();

    act(() => vi.advanceTimersByTime(TOAST_MS - 1_000));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("does not hide a recording that started during a toast", async () => {
    await renderOverlay();
    send({ type: "noSpeech" });
    send({ type: "recordingStarted" });
    act(() => vi.advanceTimersByTime(TOAST_MS * 2));
    expect(screen.getByRole("status", { name: "Recording" })).toBeInTheDocument();
  });

  it("contains nothing focusable in any state", async () => {
    const { container } = await renderOverlay();
    const focusable = "a[href], button, input, select, textarea, [tabindex], [contenteditable]";
    const events: PipelineEvent[] = [
      { type: "recordingStarted" },
      { type: "level", data: 0.8 },
      { type: "transcribing" },
      { type: "cleaning" },
      { type: "inserted", data: { kind: "copiedOnly", reason: "blocked" } },
      failed,
    ];
    for (const event of events) {
      send(event);
      expect(container.querySelectorAll(focusable)).toHaveLength(0);
    }
  });

  it("unsubscribes on unmount", async () => {
    const { unmount } = await renderOverlay();
    unmount();
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("shows an error toast when it can't subscribe", async () => {
    listenMock.mockReset();
    listenMock.mockRejectedValue("event plugin missing");
    await renderOverlay();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "Overlay unavailable: event plugin missing",
    );
  });
});
