// Browser audio capture over getUserMedia + MediaRecorder.
//
// The recorded container depends on the browser (Chrome/Firefox: WebM/Opus,
// Safari: MP4), so the MIME type is probed and the upload filename's
// extension is derived from what was actually recorded. OpenAI identifies the
// audio format from that extension.

/** Container types in preference order. Safari only supports `audio/mp4`. */
export const MIME_CANDIDATES = ["audio/webm;codecs=opus", "audio/mp4", "audio/ogg"] as const;

export type AudioExtension = "webm" | "mp4" | "ogg";

/**
 * Returns the first entry of {@link MIME_CANDIDATES} that `isTypeSupported`
 * accepts, probing in order and stopping at the first match. Returns
 * `undefined` when none is supported, so MediaRecorder picks its own default.
 */
export function pickMimeType(isTypeSupported: (type: string) => boolean): string | undefined {
  return MIME_CANDIDATES.find((type) => isTypeSupported(type));
}

/**
 * Maps a recorded MIME type (parameters such as `;codecs=opus` are allowed)
 * to the upload filename extension. Unknown or empty types map to `webm`,
 * the default container of Chromium-based browsers.
 */
export function extensionFor(mime: string): AudioExtension {
  const base = mime.split(";")[0]?.trim().toLowerCase() ?? "";
  switch (base) {
    case "audio/mp4":
    case "video/mp4":
    case "audio/x-m4a":
    case "audio/aac":
      return "mp4";
    case "audio/ogg":
    case "video/ogg":
      return "ogg";
    default:
      return "webm";
  }
}

export type RecorderErrorKind =
  | "insecure-context"
  | "unsupported"
  | "permission-denied"
  | "no-microphone"
  | "microphone-busy"
  | "not-recording"
  | "failed";

/** A recording failure with a message that tells the user what to do. */
export class RecorderError extends Error {
  readonly kind: RecorderErrorKind;

  constructor(kind: RecorderErrorKind, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "RecorderError";
    this.kind = kind;
  }
}

/** A finished recording. */
export interface Recording {
  blob: Blob;
  /** Upload filename extension matching the recorded container. */
  extension: AudioExtension;
  durationMs: number;
}

type MediaRecorderCtor = {
  new (stream: MediaStream, options?: MediaRecorderOptions): MediaRecorder;
  isTypeSupported(type: string): boolean;
};

/** Browser APIs the recorder uses; injectable for tests. */
export interface RecorderEnv {
  isSecureContext: boolean;
  mediaDevices: Pick<MediaDevices, "getUserMedia"> | undefined;
  MediaRecorder: MediaRecorderCtor | undefined;
  now: () => number;
}

function browserEnv(): RecorderEnv {
  return {
    isSecureContext: globalThis.isSecureContext ?? false,
    mediaDevices: globalThis.navigator?.mediaDevices,
    MediaRecorder: globalThis.MediaRecorder,
    now: () => performance.now(),
  };
}

function errorName(err: unknown): string | undefined {
  return typeof err === "object" && err !== null && "name" in err && typeof err.name === "string"
    ? err.name
    : undefined;
}

/** Translates a getUserMedia rejection into an actionable {@link RecorderError}. */
export function mapGetUserMediaError(err: unknown): RecorderError {
  switch (errorName(err)) {
    case "NotAllowedError":
    case "PermissionDeniedError":
    case "SecurityError":
      return new RecorderError(
        "permission-denied",
        "Microphone access was denied. Allow the microphone for this site (click the icon in the address bar or open site settings), then try again.",
        { cause: err },
      );
    case "NotFoundError":
    case "DevicesNotFoundError":
    case "OverconstrainedError":
      return new RecorderError(
        "no-microphone",
        "No microphone was found. Connect a microphone or select one in your system sound settings, then try again.",
        { cause: err },
      );
    case "NotReadableError":
    case "TrackStartError":
    case "AbortError":
      return new RecorderError(
        "microphone-busy",
        "The microphone could not be started. Close other apps or tabs that are using it, then try again.",
        { cause: err },
      );
    default:
      return new RecorderError("failed", "Could not start recording. Reload the page and try again.", {
        cause: err,
      });
  }
}

/**
 * One-shot-per-recording microphone capture. Call {@link start}, then
 * {@link stop} to get the recorded audio. The microphone is released after
 * every recording, so the browser's "recording" indicator goes away.
 */
export class Recorder {
  private readonly env: RecorderEnv;
  private stream: MediaStream | null = null;
  private recorder: MediaRecorder | null = null;
  private chunks: Blob[] = [];
  private startedAt = 0;
  /** Pending start, so a quick press-and-release can still stop cleanly. */
  private starting: Promise<void> | null = null;
  private failure: unknown = null;

  constructor(env: Partial<RecorderEnv> = {}) {
    this.env = { ...browserEnv(), ...env };
  }

  get isRecording(): boolean {
    return this.recorder !== null || this.starting !== null;
  }

  /**
   * Requests the microphone and starts recording. Rejects with a
   * {@link RecorderError} explaining how to fix the problem.
   */
  start(): Promise<void> {
    if (this.isRecording) return this.starting ?? Promise.resolve();
    const starting = this.doStart().finally(() => {
      if (this.starting === starting) this.starting = null;
    });
    this.starting = starting;
    return starting;
  }

  private async doStart(): Promise<void> {
    const { isSecureContext, mediaDevices, MediaRecorder: Ctor } = this.env;
    if (!isSecureContext) {
      throw new RecorderError(
        "insecure-context",
        "Microphone access needs a secure page. Open this app over https:// or at http://localhost.",
      );
    }
    if (!mediaDevices?.getUserMedia || !Ctor) {
      throw new RecorderError(
        "unsupported",
        "This browser cannot record audio. Use a current version of Chrome, Edge, Firefox or Safari.",
      );
    }

    let stream: MediaStream;
    try {
      stream = await mediaDevices.getUserMedia({
        audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true },
      });
    } catch (err) {
      throw mapGetUserMediaError(err);
    }

    const mimeType = pickMimeType((type) => Ctor.isTypeSupported(type));
    let recorder: MediaRecorder;
    try {
      recorder = new Ctor(stream, mimeType ? { mimeType } : undefined);
    } catch (err) {
      releaseStream(stream);
      throw new RecorderError("unsupported", "This browser cannot record audio in a supported format.", {
        cause: err,
      });
    }

    this.stream = stream;
    this.recorder = recorder;
    this.chunks = [];
    this.failure = null;
    recorder.ondataavailable = (event) => {
      if (event.data.size > 0) this.chunks.push(event.data);
    };
    recorder.onerror = (event) => {
      this.failure = (event as Event & { error?: unknown }).error ?? event;
    };
    try {
      recorder.start();
    } catch (err) {
      this.release();
      throw new RecorderError("failed", "Could not start recording. Reload the page and try again.", {
        cause: err,
      });
    }
    this.startedAt = this.env.now();
  }

  /** Stops recording and resolves with the captured audio. */
  async stop(): Promise<Recording> {
    if (this.starting) await this.starting;
    const recorder = this.recorder;
    if (!recorder) {
      throw new RecorderError("not-recording", "Recording has not started.");
    }

    const durationMs = Math.max(0, Math.round(this.env.now() - this.startedAt));
    // An inactive recorder (stopped by an error) has already fired its final
    // `dataavailable`/`stop` events, so only wait when we stop it ourselves.
    if (recorder.state !== "inactive") {
      const stopped = new Promise<void>((resolve) => {
        recorder.addEventListener("stop", () => resolve(), { once: true });
      });
      recorder.stop();
      await stopped;
    }

    const chunks = this.chunks;
    const failure = this.failure;
    this.release();
    if (failure) {
      throw new RecorderError("failed", "Recording failed. Try again.", { cause: failure });
    }

    const type = recorder.mimeType || chunks[0]?.type || "";
    const blob = new Blob(chunks, { type });
    return { blob, extension: extensionFor(type), durationMs };
  }

  /** Discards the current recording, if any, and releases the microphone. */
  async cancel(): Promise<void> {
    try {
      if (this.starting) await this.starting;
    } catch {
      return; // start failed: nothing to release
    }
    const recorder = this.recorder;
    if (recorder && recorder.state !== "inactive") {
      recorder.ondataavailable = null;
      recorder.stop();
    }
    this.release();
  }

  private release(): void {
    if (this.stream) releaseStream(this.stream);
    this.stream = null;
    this.recorder = null;
    this.chunks = [];
    this.failure = null;
  }
}

function releaseStream(stream: MediaStream): void {
  for (const track of stream.getTracks()) track.stop();
}
