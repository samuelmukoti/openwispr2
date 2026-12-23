// `POST /api/transcribe`: multipart `file`, optional `language` and `prompt`.
// Forwards the audio to OpenAI and returns `{ text }`.
//
// - Size: `bodyLimit` caps the whole request (413), with a little headroom
//   for the multipart framing and text fields; the file itself must fit in
//   `maxAudioBytes`.
// - Type: the part's MIME type with parameters stripped
//   (`audio/webm;codecs=opus` → `audio/webm`) or the filename extension must
//   be wav, webm, mp4, m4a, ogg or mp3 (415).
// - Upstream failures are 502 with a fixed message: the upstream body, status
//   text and our key never reach the client.

import { Hono } from "hono";
import { bodyLimit } from "hono/body-limit";
import {
  DEFAULT_OPENAI_BASE_URL,
  OpenAiTranscriber,
  ProviderError,
  type TranscribeResponse,
} from "@openwispr/core-ts";
import type { ServerConfig } from "../config";

/** Room for the multipart boundaries, part headers, `language` and `prompt`. */
export const MULTIPART_OVERHEAD_BYTES = 64 * 1024;

/** Accepted container extensions and the MIME type forwarded for each. */
const EXTENSIONS: Readonly<Record<string, string>> = {
  wav: "audio/wav",
  webm: "audio/webm",
  mp4: "audio/mp4",
  m4a: "audio/mp4",
  ogg: "audio/ogg",
  mp3: "audio/mpeg",
};

/** Accepted MIME types (parameters stripped, lower case) → extension. */
const MIME_TYPES: Readonly<Record<string, string>> = {
  "audio/wav": "wav",
  "audio/wave": "wav",
  "audio/x-wav": "wav",
  "audio/vnd.wave": "wav",
  "audio/webm": "webm",
  "video/webm": "webm",
  "audio/mp4": "mp4",
  "video/mp4": "mp4",
  "audio/m4a": "m4a",
  "audio/x-m4a": "m4a",
  "audio/ogg": "ogg",
  "audio/mpeg": "mp3",
  "audio/mp3": "mp3",
};

/** `audio/webm;codecs=opus` → `audio/webm`. */
export function essenceOf(mime: string): string {
  return (mime.split(";", 1)[0] ?? "").trim().toLowerCase();
}

function extensionOf(filename: string): string | undefined {
  const dot = filename.lastIndexOf(".");
  if (dot < 0) return undefined;
  const ext = filename.slice(dot + 1).toLowerCase();
  return Object.hasOwn(EXTENSIONS, ext) ? ext : undefined;
}

/**
 * The filename and content type to forward, or `undefined` for an
 * unsupported type. The original filename is kept when its extension is
 * accepted; otherwise (e.g. the default `blob`) it becomes `audio.<ext>` from
 * the MIME type, since OpenAI identifies the format from either.
 */
export function uploadFormat(file: File): { filename: string; type: string } | undefined {
  const essence = essenceOf(file.type);
  const mimeExt = Object.hasOwn(MIME_TYPES, essence) ? MIME_TYPES[essence] : undefined;
  const nameExt = extensionOf(file.name);
  if (nameExt !== undefined) {
    return { filename: file.name, type: mimeExt !== undefined ? essence : EXTENSIONS[nameExt]! };
  }
  if (mimeExt !== undefined) return { filename: `audio.${mimeExt}`, type: essence };
  return undefined;
}

function optionalText(value: FormDataEntryValue | null): string | undefined {
  return typeof value === "string" ? value : undefined;
}

export interface TranscribeRouteDeps {
  config: ServerConfig;
  fetch: typeof globalThis.fetch;
}

export function transcribeRoute({ config, fetch }: TranscribeRouteDeps): Hono {
  const route = new Hono();
  const transcriber = new OpenAiTranscriber({
    apiKey: config.openaiApiKey,
    baseUrl: DEFAULT_OPENAI_BASE_URL,
    model: config.sttModel,
    fetch,
  });
  const tooLarge = { error: "The audio file is too large." };

  route.post(
    "/",
    bodyLimit({
      maxSize: config.maxAudioBytes + MULTIPART_OVERHEAD_BYTES,
      onError: (c) => c.json(tooLarge, 413),
    }),
    async (c) => {
      let form: FormData;
      try {
        form = await c.req.formData();
      } catch {
        return c.json({ error: "Expected a multipart/form-data body." }, 400);
      }

      const file = form.get("file");
      if (!(file instanceof File)) {
        return c.json({ error: "Missing the audio file (multipart field `file`)." }, 400);
      }
      if (file.size === 0) return c.json({ error: "The audio file is empty." }, 400);
      if (file.size > config.maxAudioBytes) return c.json(tooLarge, 413);

      const format = uploadFormat(file);
      if (format === undefined) {
        return c.json({ error: "Unsupported audio type. Use wav, webm, mp4, m4a, ogg or mp3." }, 415);
      }

      let text: string;
      try {
        text = await transcriber.transcribe(
          file.slice(0, file.size, format.type),
          format.filename,
          { language: optionalText(form.get("language")), prompt: optionalText(form.get("prompt")) },
        );
      } catch (err) {
        if (err instanceof ProviderError) {
          return c.json({ error: "The transcription service failed. Try again later." }, 502);
        }
        throw err;
      }
      const body: TranscribeResponse = { text };
      return c.json(body);
    },
  );
  return route;
}
