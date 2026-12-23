import { describe, expect, it, vi } from "vitest";
import {
  MIME_CANDIDATES,
  Recorder,
  RecorderError,
  type RecorderEnv,
  extensionFor,
  mapGetUserMediaError,
  pickMimeType,
} from "./recorder";

describe("pickMimeType", () => {
  it("probes webm/opus, then mp4, then ogg, stopping at the first match", () => {
    const probed: string[] = [];
    const result = pickMimeType((type) => {
      probed.push(type);
      return type === "audio/mp4";
    });
    expect(result).toBe("audio/mp4");
    expect(probed).toEqual(["audio/webm;codecs=opus", "audio/mp4"]);
  });

  it("prefers webm/opus when everything is supported", () => {
    expect(pickMimeType(() => true)).toBe("audio/webm;codecs=opus");
  });

  it("falls back to ogg", () => {
    expect(pickMimeType((type) => type === "audio/ogg")).toBe("audio/ogg");
  });

  it("returns undefined when nothing is supported, after probing every candidate", () => {
    const probe = vi.fn((_type: string) => false);
    expect(pickMimeType(probe)).toBeUndefined();
    expect(probe.mock.calls.map(([type]) => type)).toEqual([...MIME_CANDIDATES]);
  });
});

describe("extensionFor", () => {
  it.each([
    ["audio/webm;codecs=opus", "webm"],
    ["audio/webm", "webm"],
    ["audio/mp4", "mp4"],
    ["audio/mp4;codecs=mp4a.40.2", "mp4"],
    ["audio/ogg", "ogg"],
    ["audio/ogg; codecs=opus", "ogg"],
    ["AUDIO/OGG", "ogg"],
    ["", "webm"],
    ["application/octet-stream", "webm"],
  ])("%s -> %s", (mime, ext) => {
    expect(extensionFor(mime)).toBe(ext);
  });
});

describe("mapGetUserMediaError", () => {
  it.each([
    ["NotAllowedError", "permission-denied"],
    ["SecurityError", "permission-denied"],
    ["NotFoundError", "no-microphone"],
    ["NotReadableError", "microphone-busy"],
    ["SomethingElse", "failed"],
  ])("%s -> %s", (name, kind) => {
    const err = mapGetUserMediaError(new DOMException("x", name));
    expect(err).toBeInstanceOf(RecorderError);
    expect(err.kind).toBe(kind);
  });
});

// --- Recorder with fake browser APIs ---------------------------------------

class FakeTrack {
  stopped = false;
  stop() {
    this.stopped = true;
  }
}

function fakeStream(track: FakeTrack): MediaStream {
  return { getTracks: () => [track] } as unknown as MediaStream;
}

class FakeMediaRecorder extends EventTarget {
  static supported = new Set<string>(["audio/mp4"]);
  static isTypeSupported(type: string) {
    return FakeMediaRecorder.supported.has(type);
  }
  static last: FakeMediaRecorder | undefined;

  state: RecordingState = "inactive";
  readonly mimeType: string;
  ondataavailable: ((event: BlobEvent) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;

  constructor(_stream: MediaStream, options?: MediaRecorderOptions) {
    super();
    this.mimeType = options?.mimeType ?? "";
    FakeMediaRecorder.last = this;
  }
  start() {
    this.state = "recording";
  }
  stop() {
    this.state = "inactive";
    queueMicrotask(() => {
      this.ondataavailable?.({ data: new Blob(["abc"], { type: this.mimeType }) } as BlobEvent);
      this.dispatchEvent(new Event("stop"));
    });
  }
}

function env(overrides: Partial<RecorderEnv> = {}): Partial<RecorderEnv> {
  let t = 1000;
  return {
    isSecureContext: true,
    mediaDevices: { getUserMedia: vi.fn(async () => fakeStream(new FakeTrack())) },
    MediaRecorder: FakeMediaRecorder as unknown as RecorderEnv["MediaRecorder"],
    now: () => (t += 250),
    ...overrides,
  };
}

describe("Recorder", () => {
  it("rejects in an insecure context without requesting the microphone", async () => {
    const getUserMedia = vi.fn();
    const recorder = new Recorder(env({ isSecureContext: false, mediaDevices: { getUserMedia } }));
    await expect(recorder.start()).rejects.toMatchObject({ kind: "insecure-context" });
    await expect(recorder.start()).rejects.toThrow(/https:\/\/.*localhost/);
    expect(getUserMedia).not.toHaveBeenCalled();
  });

  it("reports a denied permission with an actionable message", async () => {
    const getUserMedia = vi.fn(async () => {
      throw new DOMException("denied", "NotAllowedError");
    });
    const recorder = new Recorder(env({ mediaDevices: { getUserMedia } }));
    const err = await recorder.start().catch((e: unknown) => e);
    expect(err).toBeInstanceOf(RecorderError);
    expect((err as RecorderError).kind).toBe("permission-denied");
    expect((err as RecorderError).message).toMatch(/Allow the microphone/);
    expect(recorder.isRecording).toBe(false);
  });

  it("reports missing MediaRecorder support", async () => {
    const recorder = new Recorder(env({ MediaRecorder: undefined }));
    await expect(recorder.start()).rejects.toMatchObject({ kind: "unsupported" });
  });

  it("records with the probed MIME type and releases the microphone on stop", async () => {
    const track = new FakeTrack();
    const recorder = new Recorder(
      env({ mediaDevices: { getUserMedia: vi.fn(async () => fakeStream(track)) } }),
    );
    await recorder.start();
    expect(recorder.isRecording).toBe(true);
    expect(FakeMediaRecorder.last?.mimeType).toBe("audio/mp4");

    const recording = await recorder.stop();
    expect(recording.extension).toBe("mp4");
    expect(recording.blob.type).toBe("audio/mp4");
    expect(recording.blob.size).toBe(3);
    expect(recording.durationMs).toBe(250);
    expect(track.stopped).toBe(true);
    expect(recorder.isRecording).toBe(false);
  });

  it("stop() waits for a pending start (quick press and release)", async () => {
    const recorder = new Recorder(env());
    void recorder.start();
    const recording = await recorder.stop();
    expect(recording.blob.size).toBe(3);
  });

  it("stop() without start rejects", async () => {
    await expect(new Recorder(env()).stop()).rejects.toMatchObject({ kind: "not-recording" });
  });
});
